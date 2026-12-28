//! `mote.ui.set_look` and `mote.settings` through the real terminal loop
//! (decision 0090). The looks belong to a plugin loaded by path from a
//! directory outside the Mote tree, made of `init.lua` and subfolders, which
//! uses only the public API. Scripted model only; no provider, no network.

#[path = "support/jsonl.rs"]
mod jsonl;

use mote::headless::PreparedRoute;
use std::{
    collections::VecDeque,
    future::Future,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use mote::contracts::{
    Call, CancelToken, Limits, Model, ModelAddress, ModelError, ModelResolver, Pending, Preview,
    Reply, Request, ResultOf,
};
use mote::headless::{PersistentConfig, PersistentHeadless};
use mote::terminal::frontend::composer::KeyStroke;
use mote::terminal::frontend::styled::StyledLine;
use mote::terminal::frontend::theme::ColorCapability;
use mote::terminal::{
    CaptureSink, Clock, InputEvent, LoopConfig, ManualClock, SessionPort, SharedQueueInput,
    TypedTraceEntry, WriteKind, run_terminal_with_theme,
};
use serde_json::json;
use tempfile::TempDir;
use tokio::sync::Notify;

const DEADLOCK: Duration = Duration::from_secs(20);

// -- the plugin under test -------------------------------------------------

/// Both looks keep their drawing code in a file called `draw.lua`, which each
/// requires by the same relative name.
const PLUGIN_INIT: &str = r#"
local builds = {
    alpha = require("./looks/alpha/init.lua"),
    beta = require("./looks/beta/init.lua"),
}

local function apply(name)
    if name == "none" then
        mote.ui.set_look(nil)
    elseif name == "broken" then
        mote.ui.set_look(function()
            mote.ui.register_status(function() return { lines = { "BROKEN-FOOTER" } } end)
            mote.ui.register_composer({ prompt = "X>", border = false })
            error("this look is broken")
        end)
    else
        local build = assert(builds[name], "unknown look " .. name)
        mote.ui.set_look(function() build(mote) end)
    end
end

local function choose(name)
    apply(name)
    assert(mote.settings.set("look", name))
    mote.ui.notify("chose " .. name)
end

return {
    setup = function()
        apply(mote.settings.get("look", "alpha"))
        mote.commands.register("look", function(call)
            choose(call.arguments[1])
        end, { completions = { "alpha", "beta", "none", "broken" } })
        mote.ui.register_action("cycle", function()
            choose(mote.settings.get("look", "alpha") == "alpha" and "beta" or "alpha")
        end, { scope = "global", shortcut = "f5" })
        mote.tools.register("restyle", function()
            apply("beta")
            return "restyled"
        end)
    end,
}
"#;

const LOOK_INIT: &str = r#"
local draw = require("./draw.lua")
return function(mote)
    draw(mote)
end
"#;

/// Every surface names its look, so a row left over from another one shows.
const LOOK_DRAW: &str = r#"
local TAG = "@TAG@"
return function(mote)
    mote.ui.register_composer({ prompt = TAG:sub(1, 1) .. ">", border = false })
    mote.ui.register_status(function() return { lines = { TAG .. "-FOOTER" } } end)
    mote.ui.register_messages(function(ctx)
        if ctx.role == "assistant" then
            return { { spans = { { text = TAG .. "-SAYS " } } } }
        end
        return { spans = { { text = TAG .. "-ASKS " } } }
    end)
    mote.ui.register_tool_group(function(ctx)
        local lines = {}
        for _, call in ipairs(ctx.calls) do
            lines[#lines + 1] = TAG .. "-TOOL " .. call.name .. " " .. call.status
                .. (call.command ~= "" and (" " .. call.command:sub(1, 13)) or "")
        end
        return { lines = #lines > 0 and lines or mote.json.array() }
    end)
    mote.ui.register_notice(function(notice)
        return { lines = { TAG .. "-NOTE " .. notice.text } }
    end)
    mote.ui.register_view({
        id = "spinner",
        area = "above-composer",
        data = { "turn" },
        render = function(arg)
            if arg.data.turn.active then return { lines = { TAG .. "-SPIN" } } end
            return { lines = { "" } }
        end,
    })
    mote.ui.register_view({
        id = "queue",
        area = "above-composer",
        data = { "queue" },
        render = function(arg)
            local out = {}
            for _, item in ipairs(arg.data.queue) do
                out[#out + 1] = TAG .. "-QUEUE " .. item.text
            end
            return { lines = out }
        end,
    })
    mote.ui.register_hidden_view("mote/queue")
end
"#;

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// Write the plugin under `directory` and return its `init.lua`.
fn write_plugin(directory: &Path) -> PathBuf {
    let init = directory.join("init.lua");
    write(&init, PLUGIN_INIT);
    for (folder, tag) in [("alpha", "ALPHA"), ("beta", "BETA")] {
        write(
            &directory.join(format!("looks/{folder}/init.lua")),
            LOOK_INIT,
        );
        write(
            &directory.join(format!("looks/{folder}/draw.lua")),
            &LOOK_DRAW.replace("@TAG@", tag),
        );
    }
    init
}

// -- model and session -----------------------------------------------------

struct Attempt {
    previews: Vec<String>,
    gate: Option<Arc<Notify>>,
    reply: Reply,
}

#[derive(Default)]
struct QueueModel {
    queue: Mutex<VecDeque<Attempt>>,
}

impl QueueModel {
    fn say(&self, text: &str) {
        self.push(Vec::new(), None, text, Vec::new());
    }

    fn push(&self, previews: Vec<String>, gate: Option<Arc<Notify>>, text: &str, calls: Vec<Call>) {
        self.queue.lock().unwrap().push_back(Attempt {
            previews,
            gate,
            reply: Reply {
                sources: Vec::new(),
                effort: None,
                replay: None,
                usage: None,
                metadata: None,
                text: text.to_string(),
                calls,
            },
        });
    }
}

impl Model for QueueModel {
    fn attempt(
        &self,
        req: Arc<Request>,
        _cancel: CancelToken,
        emit: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        let attempt = self
            .queue
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| panic!("unexpected model attempt: {:?}", req.input));
        Box::pin(async move {
            for preview in attempt.previews {
                emit(Preview::Text(preview));
            }
            if let Some(gate) = attempt.gate {
                gate.notified().await;
            }
            Ok(attempt.reply)
        })
    }
}

struct TestResolver;

impl ModelResolver for TestResolver {
    fn resolve(&self, _alias: Option<&str>) -> ResultOf<ModelAddress> {
        Ok(ModelAddress {
            model: "scripted".to_string(),
            connection: "scripted".to_string(),
        })
    }
}

fn call(id: &str, name: &str, args: serde_json::Value) -> Call {
    Call {
        id: id.to_string(),
        name: name.to_string(),
        args: args.to_string(),
    }
}

/// Directories of one test. Settings go under `settings`, never the user's.
struct Fixture {
    root: TempDir,
    outside: TempDir,
    model: Arc<QueueModel>,
}

impl Fixture {
    fn new() -> Fixture {
        let root = TempDir::new().unwrap();
        for dir in ["work", "store", "home", "settings"] {
            std::fs::create_dir_all(root.path().join(dir)).unwrap();
        }
        std::fs::write(root.path().join("work/notes.md"), "note body\n").unwrap();
        Fixture {
            root,
            outside: TempDir::new().unwrap(),
            model: Arc::new(QueueModel::default()),
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    /// A headless core whose `init.lua` names `specs`.
    fn headless(&self, specs: &[PathBuf]) -> Arc<PersistentHeadless> {
        let entries: Vec<String> = specs
            .iter()
            .map(|spec| format!("{{ name = {} }}", json!(spec.to_string_lossy())))
            .collect();
        let user = self.path("user.lua");
        std::fs::write(&user, format!("return {{ {} }}", entries.join(", "))).unwrap();
        let store_root = self.path("store");
        let observe = Arc::new(|_turn: mote::contracts::TurnId, _event: mote::contracts::Event| {})
            as mote::contracts::Observe;
        Arc::new(
            PersistentHeadless::new(PersistentConfig {
                init: Some(jsonl::init(&store_root, Some(user))),
                home: Some(self.path("home")),
                store_root,
                directory: self.path("work"),
                route: Some(PreparedRoute {
                    model: Arc::clone(&self.model) as Arc<dyn Model>,
                    resolver: Arc::new(TestResolver) as Arc<dyn ModelResolver>,
                    limits: Limits {
                        window: 100_000,
                        reserve: 1_000,
                        framing: 100,
                    },
                }),
                model_alias: None,
                observe,
            })
            .with_settings_root(self.path("settings")),
        )
    }

    async fn open(&self, specs: &[PathBuf]) -> Arc<PersistentHeadless> {
        let hl = self.headless(specs);
        within(hl.create("s1")).await.unwrap();
        let problems: Vec<_> = hl
            .diagnostics()
            .into_iter()
            .map(|diagnostic| diagnostic.message)
            .collect();
        assert!(problems.is_empty(), "{problems:?}");
        hl
    }

    fn plugin(&self) -> PathBuf {
        write_plugin(&self.outside.path().join("my-looks"))
    }
}

async fn within<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(DEADLOCK, future)
        .await
        .expect("deadlock guard expired")
}

fn turn(hl: &Arc<PersistentHeadless>, text: &str) -> tokio::task::JoinHandle<ResultOf<()>> {
    let hl = Arc::clone(hl);
    let text = text.to_string();
    tokio::spawn(async move { hl.turn(text).await })
}

// -- the terminal -----------------------------------------------------------

/// Committed rows as the terminal holds them: a replacement starts over.
fn committed(entries: &[TypedTraceEntry]) -> Vec<StyledLine> {
    let mut rows = Vec::new();
    for entry in entries {
        match entry.kind {
            WriteKind::Committed => rows.extend(entry.lines.iter().cloned()),
            WriteKind::Replaced => rows = entry.lines.clone(),
            _ => {}
        }
    }
    rows
}

/// What is on screen and in scrollback: the transcript, then the live rows.
fn screen(entries: &[TypedTraceEntry]) -> String {
    let mut rows = committed(entries);
    if let Some(live) = entries
        .iter()
        .rev()
        .find(|entry| entry.kind == WriteKind::Live)
    {
        rows.extend(live.lines.iter().cloned());
    }
    rows.iter()
        .map(StyledLine::plain_text)
        .collect::<Vec<_>>()
        .join("\n")
}

struct Terminal {
    typed: Arc<Mutex<Vec<TypedTraceEntry>>>,
    input: SharedQueueInput,
    handle: tokio::task::JoinHandle<ResultOf<()>>,
}

impl Terminal {
    fn start(hl: &Arc<PersistentHeadless>) -> Terminal {
        let clock: Arc<dyn Clock> = Arc::new(ManualClock::new());
        let sink = CaptureSink::new(clock.clone());
        let typed = sink.typed_trace_handle();
        let input = SharedQueueInput::new();
        let handle = tokio::spawn(run_terminal_with_theme(
            Arc::clone(hl),
            input.clone(),
            sink,
            clock,
            LoopConfig {
                width: 70,
                height: 30,
                tick_interval: Duration::from_millis(1),
            },
            None,
            ColorCapability::TrueColor,
        ));
        Terminal {
            typed,
            input,
            handle,
        }
    }

    fn screen(&self) -> String {
        screen(&self.typed.lock().unwrap())
    }

    /// Wait until the screen satisfies `ready`, and return it.
    async fn wait(&self, what: &str, ready: impl Fn(&str) -> bool) -> String {
        let seen = tokio::time::timeout(DEADLOCK, async {
            loop {
                let screen = self.screen();
                if ready(&screen) {
                    return screen;
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await;
        seen.unwrap_or_else(|_| panic!("never saw {what}:\n{}", self.screen()))
    }

    async fn shows(&self, needle: &str) -> String {
        self.wait(needle, |screen| screen.contains(needle)).await
    }

    /// Wait for the screen to hold every needle and no row of `gone`, after
    /// the transcript was redrawn.
    async fn redrawn(&self, needles: &[&str], gone: &[&str]) -> String {
        self.wait(&format!("{needles:?} without {gone:?}"), |screen| {
            needles.iter().all(|needle| screen.contains(needle))
                && gone.iter().all(|needle| !screen.contains(needle))
        })
        .await
    }

    fn type_text(&self, text: &str) {
        for character in text.chars() {
            self.input.push(InputEvent::Char(character));
        }
    }

    fn command(&self, line: &str) {
        self.type_text(line);
        // With the argument menu open, the first Enter takes the
        // suggestion; the second submits. On an empty draft it does nothing.
        self.input.push(InputEvent::Enter);
        self.input.push(InputEvent::Enter);
    }

    fn key(&self, name: &str) {
        self.input
            .push(InputEvent::Key(KeyStroke::named(name, None)));
    }

    async fn stop(self) {
        within(async {
            while !self.handle.is_finished() {
                self.input.push(InputEvent::InterruptKey);
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await;
        self.handle.await.expect("terminal task panicked").unwrap();
    }
}

fn count(screen: &str, needle: &str) -> usize {
    screen.matches(needle).count()
}

// -- tests -------------------------------------------------------------------

#[tokio::test]
async fn an_idle_switch_redraws_every_surface_and_nil_restores_the_native_look() {
    let fixture = Fixture::new();
    let plugin = fixture.plugin();
    let hl = fixture.open(&[plugin]).await;
    fixture.model.push(
        Vec::new(),
        None,
        "",
        vec![call("r1", "read", json!({ "path": "notes.md" }))],
    );
    fixture.model.say("FIRSTREPLY");
    let terminal = Terminal::start(&hl);
    within(turn(&hl, "hello there")).await.unwrap().unwrap();
    let before = terminal.shows("FIRSTREPLY").await;
    for row in [
        "ALPHA-ASKS",
        "ALPHA-SAYS",
        "ALPHA-TOOL read success",
        "ALPHA-FOOTER",
        "A>",
    ] {
        assert!(before.contains(row), "{row}:\n{before}");
    }

    terminal.command("/look beta");
    let beta = terminal
        .redrawn(
            &[
                "BETA-ASKS hello there",
                "BETA-SAYS",
                "BETA-TOOL read success",
                "BETA-NOTE chose beta",
                "BETA-FOOTER",
                "B>",
            ],
            &["ALPHA", "A>"],
        )
        .await;
    assert_eq!(count(&beta, "FIRSTREPLY"), 1, "{beta}");
    assert_eq!(count(&beta, "BETA-TOOL read"), 1, "{beta}");

    // The next turn commits in the new look.
    fixture.model.say("SECONDREPLY");
    within(turn(&hl, "again")).await.unwrap().unwrap();
    let after = terminal.shows("SECONDREPLY").await;
    assert!(!after.contains("ALPHA"), "{after}");

    terminal.command("/look none");
    let native = terminal
        .redrawn(
            &["chose none", "Write a message", "FIRSTREPLY", "SECONDREPLY"],
            &["ALPHA", "BETA", "A>", "B>"],
        )
        .await;
    assert_eq!(count(&native, "chose beta"), 1, "{native}");
    terminal.stop().await;
    hl.shutdown().await;
}

#[tokio::test]
async fn a_switch_during_streaming_keeps_the_turn_and_its_text() {
    let fixture = Fixture::new();
    let plugin = fixture.plugin();
    let hl = fixture.open(&[plugin]).await;
    let gate = Arc::new(Notify::new());
    let whole = "STABLEPART paragraph.\n\nTAILPART is still coming";
    fixture.model.push(
        vec![whole.to_string()],
        Some(Arc::clone(&gate)),
        whole,
        Vec::new(),
    );
    let terminal = Terminal::start(&hl);
    let running = turn(&hl, "stream");
    let before = terminal.shows("TAILPART").await;
    assert!(before.contains("ALPHA-SPIN"), "{before}");

    terminal.command("/look beta");
    let during = terminal
        .redrawn(
            &["BETA-SPIN", "BETA-FOOTER", "STABLEPART", "TAILPART"],
            &["ALPHA"],
        )
        .await;
    assert_eq!(count(&during, "STABLEPART"), 1, "{during}");
    assert_eq!(count(&during, "TAILPART"), 1, "{during}");
    assert!(!running.is_finished());

    gate.notify_one();
    within(running).await.unwrap().unwrap();
    let after = terminal
        .redrawn(&["TAILPART", "BETA-SAYS"], &["ALPHA", "BETA-SPIN"])
        .await;
    assert_eq!(count(&after, "STABLEPART"), 1, "{after}");
    assert_eq!(count(&after, "TAILPART"), 1, "{after}");
    terminal.stop().await;
    hl.shutdown().await;
}

#[tokio::test]
async fn a_switch_during_an_open_tool_call_keeps_the_call() {
    let fixture = Fixture::new();
    let plugin = fixture.plugin();
    let hl = fixture.open(&[plugin]).await;
    fixture.model.push(
        Vec::new(),
        None,
        "",
        vec![call(
            "s1",
            "shell",
            json!({ "command": "touch started; while [ ! -f go ]; do sleep 0.02; done; echo done" }),
        )],
    );
    fixture.model.say("AFTERTOOL");
    let terminal = Terminal::start(&hl);
    terminal.shows("ALPHA-FOOTER").await;
    let running = turn(&hl, "run it");
    // The call is running. Its waiting row is checked in running_tool_rows.rs;
    // here the look switch is checked once the call has finished.
    within(async {
        while !fixture.path("work/started").exists() {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
    terminal.shows("ALPHA-SPIN").await;

    terminal.command("/look beta");
    terminal
        .redrawn(&["BETA-ASKS run it", "BETA-SPIN"], &["ALPHA"])
        .await;
    assert!(!running.is_finished());

    std::fs::write(fixture.path("work/go"), "").unwrap();
    within(running).await.unwrap().unwrap();
    let after = terminal
        .redrawn(
            &["AFTERTOOL", "BETA-TOOL shell success touch started"],
            &["ALPHA"],
        )
        .await;
    assert_eq!(count(&after, "BETA-TOOL shell"), 1, "{after}");
    terminal.stop().await;
    hl.shutdown().await;
}

#[tokio::test]
async fn a_tool_that_sets_a_look_redraws_without_any_input() {
    let fixture = Fixture::new();
    let plugin = fixture.plugin();
    let hl = fixture.open(&[plugin]).await;
    fixture
        .model
        .push(Vec::new(), None, "", vec![call("t1", "restyle", json!({}))]);
    fixture.model.say("RESTYLED");
    let terminal = Terminal::start(&hl);
    // Attach before the turn: a terminal that attaches while the tool runs
    // can draw the call and its result as separate native rows.
    terminal.shows("ALPHA-FOOTER").await;
    within(turn(&hl, "restyle yourself"))
        .await
        .unwrap()
        .unwrap();
    let screen = terminal
        .redrawn(
            &[
                "RESTYLED",
                "BETA-ASKS",
                "BETA-TOOL restyle success",
                "BETA-FOOTER",
            ],
            &["ALPHA"],
        )
        .await;
    assert_eq!(count(&screen, "RESTYLED"), 1, "{screen}");
    terminal.stop().await;
    hl.shutdown().await;
}

#[tokio::test]
async fn a_failing_look_keeps_the_old_one() {
    let fixture = Fixture::new();
    let plugin = fixture.plugin();
    let hl = fixture.open(&[plugin]).await;
    fixture.model.say("REPLY");
    let terminal = Terminal::start(&hl);
    within(turn(&hl, "hi")).await.unwrap().unwrap();
    terminal.shows("REPLY").await;

    terminal.command("/look broken");
    let screen = terminal.shows("this look is broken").await;
    for row in ["ALPHA-ASKS hi", "ALPHA-FOOTER", "A>"] {
        assert!(screen.contains(row), "{row}:\n{screen}");
    }
    assert!(!screen.contains("BROKEN-FOOTER"), "{screen}");
    assert!(!screen.contains("X>"), "{screen}");
    assert!(!screen.contains("chose broken"), "{screen}");
    terminal.stop().await;
    hl.shutdown().await;
}

#[tokio::test]
async fn draft_queue_and_notices_survive_a_switch_and_the_choice_is_restored() {
    let fixture = Fixture::new();
    let plugin = fixture.plugin();
    let hl = fixture.open(std::slice::from_ref(&plugin)).await;
    let terminal = Terminal::start(&hl);
    terminal.command("/look alpha");
    terminal.shows("ALPHA-NOTE chose alpha").await;

    let gate = Arc::new(Notify::new());
    fixture.model.push(
        Vec::new(),
        Some(Arc::clone(&gate)),
        "FIRSTANSWER",
        Vec::new(),
    );
    fixture.model.say("SECONDANSWER");
    let running = turn(&hl, "first");
    terminal.shows("ALPHA-SPIN").await;
    within(hl.followup("QUEUEDTEXT".to_string())).await.unwrap();
    terminal.shows("ALPHA-QUEUE QUEUEDTEXT").await;
    terminal.type_text("HALFTYPED");
    terminal.shows("HALFTYPED").await;

    terminal.key("f5");
    let screen = terminal
        .redrawn(
            &[
                "B> HALFTYPED",
                "BETA-QUEUE QUEUEDTEXT",
                "BETA-NOTE chose alpha",
                "BETA-NOTE chose beta",
                "BETA-SPIN",
            ],
            &["ALPHA"],
        )
        .await;
    assert_eq!(count(&screen, "chose alpha"), 1, "{screen}");

    gate.notify_one();
    within(running).await.unwrap().unwrap();
    terminal.shows("SECONDANSWER").await;
    terminal.stop().await;
    within(hl.shutdown()).await;

    // A new process over the same settings starts in the saved look.
    let resumed = fixture.headless(&[plugin]);
    within(resumed.resume("s1")).await.unwrap();
    let terminal = Terminal::start(&resumed);
    terminal
        .redrawn(&["BETA-FOOTER", "B>", "SECONDANSWER"], &["ALPHA"])
        .await;
    terminal.stop().await;
    resumed.shutdown().await;
}

#[tokio::test]
async fn another_plugins_registration_keeps_its_place_across_switches() {
    let fixture = Fixture::new();
    let plugin = fixture.plugin();
    let mine = fixture.outside.path().join("mine.lua");
    write(
        &mine,
        r#"return { setup = function()
            mote.ui.register_status(function() return { lines = { "MINE-FOOTER" } } end)
        end }"#,
    );
    let hl = fixture.open(&[plugin, mine]).await;
    let terminal = Terminal::start(&hl);
    terminal
        .redrawn(&["MINE-FOOTER", "A>"], &["ALPHA-FOOTER"])
        .await;
    terminal.command("/look beta");
    terminal
        .redrawn(&["MINE-FOOTER", "B>"], &["BETA-FOOTER", "ALPHA"])
        .await;
    terminal.command("/look none");
    terminal
        .redrawn(&["MINE-FOOTER", "Write a message"], &["A>", "B>"])
        .await;
    terminal.stop().await;
    hl.shutdown().await;
}

#[tokio::test]
async fn tab_completes_a_plugin_command_argument() {
    let fixture = Fixture::new();
    let plugin = fixture.plugin();
    let hl = fixture.open(&[plugin]).await;
    assert_eq!(
        within(SessionPort::complete_argument(
            &*hl,
            "look",
            "be",
            Vec::new()
        ))
        .await
        .unwrap(),
        ["beta"]
    );
    let terminal = Terminal::start(&hl);
    terminal.shows("ALPHA-FOOTER").await;
    terminal.type_text("/look br");
    terminal.shows("/look br").await;
    terminal.input.push(InputEvent::Tab);
    terminal.shows("/look broken").await;
    terminal.stop().await;
    hl.shutdown().await;
}

/// The cost of one switch in the real loop, from the key press to the
/// replaced transcript, over a long resumed session with the shipped Codex
/// and Claude Code presets as the two looks. Run with:
/// `cargo test --release --locked --test ui looks::look_switch_cost -- --ignored --nocapture`
#[tokio::test]
#[ignore = "measurement, not a check"]
async fn look_switch_cost() {
    const TURNS: usize = 120;
    const SWITCHES: usize = 41;
    let fixture = Fixture::new();
    let directory = fixture.outside.path().join("bench");
    // The presets are functions of `mote` that require their own files, so a
    // copy of the folder beside this init.lua is the plugin as a user would load it.
    copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("plugins/presets"),
        &directory,
    );
    let init = directory.join("init.lua");
    write(
        &init,
        r#"
local looks = { require("./codex.lua"), require("./claude-code.lua") }
local current = 1
local function apply()
    mote.ui.set_look(function() looks[current](mote) end)
end
return { setup = function()
    apply()
    mote.ui.register_action("cycle", function()
        current = 3 - current
        apply()
    end, { scope = "global", shortcut = "f5" })
end }
"#,
    );
    let hl = fixture.open(&[init]).await;
    for index in 0..TURNS {
        fixture.model.push(
            Vec::new(),
            None,
            "Looking at the file first.",
            vec![call(
                &format!("r{index}"),
                "read",
                json!({ "path": "notes.md" }),
            )],
        );
        fixture.model.say(&format!(
            "## Result {index}\n\nThe file holds **one** note with `inline code`.\n\n- first point\n- second point\n\n```rust\nfn main() {{ println!(\"{index}\"); }}\n```"
        ));
        within(hl.turn(format!("question number {index}")))
            .await
            .unwrap();
    }
    let terminal = Terminal::start(&hl);
    terminal
        .shows(&format!("question number {}", TURNS - 1))
        .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let replacements = |terminal: &Terminal| {
        terminal
            .typed
            .lock()
            .unwrap()
            .iter()
            .filter(|entry| entry.kind == WriteKind::Replaced)
            .count()
    };
    let mut times = Vec::new();
    let mut rows = 0;
    for _ in 0..SWITCHES {
        // Keep the trace from growing across switches.
        terminal.typed.lock().unwrap().clear();
        let start = Instant::now();
        terminal.key("f5");
        within(async {
            while replacements(&terminal) == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await;
        times.push(start.elapsed().as_secs_f64() * 1_000.0);
        rows = committed(&terminal.typed.lock().unwrap()).len();
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    times.sort_by(f64::total_cmp);
    println!(
        "look switch: {TURNS} turns, {rows} replayed rows, {SWITCHES} switches: median {:.1} ms, min {:.1} ms, max {:.1} ms",
        times[SWITCHES / 2],
        times[0],
        times[SWITCHES - 1],
    );
    terminal.stop().await;
    hl.shutdown().await;
}
