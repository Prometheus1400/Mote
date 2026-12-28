//! What a Lua test can use: assertions, `require` beside the test, and `open`,
//! which starts a real session with plugins. `launch` starts the built program
//! (see `lua_program.rs`). This Lua state is the test's own.
//! The plugins run in Mote's, with the `mote` that every plugin gets.

use std::any::Any;
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use futures_util::FutureExt as _;
use mlua::{
    Error, FromLua, Function, Lua, LuaSerdeExt as _, Table, UserData, UserDataMethods, Value,
    Variadic,
};
use mote::contracts::{Entry, InvokeOutcome, Message, ModelError, Reply, Request, Source, Stop};
use mote::extensions::host::{Diagnostic, Loaded};
use mote::retry::RetryPolicy;
use mote::terminal::frontend::composer::KeyStroke;
use mote::terminal::frontend::views::parse_ui_lines;
use mote::terminal::{InputEvent, ManualClock, SessionPort, StyledLine};
use serde::Deserialize;

use super::loopback::{self, Endpoint};
use super::lua_program::{self, LuaProgram};
use super::plugin_session::{Session, Store};
use super::plugin_terminal::Terminal;
use crate::scripted::{Attempt, Gate, reply};

const PRELUDE: &str = r#"
local function show(value)
    if type(value) == "string" then return ("%q"):format(value):gsub("\\\n", "\\n") end
    if type(value) ~= "table" then return tostring(value) end
    local keys, out = {}, {}
    for key in pairs(value) do keys[#keys + 1] = key end
    table.sort(keys, function(a, b) return tostring(a) < tostring(b) end)
    for _, key in ipairs(keys) do out[#out + 1] = tostring(key) .. " = " .. show(value[key]) end
    return "{ " .. table.concat(out, ", ") .. " }"
end

local function same(a, b)
    if type(a) ~= "table" or type(b) ~= "table" then return a == b end
    for key, value in pairs(a) do
        if not same(value, b[key]) then return false end
    end
    for key in pairs(b) do
        if a[key] == nil then return false end
    end
    return true
end

--- Tables are equal when what is in them is.
function eq(got, want, about)
    if not same(got, want) then
        error(("%swant %s\n got %s"):format(about and about .. ": " or "", show(want), show(got)), 2)
    end
end

function has(text, part)
    if not tostring(text):find(part, 1, true) then error(("no %s in\n%s"):format(show(part), tostring(text)), 2) end
end

function lacks(text, part)
    if tostring(text):find(part, 1, true) then error(("%s is in\n%s"):format(show(part), tostring(text)), 2) end
end

--- `run` has to fail with an error that says `part`.
function fails(part, run, ...)
    local ok, err = pcall(run, ...)
    if ok then error("it did not fail", 2) end
    if not tostring(err):find(part, 1, true) then error(("no %s in the error\n%s"):format(show(part), tostring(err)), 2) end
end
"#;

/// A plugin that runs Lua a test hands it, for modules that need `mote`. It is
/// a user's inline plugin, so it has what any plugin has. `NAME` is that of the
/// plugin under test, whose records it can then read, and `FOLDER` its files.
const INSIDE: &str = r#"{ name = "NAME", setup = function()
    local result
    mote.commands.register("inside", function(ctx)
        local env = setmetatable({ mote = mote }, { __index = _G })
        env.require = function(name) return require("FOLDER/" .. name:gsub("^%.%./", "")) end
        assert(load([==[PRELUDE]==], "=prelude", "t", env))()
        local run = assert(load(ctx.arguments[1], "=inside", "t", env))
        local out = table.pack(pcall(run, table.unpack(mote.json.decode(ctx.arguments[2]))))
        result = out[1] and { ok = true, value = out[2] } or { ok = false, value = tostring(out[2]) }
    end)
    mote.ui.register_view({ id = "inside", area = "above-composer", render = function()
        return { text = mote.json.encode(result) }
    end })
end },"#;

/// The helpers for Rust tests panic. In Lua that is an error, which has the
/// line of the test in its traceback.
pub async fn caught<T>(work: impl Future<Output = T>) -> mlua::Result<T> {
    AssertUnwindSafe(work)
        .catch_unwind()
        .await
        .map_err(|panic| Error::runtime(panic_text(&*panic)))
}

pub fn panic_text(panic: &(dyn Any + Send)) -> String {
    let text = panic.downcast_ref::<String>().cloned();
    text.or_else(|| panic.downcast_ref::<&str>().map(|text| text.to_string()))
        .unwrap_or_else(|| "panicked".into())
}

fn problem(error: impl std::fmt::Debug) -> Error {
    Error::runtime(format!("{error:?}"))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {
    /// Entries of this repository, as in the `plugins` of an `init.lua`.
    plugins: String,
    /// Lua the user's `init.lua` runs first.
    #[serde(default)]
    init: String,
    /// Entries of the user's own, before those, each with a comma.
    #[serde(default)]
    entries: String,
    /// The same, after those of this repository.
    #[serde(default)]
    after: String,
    /// A plugin of this repository to run code as, with `inside`.
    inside: Option<String>,
    /// "sqlite" or "jsonl". Left out, it is `Store::usual`.
    store: Option<String>,
    /// Files to have in the work folder, by name.
    #[serde(default)]
    files: std::collections::BTreeMap<String, String>,
    /// For the sessions that plugins start in processes of their own: they run
    /// the real program with a scripted model on loopback, of connection `box`
    /// with the models `m` and `small`.
    loopback: Option<Loopback>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Loopback {
    /// The model they are started with. Left out, only what a plugin names.
    model: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Passing {
    status: u16,
    provider: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    #[serde(default)]
    text: String,
    #[serde(default)]
    thinking: String,
    #[serde(default)]
    calls: Vec<(String, serde_json::Value)>,
    #[serde(default)]
    usage: Option<mote::contracts::Usage>,
    #[serde(default)]
    hold: bool,
}

struct LuaGate(Arc<Gate>);

impl UserData for LuaGate {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("release", |_, this, ()| {
            this.0.release();
            Ok(())
        });
    }
}

struct LuaSession {
    session: Session,
    endpoint: Option<Arc<Endpoint>>,
    /// Diagnostics the test said would come.
    expected: Vec<String>,
    /// Those of the hosts that a reload, a switch or a restart has replaced.
    reported: Mutex<Vec<Diagnostic>>,
}

impl LuaSession {
    async fn open(options: Options) -> mlua::Result<LuaSession> {
        let store = match options.store.as_deref() {
            None => Store::usual(),
            Some("sqlite") => Store::Sqlite,
            Some("jsonl") => Store::Jsonl,
            Some(other) => return Err(Error::runtime(format!("no store {other:?}"))),
        };
        let files = options.files;
        let mut entries = options.entries;
        if let Some(name) = &options.inside {
            let folder = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("plugins")
                .join(name.rsplit('.').next().unwrap());
            entries += &INSIDE
                .replace("NAME", name)
                .replace("FOLDER", folder.to_str().unwrap())
                .replace("PRELUDE", PRELUDE);
        }
        let endpoint = options
            .loopback
            .as_ref()
            .map(|_| Arc::new(Endpoint::start()));
        let args = match options.loopback.and_then(|loopback| loopback.model) {
            Some(model) => format!("--connection box --model {model}"),
            None => String::new(),
        };
        let served = endpoint.clone();
        let session = caught(Session::open_on(
            store,
            &options.init,
            &entries,
            &options.plugins,
            &options.after,
            move |root, headless| {
                for (name, text) in files {
                    write(&root.join("work").join(name), &text);
                }
                match &served {
                    Some(endpoint) => {
                        headless.with_program(loopback::program(root, endpoint, &args))
                    }
                    None => headless,
                }
            },
        ))
        .await?;
        session.model.check_by_hand();
        Ok(LuaSession {
            session,
            endpoint,
            expected: Vec::new(),
            reported: Mutex::default(),
        })
    }

    fn endpoint(&self) -> mlua::Result<&Endpoint> {
        let endpoint = self.endpoint.as_deref();
        endpoint.ok_or_else(|| Error::runtime("open it with `loopback`"))
    }

    /// The requests of the loopback model whose newest message has `part`, each
    /// with its `model`, the names of its `tools`, the `newest` text, the first
    /// message as `prompt` and all of them as `messages`.
    fn asked(&self, part: &str) -> mlua::Result<Vec<serde_json::Value>> {
        let text = |value: &serde_json::Value| match value.as_str() {
            Some(text) => text.to_string(),
            None => value.to_string(),
        };
        let asked = self.endpoint()?.asked(part).into_iter().map(|body| {
            let tools = body["tools"].as_array().into_iter().flatten();
            serde_json::json!({
                "model": body["model"],
                "tools": tools.map(|tool| tool["function"]["name"].clone()).collect::<Vec<_>>(),
                "newest": loopback::newest(&body).1,
                "prompt": text(&body["messages"][0]["content"]),
                "messages": body["messages"].to_string(),
            })
        });
        Ok(asked.collect())
    }

    fn host(&self) -> mlua::Result<Arc<Loaded>> {
        let host = self.session.headless.ui_host();
        host.ok_or_else(|| Error::runtime("no plugins are loaded"))
    }

    /// Keep what `host` reported, which is about to be replaced.
    fn keep_reports(&self) {
        if let Ok(host) = self.host() {
            self.reported
                .lock()
                .unwrap()
                .extend(host.live_diagnostics());
        }
    }

    /// End the session. Everything that went wrong without the test's noticing.
    async fn finish(&self) -> Vec<String> {
        let host = self.host();
        self.session.headless.shutdown().await;
        let mut reported = self.reported.lock().unwrap().clone();
        reported.extend(host.iter().flat_map(|host| host.live_diagnostics()));
        let unexpected = reported
            .into_iter()
            .filter(|one| !self.expected.iter().any(|part| one.message.contains(part)))
            .map(|one| format!("{:?} reported: {}", one.owner, one.message));
        let model = self.session.model.check().err();
        model.into_iter().chain(unexpected).collect()
    }
}

impl UserData for LuaSession {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        // The model. Every request needs a reply queued before it comes.
        methods.add_method("asked_loopback", |lua, this, part: String| {
            lua.to_value(&this.asked(&part)?)
        });
        // The newest of those, once there is one.
        methods.add_async_method("until_loopback", |lua, this, part: String| async move {
            until(&format!("asked {part:?}"), || {
                this.asked(&part).is_ok_and(|asked| !asked.is_empty())
            })
            .await?;
            lua.to_value(&this.asked(&part)?.pop())
        });
        // Let the loopback model answer what has `HOLD` in it.
        methods.add_method("release_loopback", |_, this, ()| {
            this.endpoint()?.release();
            Ok(())
        });
        // Let time pass, for a check that something does not happen.
        methods.add_async_method("linger", |_, _, ms: u64| async move {
            tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
            Ok(())
        });
        // How often the model of the session has been asked.
        methods.add_method("attempts", |_, this, ()| Ok(this.session.model.attempts()));
        methods.add_method("expect_answers", |_, this, count: usize| {
            this.session.expect_answers(count);
            Ok(())
        });
        // The next request is refused, which ends its turn. With `{ status,
        // provider }` it fails in a way that Mote tries again.
        methods.add_method("expect_failure", |lua, this, passing: Option<Value>| {
            let error = match passing {
                None => ModelError::from(Stop::AuthDenied),
                Some(passing) => {
                    let passing: Passing = lua.from_value(passing)?;
                    ModelError::new(Stop::Transient)
                        .with_http_status(passing.status)
                        .with_provider(&passing.provider)
                }
            };
            this.session.model.attempt_with(Attempt::fail(error));
            Ok(())
        });
        // How long Mote waits before it tries a failed request again.
        methods.add_method("retry_after", |_, this, seconds: u64| {
            this.session.headless.set_retry_policy(RetryPolicy {
                base: std::time::Duration::from_secs(seconds),
                jitter: 0.0,
                ..RetryPolicy::DEFAULT
            });
            Ok(())
        });
        // A reply with any of `text`, `thinking`, `calls` as `{ name, args }`
        // and `usage`. With `hold`, it comes when the returned gate is released.
        methods.add_method("expect", |lua, this, answer: Value| {
            let answer: Answer = lua.from_value(answer)?;
            let calls = answer
                .calls
                .into_iter()
                .map(|(name, args)| this.session.new_call(&name, args));
            let attempt = Attempt::reply(Reply {
                thinking: answer.thinking,
                usage: answer.usage,
                ..reply(&answer.text, calls.collect())
            });
            let gate = answer.hold.then(Gate::new);
            this.session.model.attempt_with(match &gate {
                Some(gate) => attempt.hold(gate),
                None => attempt,
            });
            Ok(gate.map(LuaGate))
        });
        // `usage` is what the provider counted: input, cached and output tokens.
        methods.add_method(
            "expect_reply",
            |lua, this, (text, usage): (String, Option<Value>)| {
                let usage = usage.map(|usage| lua.from_value(usage)).transpose()?;
                this.session.model.push(Reply {
                    usage,
                    ..reply(&text, Vec::new())
                });
                Ok(())
            },
        );
        // What the next web search finds: a text and `{ url, title }` pages.
        methods.add_method(
            "expect_search",
            |_, this, (text, pages): (String, Vec<Table>)| {
                let sources = pages
                    .iter()
                    .map(|page| {
                        Ok(Source {
                            url: page.get(1)?,
                            title: page.get(2)?,
                        })
                    })
                    .collect::<mlua::Result<_>>()?;
                let found = Reply {
                    sources,
                    ..reply(&text, Vec::new())
                };
                this.session.model.search(Attempt::reply(found));
                Ok(())
            },
        );
        methods.add_method(
            "expect_search_failure",
            |_, this, (code, message): (Option<String>, Option<String>)| {
                let mut error = ModelError::new(Stop::Failed);
                error.code = code;
                let error = error.with_message(message.unwrap_or("no".into()));
                this.session.model.search(Attempt::fail(error));
                Ok(())
            },
        );
        methods.add_method("expect_call", |lua, this, (name, args): (String, Value)| {
            Ok(this.session.expect_call(&name, json(lua, args)?))
        });
        // A reply with several calls, each `{ name, args }`.
        methods.add_method("expect_calls", |lua, this, calls: Vec<Table>| {
            let calls = calls
                .into_iter()
                .map(|call| {
                    let (name, args): (String, Value) = (call.get(1)?, call.get(2)?);
                    Ok(this.session.new_call(&name, json(lua, args)?))
                })
                .collect::<mlua::Result<Vec<_>>>()?;
            this.session.model.reply("", calls);
            Ok(())
        });
        // `text, status` of one call in a turn of its own.
        methods.add_async_method(
            "call",
            |lua, this, (name, args, answers): (String, Value, Option<usize>)| async move {
                let args = json(&lua, args)?;
                let work = this.session.call_with(&name, args, answers.unwrap_or(1));
                let (status, text) = caught(work).await?;
                let status = serde_json::to_value(status).unwrap();
                Ok((text, status.as_str().unwrap_or_default().to_string()))
            },
        );
        methods.add_async_method("turn", |_, this, text: String| async move {
            caught(this.session.turn(&text)).await
        });
        // The same without waiting for its end, for a test that looks while it
        // runs.
        methods.add_method("start", |_, this, text: String| {
            let headless = Arc::clone(&this.session.headless);
            tokio::spawn(async move { headless.turn(text).await });
            Ok(())
        });
        methods.add_async_method("interrupt", |_, this, turn: u64| async move {
            this.session
                .headless
                .interrupt(turn)
                .await
                .map_err(problem)?;
            Ok(())
        });
        // Run `check` until it no longer fails.
        methods.add_async_method("eventually", |_, _, check: Function| async move {
            let mut last = None;
            for _ in 0..2000 {
                match check.call_async::<()>(()).await {
                    Ok(()) => return Ok(()),
                    Err(error) => last = Some(error),
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            Err(last.expect("it was run"))
        });
        // A turn whose replies the test queued itself.
        methods.add_async_method("run", |_, this, text: String| async move {
            caught(this.session.drive(&text)).await?.map_err(problem)
        });
        // Wait until plugins have heard every event so far.
        methods.add_async_method("heard", |_, this, ()| async move {
            caught(this.session.heard()).await
        });
        methods.add_async_method("settled_after", |_, this, count: usize| async move {
            caught(this.session.settled_after(count)).await
        });
        methods.add_async_method("message", |_, this, part: String| async move {
            caught(this.session.message(&part)).await
        });
        // `text, status` of a call that the test queued, once it has ended.
        methods.add_method("result", |_, this, id: String| {
            let requests = this.session.model.requests();
            let outcome = conversation(&requests).find_map(|entry| match entry {
                Entry::Tool(outcome) if outcome.id == id => Some(outcome.clone()),
                _ => None,
            });
            let outcome = outcome.ok_or_else(|| Error::runtime(format!("no result of {id}")))?;
            let status = serde_json::to_value(outcome.status).unwrap();
            Ok((outcome.content, status.as_str().map(str::to_string)))
        });
        // The messages of plugins that the model read with its last request.
        methods.add_method("messages", |_, this, ()| Ok(this.session.messages()));
        // The user messages that were new in each request.
        methods.add_method("asked", |_, this, ()| {
            let mut seen = 0;
            let requests = this.session.model.requests();
            let new = requests.iter().map(|request| {
                let texts: Vec<String> = conversation(std::slice::from_ref(request))
                    .filter_map(|entry| match entry {
                        Entry::User(text) => Some(text.clone()),
                        _ => None,
                    })
                    .collect();
                let new = texts[seen.min(texts.len())..].to_vec();
                seen = texts.len();
                new
            });
            Ok(new.collect::<Vec<_>>())
        });
        // Wait until the model has been asked `count` times in all.
        methods.add_async_method("until_asked", |_, this, count: usize| async move {
            let asked = || this.session.model.attempts();
            until(&format!("asked {count} times"), || asked() >= count).await
        });
        methods.add_async_method("idle", |_, this, ()| async move {
            until("idle", || !this.session.headless.is_busy()).await?;
            caught(this.session.heard()).await
        });
        // `{ level, text }` of the notices since the last call. Not with a
        // terminal, which takes them itself.
        methods.add_method("notices", |_, this, ()| {
            let notices = this.host()?.take_notices().into_iter();
            Ok(notices
                .map(|notice| vec![notice.level, notice.text])
                .collect::<Vec<_>>())
        });
        // What Tab offers for an argument of a command.
        methods.add_async_method(
            "complete",
            |_, this, (name, prefix): (String, String)| async move {
                let work = this
                    .session
                    .headless
                    .complete_command_argument(&name, &prefix, vec![]);
                caught(work).await?.map_err(problem)
            },
        );
        // What the model was sent, one text for each request.
        methods.add_method("requests", |_, this, ()| {
            let requests = this.session.model.requests();
            Ok(requests
                .iter()
                .map(|request| format!("{request:?}"))
                .collect::<Vec<_>>())
        });

        // The session.
        methods.add_async_method(
            "command",
            |_, this, (name, args): (String, Variadic<String>)| async move {
                let work = this.session.headless.invoke_command(&name, args.to_vec());
                match caught(work).await?.map_err(problem)? {
                    InvokeOutcome::Handled => Ok(()),
                    other => Err(problem(other)),
                }
            },
        );
        // Run `code` as the plugin that `inside` named, and return its value.
        methods.add_async_method(
            "inside",
            |lua, this, (code, args): (String, Variadic<Value>)| async move {
                let args = args
                    .into_iter()
                    .map(|arg| json(&lua, arg))
                    .collect::<mlua::Result<Vec<_>>>()?;
                let args = vec![code, serde_json::to_string(&args).unwrap()];
                let work = this.session.headless.invoke_command("inside", args);
                caught(work).await?.map_err(problem)?;
                let host = this.host()?;
                let owners = host.view_registrations();
                let owner = owners.iter().find(|view| view.view_id == "inside");
                let owner = owner.ok_or_else(|| Error::runtime("open it with `inside`"))?;
                let view = host
                    .refresh_view(&owner.owner, "inside", vec![serde_json::json!({})], None)
                    .await
                    .map_err(problem)?;
                let text = view.tree["text"].as_str().unwrap_or_default();
                let result: serde_json::Value = serde_json::from_str(text).map_err(problem)?;
                match result["ok"].as_bool() {
                    Some(true) => lua.to_value(result.get("value").unwrap_or_default()),
                    _ => Err(Error::runtime(result["value"].as_str().unwrap_or(text))),
                }
            },
        );
        methods.add_method("through", |_, this, ()| {
            Ok(this.session.headless.confirmed_through())
        });
        methods.add_async_method("fork", |_, this, through: u64| async move {
            this.keep_reports();
            let forked = this.session.headless.fork(through, None).await;
            forked.map(|session| session.id).map_err(problem)
        });
        methods.add_async_method("create", |_, this, id: String| async move {
            this.keep_reports();
            let made = this.session.headless.create(&id).await;
            made.map(|_| ()).map_err(problem)
        });
        methods.add_async_method("switch", |_, this, id: String| async move {
            this.keep_reports();
            let switched = this.session.headless.switch_session(&id).await;
            switched.map(|_| ()).map_err(problem)
        });
        methods.add_async_method("reload", |_, this, ()| async move {
            this.keep_reports();
            this.session.headless.reload().await.map_err(problem)
        });
        methods.add_async_method_mut("restart", |_, mut this, id: Option<String>| async move {
            this.keep_reports();
            caught(this.session.restart(id.as_deref().unwrap_or("s1"))).await
        });
        methods.add_method("write_file", |_, this, (name, text): (String, String)| {
            write(&this.session.work().join(name), &text);
            Ok(())
        });
        methods.add_async_method("until_file", |_, this, name: String| async move {
            let path = this.session.work().join(name);
            until(&format!("made {}", path.display()), || path.exists()).await
        });
        // Change the user's `init.lua` for the next reload or restart.
        methods.add_method("rewrite_init", |_, this, (from, to): (String, String)| {
            let path = this.session.work().join("../user.lua");
            let source = std::fs::read_to_string(&path).map_err(problem)?;
            if !source.contains(&from) {
                return Err(Error::runtime(format!("no {from:?} in init.lua")));
            }
            std::fs::write(&path, source.replace(&from, &to)).map_err(problem)
        });
        methods.add_method("work", |_, this, ()| {
            let path = this.session.work().canonicalize().map_err(problem)?;
            Ok(path.display().to_string())
        });
        methods.add_method_mut("expect_diagnostic", |_, this, part: String| {
            this.expected.push(part);
            Ok(())
        });

        // What is drawn.
        methods.add_method("terminal", |_, this, ()| {
            Ok(LuaTerminal(Terminal::open(&this.session), None))
        });
        // The same with a clock that only `advance` moves.
        methods.add_method("terminal_with_clock", |_, this, ()| {
            let clock = Arc::new(ManualClock::new());
            let terminal = Terminal::open_at(&this.session, clock.clone());
            Ok(LuaTerminal(terminal, Some(clock)))
        });
        // The rows of one view, and the spans of each as `draw` gives them.
        methods.add_async_method("view", |lua, this, (id, ctx): (String, Value)| async move {
            let host = this.host()?;
            let views = host.view_registrations();
            let view = views.iter().find(|view| view.view_id == id);
            let view = view.ok_or_else(|| Error::runtime(format!("no view {id:?}")))?;
            let args = vec![json(&lua, ctx)?];
            let drawn = host.refresh_view(&view.owner, &id, args, None).await;
            rows(&lua, &drawn.map_err(problem)?.tree)
        });
        // The rows of the hook that draws `surface`, or nil when it leaves the
        // native look. Then the spans of each row, as `{ text, token }`.
        methods.add_async_method(
            "draw",
            |lua, this, (surface, args): (String, Variadic<Value>)| async move {
                let host = this.host()?;
                let Some(component) = host.ui_component(&surface) else {
                    return Ok((None, None));
                };
                let args = args
                    .into_iter()
                    .map(|arg| json(&lua, arg))
                    .collect::<mlua::Result<Vec<_>>>()?;
                let value = host
                    .invoke_ui_component(&component, args, None)
                    .await
                    .map_err(problem)?;
                rows(&lua, &value)
            },
        );
    }
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn conversation(requests: &[Request]) -> impl Iterator<Item = &Entry> {
    let input = requests.iter().flat_map(|request| &request.input);
    input.filter_map(|message| match message {
        Message::Conversation(entry) => Some(entry),
        _ => None,
    })
}

async fn until(what: &str, ready: impl Fn() -> bool) -> mlua::Result<()> {
    for _ in 0..2000 {
        if ready() {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    Err(Error::runtime(format!("never {what}")))
}

/// Text rows and their spans, or nothing when the plugin drew nothing.
type Rows = Option<Vec<String>>;

fn rows(lua: &Lua, value: &serde_json::Value) -> mlua::Result<(Rows, Option<Table>)> {
    if value.is_null() || value == false {
        return Ok((None, None));
    }
    let lines = parse_ui_lines(value).map_err(Error::runtime)?;
    let spans = lua.create_table()?;
    for line in &lines {
        let row = lua.create_table()?;
        for span in &line.spans {
            let one = lua.create_table()?;
            one.set("text", span.text.as_str())?;
            one.set("token", span.token.as_str())?;
            row.push(one)?;
        }
        if line.background.is_some() {
            row.set("shaded", true)?;
        }
        spans.push(row)?;
    }
    let texts = lines.iter().map(StyledLine::plain_text).collect();
    Ok((Some(texts), Some(spans)))
}

/// One text or several.
pub struct Texts(pub Vec<String>);

impl FromLua for Texts {
    fn from_lua(value: Value, lua: &Lua) -> mlua::Result<Texts> {
        match value {
            Value::Nil => Ok(Texts(Vec::new())),
            Value::Table(_) => Ok(Texts(Vec::from_lua(value, lua)?)),
            _ => Ok(Texts(vec![String::from_lua(value, lua)?])),
        }
    }
}

struct LuaTerminal(Terminal, Option<Arc<ManualClock>>);

impl UserData for LuaTerminal {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("write", |_, this, text: String| {
            this.0.write(&text);
            Ok(())
        });
        methods.add_method("send", |_, this, text: String| {
            this.0.send(&text);
            Ok(())
        });
        methods.add_method("press", |_, this, keys: Variadic<String>| {
            for key in keys.iter() {
                this.0.input.push(match key.as_str() {
                    "enter" => InputEvent::Enter,
                    "escape" => InputEvent::Escape,
                    "interrupt" => InputEvent::InterruptKey,
                    "space" => InputEvent::Char(' '),
                    "backspace" => InputEvent::Backspace,
                    "tab" => InputEvent::Tab,
                    "up" => InputEvent::Up,
                    "down" => InputEvent::Down,
                    "left" => InputEvent::Left,
                    "right" => InputEvent::Right,
                    key => InputEvent::Key(KeyStroke::new(key)),
                });
            }
            Ok(())
        });
        methods.add_method("paste", |_, this, text: String| {
            this.0.input.push(InputEvent::Paste(text));
            Ok(())
        });
        // The shape of the cursor on screen, or nil when it is hidden.
        methods.add_method("cursor", |_, this, ()| Ok(this.0.cursor()));
        // Wait until every key so far is handled and drawn.
        methods.add_async_method("handled", |_, this, ()| async move {
            caught(this.0.handled()).await
        });
        methods.add_method("advance", |_, this, ms: u64| {
            let clock = this.1.as_ref();
            let clock = clock.ok_or_else(|| Error::runtime("open it with terminal_with_clock"))?;
            clock.advance(std::time::Duration::from_millis(ms));
            Ok(())
        });
        // Wait until the live rows have all of `wanted` and none of `gone`. A
        // text of several rows has to be there as it is.
        methods.add_async_method(
            "shows",
            |_, this, (wanted, gone): (Texts, Texts)| async move {
                let what = format!("showed {:?} without {:?}", wanted.0, gone.0);
                let shown = |live: &str| {
                    let live = trimmed(live);
                    wanted.0.iter().all(|text| live.contains(text))
                        && !gone.0.iter().any(|text| live.contains(text))
                };
                let (_, live) = caught(this.0.until(&what, |_, live| shown(live))).await?;
                Ok(trimmed(&live))
            },
        );
        methods.add_async_method("hides", |_, this, gone: Texts| async move {
            let what = format!("hid {:?}", gone.0);
            let hidden = |live: &str| !gone.0.iter().any(|text| live.contains(text));
            caught(this.0.until(&what, |_, live| hidden(live))).await?;
            Ok(())
        });
        // The same for the transcript.
        methods.add_async_method("printed", |_, this, wanted: String| async move {
            let what = format!("printed {wanted}");
            let work = this.0.until(&what, |text, _| text.contains(&wanted));
            Ok(caught(work).await?.0)
        });
        methods.add_async_method("reload", |_, this, ()| async move {
            let count = |transcript: &str| transcript.matches("reloaded").count();
            let before = count(&this.0.screen().0);
            this.0.send("/reload");
            let work = this.0.until("reloaded", |text, _| count(text) > before);
            caught(work).await?;
            Ok(())
        });
    }
}

fn trimmed(rows: &str) -> String {
    let rows: Vec<&str> = rows.lines().map(str::trim_end).collect();
    rows.join("\n")
}

/// An empty table is an object here, as arguments are.
fn json(lua: &Lua, value: Value) -> mlua::Result<serde_json::Value> {
    match &value {
        Value::Table(table) if table.is_empty() => Ok(serde_json::json!({})),
        Value::Nil => Ok(serde_json::Value::Null),
        _ => lua.from_value(value),
    }
}

/// Run a file with `require` and globals of its own. `require` takes a path
/// beside the file, as it does in a plugin.
pub fn run_file(lua: &Lua, path: &Path) -> mlua::Result<Value> {
    let source = std::fs::read_to_string(path)
        .map_err(|error| Error::runtime(format!("{}: {error}", path.display())))?;
    let env = lua.create_table()?;
    let meta = lua.create_table()?;
    meta.set("__index", lua.globals())?;
    env.set_metatable(Some(meta))?;
    let folder: PathBuf = path.parent().unwrap().to_path_buf();
    let require = lua.create_function(move |lua, name: String| {
        let path = folder
            .join(&name)
            .canonicalize()
            .map_err(|error| Error::runtime(format!("{name}: {error}")))?;
        let loaded: Table = lua.named_registry_value("loaded")?;
        let key = path.to_string_lossy().into_owned();
        if let Some(value) = loaded.get::<Option<Value>>(key.as_str())? {
            return Ok(value);
        }
        let value = run_file(lua, &path)?;
        loaded.set(key, value.clone())?;
        Ok(value)
    })?;
    env.set("require", require)?;
    let shown = path
        .strip_prefix(env!("CARGO_MANIFEST_DIR"))
        .unwrap_or(path);
    lua.load(source)
        .set_name(format!("@{}", shown.display()))
        .set_environment(env)
        .eval()
}

/// A Lua state for one case, with the sessions it opens.
pub struct Driver {
    pub lua: Lua,
    sessions: Table,
    programs: Table,
}

impl Driver {
    pub fn new() -> mlua::Result<Driver> {
        let lua = Lua::new();
        lua.load(PRELUDE).set_name("=prelude").exec()?;
        lua.set_named_registry_value("loaded", lua.create_table()?)?;
        let sessions = lua.create_table()?;
        let opened = sessions.clone();
        let open = lua.create_async_function(move |lua, options: Value| {
            let opened = opened.clone();
            async move {
                let options: Options = lua.from_value(options)?;
                let session = lua.create_userdata(LuaSession::open(options).await?)?;
                opened.push(session.clone())?;
                Ok(session)
            }
        })?;
        lua.globals().set("open", open)?;
        let programs = lua.create_table()?;
        lua_program::add_launch(&lua, &programs)?;
        Ok(Driver {
            lua,
            sessions,
            programs,
        })
    }

    /// Shut down what the case opened, and say what it did not notice.
    pub async fn finish(&self) -> Vec<String> {
        let mut problems = Vec::new();
        for session in self.sessions.sequence_values::<mlua::AnyUserData>() {
            let session = session.unwrap();
            let session = session.borrow::<LuaSession>().unwrap();
            problems.extend(session.finish().await);
        }
        for program in self.programs.sequence_values::<mlua::AnyUserData>() {
            let program = program.unwrap();
            let program = program.borrow::<LuaProgram>().unwrap();
            problems.extend(program.finish());
        }
        problems
    }
}
