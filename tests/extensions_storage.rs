//! Phase 2E acceptance: the persistent headless lifecycle over the
//! real Lua extension host + JSONL store. Offline and deterministic:
//! the model is a scripted queue (an unexpected attempt fails the test),
//! saves are held/failed through a real Lua store plugin, and every
//! wait is an explicit barrier with a deadlock guard — no sleeps.

#[expect(
    dead_code,
    unused_imports,
    reason = "each suite uses its own part of the shared helpers"
)]
mod support;

use mote::headless::PreparedRoute;
use std::{
    future::Future,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use mote::retry::RetryPolicy;
use mote::{
    contracts::{
        Appender, DirectModel, Entry, Event, Fault, Limits, Message, Model, ModelAddress,
        ModelResolver, Pending, Pos, Preview, Request, ResultOf, Stop, TurnId,
    },
    headless::{PersistentConfig, PersistentHeadless},
    runtime::{CallbackKind, HostServices, InjectedDirectModel, InvokeRequest},
};
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::scripted::{Attempt, Gate, QueueModel, reply};
use support::call;

const DEADLOCK: Duration = Duration::from_secs(15);
const ALPHA: &str = "alpha-readme-content\n";
const BETA: &str = "beta-readme-content\n";

async fn within<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(DEADLOCK, future)
        .await
        .expect("deadlock guard expired")
}

// ---------------------------------------------------------------------------
// Scripted model + resolver (injected everywhere; never a real LLM).
// ---------------------------------------------------------------------------

struct TestResolver {
    aliases: Mutex<Vec<Option<String>>>,
}

impl TestResolver {
    fn new() -> Arc<TestResolver> {
        Arc::new(TestResolver {
            aliases: Mutex::new(Vec::new()),
        })
    }

    fn aliases(&self) -> Vec<Option<String>> {
        self.aliases.lock().unwrap().clone()
    }
}

impl ModelResolver for TestResolver {
    fn resolve(&self, alias: Option<&str>) -> ResultOf<ModelAddress> {
        self.aliases.lock().unwrap().push(alias.map(str::to_string));
        Ok(ModelAddress {
            model: "scripted".to_string(),
            connection: "scripted".to_string(),
        })
    }
}

// ---------------------------------------------------------------------------
// Fixture: temp work/store/home/plugin dirs + a headless builder.
// ---------------------------------------------------------------------------

struct Fixture {
    root: TempDir,
    work: PathBuf,
    store_root: PathBuf,
    home: PathBuf,
}

impl Fixture {
    fn new() -> Fixture {
        let root = TempDir::new().unwrap();
        let work = root.path().join("work");
        let store_root = root.path().join("store");
        let home = root.path().join("home");
        for dir in [&work, &store_root, &home] {
            std::fs::create_dir_all(dir).unwrap();
        }
        Fixture {
            root,
            work,
            store_root,
            home,
        }
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.root.path().join(rel)
    }

    fn write(&self, rel: &str, contents: &str) -> PathBuf {
        let path = self.path(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, contents).unwrap();
        path
    }

    fn jsonl_init(&self, init: Option<PathBuf>) -> Option<PathBuf> {
        let source = init
            .as_ref()
            .map(|path| std::fs::read_to_string(path).unwrap());
        if source
            .as_deref()
            .is_some_and(|text| text.contains("store.lua"))
        {
            return init;
        }
        let source = source.unwrap_or_else(|| "return {}".to_string());
        let source = source.replacen(
            "return {",
            "return {{name='bundled.store',opts={backend='jsonl'}},",
            1,
        );
        Some(self.write("plugins/jsonl-init.lua", &source))
    }

    fn headless(
        &self,
        model: Arc<QueueModel>,
        init: Option<PathBuf>,
        limits: Limits,
        events: Arc<Mutex<Vec<(TurnId, Event)>>>,
    ) -> (Arc<PersistentHeadless>, Arc<TestResolver>) {
        let resolver = TestResolver::new();
        let observe = {
            let events = Arc::clone(&events);
            Arc::new(move |turn: TurnId, event: Event| {
                events.lock().unwrap().push((turn, event));
            }) as mote::contracts::Observe
        };
        let headless = PersistentHeadless::new(PersistentConfig {
            init: self.jsonl_init(init),
            home: Some(self.home.clone()),
            store_root: self.store_root.clone(),
            directory: self.work.clone(),
            route: Some(PreparedRoute {
                effort: Default::default(),
                model: model as Arc<dyn Model>,
                resolver: Arc::clone(&resolver) as Arc<dyn ModelResolver>,
                limits,
            }),
            model_alias: None,
            observe,
        });
        headless.set_retry_policy(RetryPolicy {
            base: Duration::ZERO,
            ..RetryPolicy::DEFAULT
        });
        (Arc::new(headless), resolver)
    }
}

fn big_limits() -> Limits {
    Limits {
        window: 100_000,
        reserve: 1_000,
        framing: 100,
    }
}

fn events_log() -> Arc<Mutex<Vec<(TurnId, Event)>>> {
    Arc::new(Mutex::new(Vec::new()))
}

/// Flatten a conversation request into searchable strings.
fn entry_text(entry: &Entry) -> String {
    match entry {
        Entry::User(text) => text.text.clone(),
        Entry::Message(message) => message.for_model(),
        Entry::Assistant(reply) => {
            let mut text = reply.text.clone();
            for call in &reply.calls {
                text.push_str(&call.id);
                text.push_str(&call.name);
                text.push_str(&call.args);
            }
            text
        }
        Entry::Tool(outcome) => format!("{}:{:?}:{}", outcome.id, outcome.status, outcome.content),
        Entry::Extension(entry) => entry.payload.to_string(),
    }
}

fn request_texts(request: &Request) -> Vec<String> {
    request
        .input
        .iter()
        .map(|message| match message {
            Message::Instruction(text) => text.clone(),
            Message::Conversation(entry) => entry_text(entry),
        })
        .collect()
}

fn request_joined(request: &Request) -> String {
    request_texts(request).join("\n<<<MSG>>>\n")
}

/// Parse a session file (header line + one RecordData JSON per line).
fn session_records(store_root: &Path, filename: &str) -> Vec<Value> {
    let path = store_root.join(filename);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("cannot read {}: {err}", path.display()));
    let mut lines = text.lines();
    let header: Value = serde_json::from_str(lines.next().expect("header line")).unwrap();
    assert_eq!(header["mote_header"], json!(1), "first line is the header");
    lines
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("record line decodes"))
        .collect()
}

fn outcomes_named(records: &[Value], id: &str) -> Vec<Value> {
    records
        .iter()
        .filter(|record| {
            record["entry"]["kind"] == "tool" && record["entry"]["outcome"]["id"] == id
        })
        .cloned()
        .collect()
}

async fn turn_ok(headless: &PersistentHeadless, text: &str) {
    within(headless.turn(text.to_string()))
        .await
        .unwrap_or_else(|fault| panic!("turn {text:?} failed: {fault:?}"));
}

/// The shared README scenario run under each independent swap:
/// read the file (call c1), fix the "teh" typo (call c2), then
/// explain the fix. Exactly one edit lands in the file.
const TYPO_README: &str = "# Proejct\nFix teh typo in this file.\n";
const FIXED_README: &str = "# Proejct\nFix the typo in this file.\n";

async fn readme_typo_turn(headless: &PersistentHeadless, model: &QueueModel) {
    model.reply("", vec![call("c1", "read", json!({ "path": "README.md" }))]);
    model.reply(
        "",
        vec![call(
            "c2",
            "edit",
            json!({ "path": "README.md", "old": "teh", "new": "the" }),
        )],
    );
    model.reply("Explained: 'teh' now reads 'the'.", vec![]);
    turn_ok(headless, "Fix the README typo and explain it").await;
}

/// The six persisted entries of `readme_typo_turn`: user, assistant
/// (c1 read), tool outcome, assistant (c2 edit), tool outcome,
/// assistant explanation — with the original call ids intact and
/// the file fixed exactly once.
fn assert_readme_typo_records(records: &[Value], fx: &Fixture) {
    assert_eq!(records.len(), 6, "six entries persisted: {records:?}");
    for (index, record) in records.iter().enumerate() {
        assert_eq!(
            record["pos"],
            json!(index + 1),
            "positions are contiguous from 1: {records:?}"
        );
    }
    let kinds: Vec<&str> = records
        .iter()
        .map(|r| r["entry"]["kind"].as_str().expect("entry kind"))
        .collect();
    assert_eq!(
        kinds,
        [
            "user",
            "assistant",
            "tool",
            "assistant",
            "tool",
            "assistant"
        ],
        "entry sequence: {records:?}"
    );
    let first_call = &records[1]["entry"]["reply"]["calls"][0];
    assert_eq!(
        first_call["id"],
        json!("c1"),
        "original read call id: {records:?}"
    );
    assert_eq!(first_call["name"], json!("read"));
    let second_call = &records[3]["entry"]["reply"]["calls"][0];
    assert_eq!(
        second_call["id"],
        json!("c2"),
        "original edit call id: {records:?}"
    );
    assert_eq!(second_call["name"], json!("edit"));
    let read_outcomes = outcomes_named(records, "c1");
    assert_eq!(read_outcomes.len(), 1, "c1 resolved once: {records:?}");
    assert_eq!(
        read_outcomes[0]["entry"]["outcome"]["status"],
        json!("succeeded")
    );
    assert_eq!(
        read_outcomes[0]["entry"]["outcome"]["content"],
        json!(TYPO_README),
        "c1 read the typo version"
    );
    let edit_outcomes = outcomes_named(records, "c2");
    assert_eq!(edit_outcomes.len(), 1, "c2 resolved once: {records:?}");
    assert_eq!(
        edit_outcomes[0]["entry"]["outcome"]["status"],
        json!("succeeded")
    );
    assert_eq!(
        edit_outcomes[0]["entry"]["outcome"]["content"],
        json!("Replaced 1 occurrence in README.md."),
        "c2 edit landed exactly once"
    );
    let explanation = records[5]["entry"]["reply"]["text"]
        .as_str()
        .expect("explanation text");
    assert!(
        explanation.contains("Explained"),
        "final entry explains the fix: {explanation}"
    );
    assert_eq!(
        std::fs::read_to_string(fx.work.join("README.md")).unwrap(),
        FIXED_README,
        "file fixed exactly once"
    );
}

// ---------------------------------------------------------------------------
// 1. Lifecycle: create/list/resume/fork/reload, descriptor-rooted tools.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn lifecycle_create_list_resume_fork_reload_and_isolation() {
    let fx = Fixture::new();
    let work_b = fx.path("work-b");
    std::fs::create_dir_all(&work_b).unwrap();
    fx.write("work/README.md", ALPHA);
    std::fs::write(work_b.join("README.md"), BETA).unwrap();

    let model = QueueModel::new();
    model.reply("", vec![call("c1", "read", json!({ "path": "README.md" }))]);
    model.reply("done-1", vec![]);
    model.reply("done-2", vec![]);
    model.reply("", vec![call("k1", "read", json!({ "path": "README.md" }))]);
    model.reply("child-done", vec![]);
    model.reply(
        "",
        vec![call(
            "k2",
            "edit",
            json!({ "path": "README.md", "old": "beta", "new": "gamma" }),
        )],
    );
    model.reply("edited", vec![]);
    model.reply("", vec![call("c1", "read", json!({ "path": "README.md" }))]);
    model.reply("parent-done", vec![]);
    model.reply("reloaded-ok", vec![]);

    let (hl, _resolver) = fx.headless(model.clone(), None, big_limits(), events_log());
    let created = within(hl.create("s1")).await.unwrap();
    assert_eq!(created.id, "s1");
    assert_eq!(created.directory, fx.work);
    assert_eq!(hl.session_id().as_deref(), Some("s1"));

    turn_ok(&hl, "read it").await;
    turn_ok(&hl, "again").await;
    let through = hl.confirmed_through();
    assert_eq!(through, 6, "user/assistant/tool/assistant + user/assistant");

    let listed: Vec<String> = within(hl.list())
        .await
        .unwrap()
        .into_iter()
        .map(|d| d.id)
        .collect();
    assert_eq!(listed, vec!["s1".to_string()]);

    let child = within(hl.fork(through, Some(work_b.clone())))
        .await
        .unwrap();
    assert_ne!(child.id, "s1");
    assert_eq!(child.lineage.parent.as_deref(), Some("s1"));
    assert_eq!(child.lineage.forked_through, Some(through));
    assert_eq!(hl.directory(), work_b);

    // Child tools root follows the fork descriptor directory (B).
    turn_ok(&hl, "read child").await;
    let child_records = session_records(&fx.store_root, &format!("{}.jsonl", child.id));
    let child_outcomes = outcomes_named(&child_records, "k1");
    assert_eq!(child_outcomes.len(), 1);
    assert!(
        child_outcomes[0]["entry"]["outcome"]["content"]
            .as_str()
            .unwrap()
            .contains("beta-readme"),
        "child read came from directory B: {child_outcomes:?}"
    );

    // Fork-before-edit isolation: editing in the child leaves A intact.
    turn_ok(&hl, "edit child").await;
    assert_eq!(
        std::fs::read_to_string(work_b.join("README.md")).unwrap(),
        "gamma-readme-content\n"
    );
    assert_eq!(
        std::fs::read_to_string(fx.work.join("README.md")).unwrap(),
        ALPHA
    );

    let listed: Vec<String> = within(hl.list())
        .await
        .unwrap()
        .into_iter()
        .map(|d| d.id)
        .collect();
    assert!(listed.contains(&"s1".to_string()) && listed.contains(&child.id));

    // Resume switches back on a fresh VM; tools root follows A again.
    let resumed = within(hl.resume("s1")).await.unwrap();
    assert_eq!(resumed.directory, fx.work);
    assert_eq!(hl.directory(), fx.work);
    turn_ok(&hl, "read parent").await;
    let parent_records = session_records(&fx.store_root, "s1.jsonl");
    let parent_reads: Vec<&Value> = parent_records
        .iter()
        .filter(|r| r["entry"]["kind"] == "tool")
        .collect();
    assert!(parent_reads.iter().any(|r| {
        r["entry"]["outcome"]["content"]
            .as_str()
            .unwrap()
            .contains("alpha-readme")
    }));

    within(hl.reload()).await.unwrap();
    turn_ok(&hl, "after reload").await;

    let requests = model.requests();
    assert_eq!(requests.len(), 10);
    assert!(requests.iter().all(|r| r.model == "scripted"));
    model.check_exhausted();
    within(hl.shutdown()).await;
}

// ---------------------------------------------------------------------------
// 2. README swaps via real init.lua: tool, context manager, store.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn plugin_read_tool_swap_via_real_init() {
    let fx = Fixture::new();
    fx.write("work/README.md", TYPO_README);
    let readme_abs = fx.work.join("README.md");
    fx.write(
        "plugins/reader.lua",
        &format!(
            r#"return {{ setup = function()
    mote.tools.register("read", function(_call)
        local text = mote.fs.read_text("{}")
        return text or "plugin-read-missing"
    end, {{ type = "object", title = "PLUGINREAD" }})
end }}"#,
            readme_abs.display()
        ),
    );
    let init = fx.write("plugins/init.lua", r#"return { "./reader.lua" }"#);

    let model = QueueModel::new();

    let (hl, _r) = fx.headless(model.clone(), Some(init), big_limits(), events_log());
    within(hl.create("s1")).await.unwrap();
    readme_typo_turn(&hl, &model).await;

    let requests = model.requests();
    let read_def = requests[0]
        .tools
        .iter()
        .find(|d| d.name == "read")
        .expect("read definition present");
    assert!(
        read_def.schema.contains("PLUGINREAD"),
        "selected plugin def: {}",
        read_def.schema
    );
    let records = session_records(&fx.store_root, "s1.jsonl");
    assert_readme_typo_records(&records, &fx);
    model.check_exhausted();
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn competing_editors_warn_keep_native_both_orders_and_explicit_winner() {
    fn editor_source(tag: &str) -> String {
        format!(
            r#"return {{ setup = function()
    mote.tools.register("edit", function(_call) return "{tag}-result" end, {{ type = "object", title = "{tag}" }})
end }}"#
        )
    }
    // Two competing user editors: warn and keep the native tool,
    // in either declaration order.
    for order in [
        ["./editor-a.lua", "./editor-b.lua"],
        ["./editor-b.lua", "./editor-a.lua"],
    ] {
        let fx = Fixture::new();
        fx.write("work/README.md", ALPHA);
        fx.write("plugins/editor-a.lua", &editor_source("EDITORA"));
        fx.write("plugins/editor-b.lua", &editor_source("EDITORB"));
        let entries = order
            .iter()
            .map(|file| format!("{{ \"{file}\" }}"))
            .collect::<Vec<_>>()
            .join(", ");
        let init = fx.write("plugins/init.lua", &format!("return {{ {entries} }}"));
        let model = QueueModel::new();
        model.reply(
            "",
            vec![call(
                "c1",
                "edit",
                json!({ "path": "README.md", "old": "alpha", "new": "omega" }),
            )],
        );
        model.reply("done", vec![]);
        let (hl, _r) = fx.headless(model.clone(), Some(init), big_limits(), events_log());
        within(hl.create("s1")).await.unwrap();
        turn_ok(&hl, "edit it").await;
        let diagnostics = hl.diagnostics();
        assert!(
            diagnostics.iter().any(|d| d.message.contains("tool.edit")
                && d.message.contains("./editor-a.lua")
                && d.message.contains("./editor-b.lua")
                && d.message.contains("keeping the native built-in tool")),
            "competing editors warn in either order: {diagnostics:?}"
        );
        let requests = model.requests();
        let edit_def = requests[0]
            .tools
            .iter()
            .find(|d| d.name == "edit")
            .expect("edit definition present");
        assert!(
            !edit_def.schema.contains("EDITORA") && !edit_def.schema.contains("EDITORB"),
            "native edit schema retained: {}",
            edit_def.schema
        );
        let records = session_records(&fx.store_root, "s1.jsonl");
        let outcomes = outcomes_named(&records, "c1");
        assert_eq!(
            outcomes[0]["entry"]["outcome"]["content"],
            json!("Replaced 1 occurrence in README.md."),
            "native edit result retained"
        );
        assert_eq!(
            std::fs::read_to_string(fx.work.join("README.md")).unwrap(),
            "omega-readme-content\n"
        );
        model.check_exhausted();
        within(hl.shutdown()).await;
    }
    // An explicit mote.extensions.use selection picks the winner outright.
    let fx = Fixture::new();
    fx.write("work/README.md", ALPHA);
    fx.write("plugins/editor-a.lua", &editor_source("EDITORA"));
    fx.write("plugins/editor-b.lua", &editor_source("EDITORB"));
    let init = fx.write(
        "plugins/init.lua",
        "mote.extensions.use(\"tool.edit\", \"./editor-b.lua\")\nreturn { { \"./editor-b.lua\" }, { \"./editor-a.lua\" } }",
    );
    let model = QueueModel::new();
    model.reply(
        "",
        vec![call(
            "c1",
            "edit",
            json!({ "path": "README.md", "old": "alpha", "new": "omega" }),
        )],
    );
    model.reply("done", vec![]);
    let (hl, _r) = fx.headless(model.clone(), Some(init), big_limits(), events_log());
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, "edit it").await;
    let diagnostics = hl.diagnostics();
    assert!(
        !diagnostics.iter().any(|d| d
            .message
            .contains("multiple extensions register role 'tool.edit'")),
        "explicit winner needs no competition warning: {diagnostics:?}"
    );
    let requests = model.requests();
    let edit_def = requests[0]
        .tools
        .iter()
        .find(|d| d.name == "edit")
        .expect("edit definition present");
    assert!(
        edit_def.schema.contains("EDITORB"),
        "winner schema: {}",
        edit_def.schema
    );
    let records = session_records(&fx.store_root, "s1.jsonl");
    let outcomes = outcomes_named(&records, "c1");
    assert_eq!(
        outcomes[0]["entry"]["outcome"]["content"],
        json!("EDITORB-result"),
        "explicitly selected editor ran"
    );
    assert_eq!(
        std::fs::read_to_string(fx.work.join("README.md")).unwrap(),
        ALPHA,
        "selected plugin editor owns the result (native edit did not run)"
    );
    model.check_exhausted();
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn custom_context_manager_swap_via_real_init() {
    let fx = Fixture::new();
    fx.write("work/README.md", TYPO_README);
    fx.write(
        "plugins/manager.lua",
        r#"return { setup = function()
    mote.context.register({
        select = function(ctx)
            local items = {}
            items[#items + 1] = { kind = "new", message = { kind = "instruction", text = "custom-manager-guidance" } }
            if ctx.through ~= nil and ctx.through >= 1 then
                items[#items + 1] = { kind = "history", first = 1, last = ctx.through }
            end
            return items
        end,
        compact = function(_ctx) return nil end,
    })
end }"#,
    );
    let init = fx.write("plugins/init.lua", r#"return { "./manager.lua" }"#);

    let model = QueueModel::new();

    let (hl, _r) = fx.headless(model.clone(), Some(init), big_limits(), events_log());
    within(hl.create("s1")).await.unwrap();
    readme_typo_turn(&hl, &model).await;

    let requests = model.requests();
    assert_eq!(requests.len(), 3);
    for request in &requests {
        assert_eq!(
            request.input[0],
            Message::Instruction("custom-manager-guidance".to_string())
        );
    }
    assert!(request_joined(&requests[0]).contains("Fix the README typo"));
    assert_eq!(hl.last_preparations(), 3);
    let records = session_records(&fx.store_root, "s1.jsonl");
    assert_readme_typo_records(&records, &fx);
    model.check_exhausted();
    within(hl.shutdown()).await;
}

/// Selects all of history by reference, except where the newest prompt asks it
/// to break or to rewrite a call group.
const SPLITTING_MANAGER: &str = r#"return { setup = function()
    local function new(entry)
        return { kind = "new", message = { kind = "conversation", entry = entry } }
    end
    local function calls(id)
        local call = { id = id, name = "read", args = "{}" }
        return new({ kind = "assistant", reply = { text = "", calls = { call } } })
    end
    local function result(id)
        return new({ kind = "tool", outcome = { id = id, status = "succeeded", content = "made up" } })
    end
    mote.context.register({
        select = function(ctx)
            local records = mote.history.read(1, ctx.through)
            local asked, prompt
            for _, record in ipairs(records) do
                if record.entry.kind == "user" then asked, prompt = record.entry.text, record.pos end
            end
            local newest = { kind = "history", first = prompt, last = prompt }
            if asked == "make up a call" then return { calls("n1"), newest } end
            if asked == "make up a result" then return { result("n2"), newest } end
            if asked == "share an ID" then
                local shared = calls("n5")
                local group = shared.message.entry.reply.calls
                group[2] = group[1]
                return { shared, result("n5"), result("n5"), newest }
            end
            if asked == "answer twice" then return { calls("n3"), result("n3"), result("n3"), newest } end
            local drop = asked == "drop the results" or (asked == "overflow" and ctx.overflow)
            local items = {}
            for _, record in ipairs(records) do
                local entry = record.entry
                if entry.kind ~= "tool" or not (drop or asked == "mix") then
                    items[#items + 1] = { kind = "history", first = record.pos, last = record.pos }
                elseif asked == "mix" then
                    entry.outcome.content = "shortened"
                    items[#items + 1] = new(entry)
                end
            end
            if asked == "mix" then
                table.insert(items, 1, calls("n4"))
                table.insert(items, 2, result("n4"))
            end
            return items
        end,
        compact = function(_ctx) return nil end,
    })
end }"#;

/// A selection that splits a tool call from its result fails the step before
/// the model is asked, and says which manager made it and which call it is.
#[tokio::test]
async fn a_selection_that_splits_a_call_from_its_result_is_refused() {
    let fx = Fixture::new();
    fx.write("work/README.md", ALPHA);
    fx.write("plugins/manager.lua", SPLITTING_MANAGER);
    let init = fx.write("plugins/init.lua", r#"return { "./manager.lua" }"#);
    let model = QueueModel::new();
    model.reply("", vec![call("c1", "read", json!({ "path": "README.md" }))]);
    model.reply("read it", vec![]);
    let (hl, _r) = fx.headless(model.clone(), Some(init), big_limits(), events_log());
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, "read the README").await;

    let refused = async |prompt: &str, expected: &str| {
        let asked = model.requests().len();
        let fault = within(hl.turn(prompt.to_string())).await.unwrap_err();
        let Fault::Extension { owner, message } = &fault else {
            panic!("{prompt}: {fault:?}");
        };
        assert!(owner.ends_with("manager.lua"), "{prompt}: {owner}");
        assert_eq!(message, expected, "{prompt}");
        assert_eq!(model.requests().len(), asked, "{prompt}");
    };
    refused(
        "drop the results",
        r#"tool call "c1" has no result in the request"#,
    )
    .await;
    refused(
        "make up a call",
        r#"tool call "n1" has no result in the request"#,
    )
    .await;
    refused(
        "make up a result",
        r#"the request has a result for tool call "n2" without the call"#,
    )
    .await;
    refused(
        "answer twice",
        r#"the request has two results for tool call "n3""#,
    )
    .await;

    // The smaller selection asked for after an overflow is checked too.
    model.fail(Stop::ContextOverflow);
    let asked = model.requests().len();
    let fault = within(hl.turn("overflow".to_string())).await.unwrap_err();
    assert!(
        matches!(&fault, Fault::Extension { message, .. } if message.contains(r#""c1""#)),
        "{fault:?}"
    );
    assert_eq!(model.requests().len(), asked + 1);

    // References and new messages may make up a group between them.
    model.reply("mixed", vec![]);
    turn_ok(&hl, "mix").await;
    let request = model.requests().pop().unwrap();
    let results: Vec<(&str, &str)> = request
        .input
        .iter()
        .filter_map(|message| match message {
            Message::Conversation(Entry::Tool(outcome)) => {
                Some((outcome.id.as_str(), outcome.content.as_str()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(results, [("n4", "made up"), ("c1", "shortened")]);
    model.check_exhausted();
    refused(
        "share an ID",
        r#"two tool calls of one reply in the request have the ID "n5""#,
    )
    .await;
    within(hl.shutdown()).await;
}

/// Nothing Mote writes leaves a call group split: after each way a turn can
/// stop or a history can be branched, the next request still passes.
#[tokio::test]
async fn histories_mote_writes_keep_each_call_with_its_result() {
    use mote::terminal::SessionPort;
    let fx = Fixture::new();
    fx.write("work/README.md", ALPHA);
    let model = QueueModel::new();
    let (hl, _r) = fx.headless(model.clone(), None, big_limits(), events_log());
    within(hl.create("s1")).await.unwrap();
    let read = |id| call(id, "read", json!({ "path": "README.md" }));

    // Interrupted while the first of two calls runs.
    let wait = "touch started; while [ ! -f go ]; do sleep 0.02; done";
    model.reply(
        "",
        vec![call("c1", "shell", json!({ "command": wait })), read("c2")],
    );
    let running = tokio::spawn({
        let hl = Arc::clone(&hl);
        async move { hl.turn("interrupt me".to_string()).await }
    });
    within(async {
        while !fx.work.join("started").exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    let turn = within(SessionPort::attach(&*hl))
        .await
        .unwrap()
        .snapshot
        .turn;
    within(SessionPort::interrupt(&*hl, turn.unwrap()))
        .await
        .unwrap();
    assert!(matches!(
        within(running).await.unwrap(),
        Err(Fault::Cancelled)
    ));

    // Failed after a tool ran, then retried.
    model.reply("", vec![read("c3")]);
    model.fail(Stop::Failed);
    within(hl.turn("fail after a tool".to_string()))
        .await
        .unwrap_err();
    model.reply("retried", vec![]);
    within(hl.retry()).await.unwrap();

    let shell = mote::user_shell::ShellCommand {
        command: "echo from-the-user".to_string(),
        hidden: false,
    };
    within(SessionPort::run_shell(
        &*hl,
        shell,
        Default::default(),
        Arc::new(|_| {}),
    ))
    .await
    .unwrap();
    model.reply("seen", vec![]);
    turn_ok(&hl, "after a command").await;

    // Closed with a call saved and no result for it, then resumed.
    within(hl.shutdown()).await;
    let pos = session_records(&fx.store_root, "s1.jsonl").len() + 1;
    let unfinished = json!({ "pos": pos, "entry": { "kind": "assistant", "reply": {
        "text": "", "calls": [{ "id": "c4", "name": "read", "args": "{}" }] } } });
    {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(fx.store_root.join("s1.jsonl"))
            .unwrap();
        writeln!(file, "{unfinished}").unwrap();
    }
    let (hl, _r) = fx.headless(model.clone(), None, big_limits(), events_log());
    within(hl.resume("s1")).await.unwrap();
    assert_eq!(hl.last_recovery(), [pos as u64 + 1]);
    model.reply("resumed", vec![]);
    turn_ok(&hl, "after resuming").await;

    let through = hl.confirmed_through();
    within(hl.fork(through, None)).await.unwrap();
    model.reply("forked", vec![]);
    turn_ok(&hl, "after forking").await;

    let prompts = within(hl.rewind_targets()).await.unwrap();
    within(hl.rewind(prompts[2].prompt)).await.unwrap();
    model.reply("rewound", vec![]);
    turn_ok(&hl, "after rewinding").await;

    let request = model.requests().pop().unwrap();
    let answered = request
        .input
        .iter()
        .filter(|message| matches!(message, Message::Conversation(Entry::Tool(_))))
        .count();
    assert_eq!(answered, 3, "c1 to c3 are still in the conversation");
    model.check_exhausted();
    within(hl.shutdown()).await;
}

/// The results of two calls under one ID can't be told apart, so no fork keeps
/// such a reply, and the store is not asked to make one.
#[tokio::test]
async fn no_fork_keeps_two_calls_with_one_id() {
    let fx = Fixture::new();
    fx.write("work/README.md", ALPHA);
    let model = QueueModel::new();
    let (hl, _r) = fx.headless(model.clone(), None, big_limits(), events_log());
    within(hl.create("s1")).await.unwrap();
    model.reply("first", vec![]);
    turn_ok(&hl, "one").await;
    let before = hl.confirmed_through();

    // The calls run, and the request with their results is refused.
    let read = || call("same", "read", json!({ "path": "README.md" }));
    model.reply("", vec![read(), read()]);
    within(hl.turn("two".to_string())).await.unwrap_err();

    let saved = || std::fs::read_dir(&fx.store_root).unwrap().count();
    let sessions = saved();
    let fault = within(hl.fork(hl.confirmed_through(), None))
        .await
        .unwrap_err();
    assert!(
        matches!(&fault, Fault::Invalid(message) if message.contains("one ID")),
        "{fault:?}"
    );
    assert_eq!(saved(), sessions, "the store made no fork");

    // Rewinding goes back to before the reply, which works.
    let prompts = within(hl.rewind_targets()).await.unwrap();
    assert_eq!(prompts[1].fork_at, Some(before));
    within(hl.fork(before, None)).await.unwrap();
    model.check_exhausted();
    within(hl.shutdown()).await;
}

/// Recovery gives every call a result of its own, also two under one ID.
#[tokio::test]
async fn resume_records_a_result_for_each_call_without_one() {
    let fx = Fixture::new();
    let model = QueueModel::new();
    model.reply("first", vec![]);
    let (hl, _r) = fx.headless(model.clone(), None, big_limits(), events_log());
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, "one").await;
    within(hl.shutdown()).await;

    // Closed after one of the two calls had its result.
    let pos = session_records(&fx.store_root, "s1.jsonl").len() + 1;
    let call = json!({ "id": "d", "name": "read", "args": "{}" });
    let saved = [
        json!({ "pos": pos, "entry": { "kind": "assistant",
            "reply": { "text": "", "calls": [call, call] } } }),
        json!({ "pos": pos + 1, "entry": { "kind": "tool",
            "outcome": { "id": "d", "status": "succeeded", "content": "read" } } }),
    ];
    {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(fx.store_root.join("s1.jsonl"))
            .unwrap();
        for record in saved {
            writeln!(file, "{record}").unwrap();
        }
    }
    let (hl, _r) = fx.headless(model.clone(), None, big_limits(), events_log());
    within(hl.resume("s1")).await.unwrap();
    assert_eq!(hl.last_recovery(), [pos as u64 + 2]);
    within(hl.shutdown()).await;
}

/// A minimal but real Lua session store over `mote.store.io`
/// (file "c-<id>.dat": header line + RecordData lines). `hold_pos`
/// makes append of that position poll for a "release-hold" marker
/// file in the store root (an explicit test gate); `fail_pos` makes
/// append of that position fail outright.
fn custom_store_source(hold_pos: Option<u64>, fail_pos: Option<u64>) -> String {
    let hold = hold_pos.map_or("-1".to_string(), |pos| pos.to_string());
    let fail = fail_pos.map_or("-1".to_string(), |pos| pos.to_string());
    r#"local HOLD_POS = __HOLD__
local FAIL_POS = __FAIL__
local current = nil
local function fname(id) return "c-" .. id .. ".dat" end
local function descriptor(s)
    return { id = s.id, directory = s.directory,
        lineage = { parent = s.parent, forked_through = s.forked_through },
        confirmed = s.confirmed }
end
local function normalize(rec)
    if type(rec) == "table" and type(rec.entry) == "table" and rec.entry.kind == "assistant" then
        local reply = rec.entry.reply
        if reply ~= nil and (reply.calls == nil or (type(reply.calls) == "table" and #reply.calls == 0)) then
            reply.calls = mote.json.array()
        end
    end
    return rec
end
local function load(id)
    local handle = mote.store.io.open(fname(id))
    local len = mote.store.io.len(handle)
    local text = mote.store.io.read_at(handle, 0, len)
    local sess = { id = id, handle = handle, file_len = len, records = {}, raw = {}, confirmed = 0 }
    local first = true
    for line in string.gmatch(text, "([^\n]*)\n") do
        if first then
            local h = mote.json.decode(line)
            sess.directory = h.directory
            sess.parent = h.parent
            sess.forked_through = h.forked_through
            first = false
        elseif line ~= "" then
            local rec = normalize(mote.json.decode(line))
            sess.records[#sess.records + 1] = rec
            sess.raw[#sess.raw + 1] = line
            if rec.pos > sess.confirmed then sess.confirmed = rec.pos end
        end
    end
    return sess
end
local function list_sessions()
    local files = mote.store.io.list("")
    local ids = {}
    for i = 1, #files do
        local id = string.match(files[i].name, "^c%-(.+)%.dat$")
        if id ~= nil then ids[#ids + 1] = id end
    end
    table.sort(ids)
    local out = mote.json.array()
    for _, id in ipairs(ids) do out[#out + 1] = descriptor(load(id)) end
    return out
end
local function create_session(id, directory)
    local handle = mote.store.io.create_exclusive(fname(id))
    local header = mote.json.encode({ mote_header = 1, id = id, directory = directory }) .. "\n"
    if mote.store.io.append(handle, 0, header) ~= #header then error("short header write") end
    current = { id = id, handle = handle, directory = directory, confirmed = 0, file_len = #header, records = {}, raw = {} }
    return descriptor(current)
end
local function open_session(id)
    current = load(id)
    return { descriptor = descriptor(current) }
end
local function read_range(id, first, last)
    local sess = load(id)
    local out = mote.json.array()
    for _, rec in ipairs(sess.records) do
        if rec.pos >= first and rec.pos <= last then out[#out + 1] = rec end
    end
    local nxt = nil
    if last < sess.confirmed then nxt = last + 1 end
    return { records = out, next = nxt }
end
local function append_record(record)
    local sess = current
    if sess == nil then error("append with no open session") end
    local pos = record.pos
    if pos == FAIL_POS then
        -- A failing save takes a while, so whatever does not wait for it
        -- gets to happen first.
        for _ = 1, 500 do mote.store.io.list("") end
        error("simulated save failure at pos " .. tostring(pos))
    end
    if pos == HOLD_POS then
        while true do
            local files = mote.store.io.list("")
            local found = false
            for i = 1, #files do
                if files[i].name == "release-hold" then found = true break end
            end
            if found then break end
        end
    end
    if pos ~= sess.confirmed + 1 then error("append gap at " .. tostring(pos)) end
    normalize(record)
    local line = mote.json.encode(record) .. "\n"
    local next_len = sess.file_len + #line
    if mote.store.io.append(sess.handle, sess.file_len, line) ~= next_len then error("short write") end
    sess.file_len = next_len
    sess.confirmed = pos
    return pos
end
local function fork_session(req)
    local parent = load(req.parent)
    local through = req.through
    local pending = {}
    local complete = false
    for i = 1, through do
        local rec = parent.records[i]
        if rec == nil or rec.pos ~= i then error("fork missing record " .. i) end
        local e = rec.entry
        if e.kind == "user" then
            complete = false
        elseif e.kind == "assistant" then
            local calls = (e.reply and e.reply.calls) or {}
            if #calls == 0 then
                complete = true
            else
                complete = false
                for _, c in ipairs(calls) do pending[c.id] = true end
            end
        elseif e.kind == "tool" then
            local oid = e.outcome and e.outcome.id
            if oid ~= nil then pending[oid] = nil end
            if next(pending) == nil then complete = true end
        end
    end
    if next(pending) ~= nil or not complete then error("fork through splits a call group") end
    local files = mote.store.io.list("")
    local taken = {}
    for i = 1, #files do
        local id = string.match(files[i].name, "^c%-(.+)%.dat$")
        if id ~= nil then taken[id] = true end
    end
    local base = req.parent .. "-f" .. through
    local child_id = req.id or base
    local n = 2
    while req.id == nil and taken[child_id] do child_id = base .. "-" .. n n = n + 1 end
    local directory = req.directory_override or parent.directory
    local handle = mote.store.io.create_exclusive(fname(child_id))
    local body = mote.json.encode({ mote_header = 1, id = child_id, directory = directory, parent = req.parent, forked_through = through }) .. "\n"
    for i = 1, through do body = body .. parent.raw[i] .. "\n" end
    if mote.store.io.append(handle, 0, body) ~= #body then error("short fork write") end
    return { id = child_id, directory = directory, lineage = { parent = req.parent, forked_through = through }, confirmed = through }
end
return { setup = function(_opts)
    mote.store.register({
        list = list_sessions, create = create_session, open = open_session,
        read = read_range, fork = fork_session, append = append_record,
    })
end }
"#
    .replace("__HOLD__", &hold)
    .replace("__FAIL__", &fail)
}

fn custom_store_init(fx: &Fixture, hold: Option<u64>, fail: Option<u64>) -> PathBuf {
    fx.write("plugins/store.lua", &custom_store_source(hold, fail));
    fx.write("plugins/init.lua", r#"return { "./store.lua" }"#)
}

#[tokio::test]
async fn custom_store_swap_via_real_init() {
    let fx = Fixture::new();
    fx.write("work/README.md", TYPO_README);
    // Decoy files from another backend layout sharing the store
    // root: the selected store must list/open only its own files.
    let decoy_jsonl = "{\"mote_header\":1,\"id\":\"decoy\",\"directory\":\"/nowhere\"}\n{\"pos\":1,\"entry\":{\"kind\":\"user\",\"user\":\"poison-decoy\"}}\n";
    let decoy_same_stem = "{\"mote_header\":1,\"id\":\"s1\",\"directory\":\"/nowhere\"}\n{\"pos\":1,\"entry\":{\"kind\":\"user\",\"user\":\"poison-same-stem\"}}\n";
    fx.write("store/decoy.jsonl", decoy_jsonl);
    fx.write("store/s1.jsonl", decoy_same_stem);
    let init = custom_store_init(&fx, None, None);

    let model = QueueModel::new();

    let (hl, _r) = fx.headless(model.clone(), Some(init), big_limits(), events_log());
    within(hl.create("s1")).await.unwrap();
    assert!(
        fx.store_root.join("c-s1.dat").exists(),
        "custom store file layout"
    );
    // List isolation: only the selected store's own session appears,
    // with its own directory (not the decoys').
    let listed = within(hl.list()).await.unwrap();
    assert_eq!(
        listed.len(),
        1,
        "only custom-store sessions listed: {listed:?}"
    );
    assert_eq!(listed[0].id, "s1");
    assert_eq!(listed[0].directory, fx.work);
    readme_typo_turn(&hl, &model).await;
    let through = hl.confirmed_through();
    assert_eq!(through, 6);
    let records = session_records(&fx.store_root, "c-s1.dat");
    assert_readme_typo_records(&records, &fx);
    let child = within(hl.fork(through, None)).await.unwrap();
    model.reply("after-fork", vec![]);
    turn_ok(&hl, "in child").await;
    within(hl.resume("s1")).await.unwrap();
    model.reply("after-resume", vec![]);
    turn_ok(&hl, "back in parent").await;

    let records = session_records(&fx.store_root, "c-s1.dat");
    assert_eq!(outcomes_named(&records, "c1").len(), 1);
    assert!(fx.store_root.join(format!("c-{}.dat", child.id)).exists());
    // Open isolation: the decoy backend files were never read as this
    // session (no poison content) and were left byte-identical.
    let parent_text = std::fs::read_to_string(fx.store_root.join("c-s1.dat")).unwrap();
    assert!(
        !parent_text.contains("poison"),
        "decoy content leaked: {parent_text}"
    );
    assert_eq!(
        std::fs::read_to_string(fx.store_root.join("decoy.jsonl")).unwrap(),
        decoy_jsonl
    );
    assert_eq!(
        std::fs::read_to_string(fx.store_root.join("s1.jsonl")).unwrap(),
        decoy_same_stem
    );
    let listed = within(hl.list()).await.unwrap();
    assert_eq!(listed.len(), 2, "parent + forked child only: {listed:?}");
    model.check_exhausted();
    within(hl.shutdown()).await;
}

/// A store that keeps one session in memory. `ready` and `list` are Lua
/// statements; without `ready` it has no such callback.
fn launch_store_init(fx: &Fixture, ready: Option<&str>, list: &str) -> PathBuf {
    let ready = ready.map_or(String::new(), |body| {
        format!("ready = function() {body} end,")
    });
    let source = r#"local records, current = {}, nil
return { setup = function()
    mote.store.register({
        __READY__
        list = function() __LIST__ end,
        create = function(id, directory)
            current = { id = id, directory = directory, lineage = {}, confirmed = 0 }
            return current
        end,
        open = function() return { descriptor = current } end,
        read = function(id, first, last)
            local out = mote.json.array()
            for pos = first, math.min(last, #records) do out[#out + 1] = records[pos] end
            return { records = out }
        end,
        append = function(record)
            records[#records + 1] = record
            return record.pos
        end,
    })
end }
"#
    .replace("__READY__", &ready)
    .replace("__LIST__", list);
    fx.write("plugins/store.lua", &source);
    fx.write("plugins/init.lua", r#"return { "./store.lua" }"#)
}

#[tokio::test]
async fn a_store_with_ready_opens_a_new_session_without_listing() {
    let fx = Fixture::new();
    let init = launch_store_init(&fx, Some(""), "error('the sessions were listed')");
    let model = QueueModel::new();
    let (hl, _r) = fx.headless(model.clone(), Some(init), big_limits(), events_log());
    within(hl.start()).await.unwrap();
    // The first record creates the session, and listing still fails.
    within(hl.rename_session("kept")).await.unwrap();
    assert_eq!(hl.confirmed_through(), 1);
    let listed = format!("{:?}", within(hl.list()).await.unwrap_err());
    assert!(listed.contains("the sessions were listed"), "{listed}");
    model.check_exhausted();
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn a_store_that_is_not_ready_fails_at_launch() {
    let fx = Fixture::new();
    let init = launch_store_init(
        &fx,
        Some("error('the store is offline')"),
        "return mote.json.array()",
    );
    let model = QueueModel::new();
    let (hl, _r) = fx.headless(model.clone(), Some(init), big_limits(), events_log());
    let fault = format!("{:?}", within(hl.start()).await.unwrap_err());
    assert!(fault.contains("the store is offline"), "{fault}");
    model.check_exhausted();
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn a_store_without_ready_is_listed_at_launch() {
    let fx = Fixture::new();
    let init = launch_store_init(&fx, None, "error('the store is offline')");
    let model = QueueModel::new();
    let (hl, _r) = fx.headless(model.clone(), Some(init), big_limits(), events_log());
    let fault = format!("{:?}", within(hl.start()).await.unwrap_err());
    assert!(fault.contains("the store is offline"), "{fault}");
    model.check_exhausted();
    within(hl.shutdown()).await;
}

// ---------------------------------------------------------------------------
// 3. Manual + automatic compaction through the injected direct model.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn manual_compact_appends_summary_and_adopts_warm() {
    let fx = Fixture::new();
    let model = QueueModel::new();
    model.reply("noted-alpha", vec![]);
    model.attempt_with(
        Attempt::reply(reply("SUMMARY-TEXT-42", vec![]))
            .previews([Preview::Text("direct-secret-preview".to_string())]),
    );
    model.reply("after-compact", vec![]);

    let events = events_log();
    let (hl, resolver) = fx.headless(model.clone(), None, big_limits(), events.clone());
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, "compact-me-please remember the alpha token").await;

    let pos = within(hl.compact()).await.unwrap();
    assert_eq!(pos, Some(3));
    assert_eq!(hl.confirmed_through(), 3);

    let records = session_records(&fx.store_root, "s1.jsonl");
    assert_eq!(records.len(), 3);
    let summary = &records[2];
    assert_eq!(summary["entry"]["kind"], json!("extension"));
    assert_eq!(summary["entry"]["entry_kind"], json!("summary"));
    assert_eq!(summary["entry"]["owner"], json!("bundled.context"));
    assert_eq!(summary["entry"]["payload"]["covered_through"], json!(1));
    assert_eq!(
        summary["entry"]["payload"]["summary"],
        json!("SUMMARY-TEXT-42")
    );

    // With no configured alias, a direct request keeps model None
    // and the resolver's default resolves it ("scripted" above);
    // direct previews never reach the conversation observer.
    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    let direct = &requests[1];
    assert_eq!(direct.model, "scripted");
    assert_eq!(direct.input.len(), 2);
    assert!(request_texts(direct)[0].contains("Summarize the earlier conversation"));
    assert!(
        resolver.aliases().contains(&None),
        "direct request kept model None for the resolver default: {:?}",
        resolver.aliases()
    );
    assert!(
        !resolver
            .aliases()
            .contains(&Some("conversation".to_string())),
        "no alias configured, so none may be injected: {:?}",
        resolver.aliases()
    );
    let leaked = events
        .lock()
        .unwrap()
        .iter()
        .any(|(_, event)| format!("{event:?}").contains("direct-secret-preview"));
    assert!(
        !leaked,
        "direct preview must not stream to the conversation"
    );

    turn_ok(&hl, "next question").await;
    let requests = model.requests();
    let joined = request_joined(&requests[2]);
    assert!(
        joined.contains("Summary of earlier conversation (through 1):\nSUMMARY-TEXT-42"),
        "warm adoption of appended summary: {joined}"
    );
    assert!(
        !joined.contains("compact-me-please"),
        "covered record pruned: {joined}"
    );
    model.check_exhausted();
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn automatic_compaction_summarizes_older_history() {
    let fx = Fixture::new();
    let user1 = format!("U1TOKEN{}", "x".repeat(4000));
    let user2 = format!("U2TOKEN{}", "y".repeat(4000));
    let model = QueueModel::new();
    model.reply("one", vec![]);
    model.reply("AUTO-SUMMARY-7", vec![]);
    model.reply("two", vec![]);

    // Leave room for bundled guidance, five tool schemas and one
    // large turn; the second turn should trigger compaction.
    let limits = Limits {
        window: 2400,
        reserve: 100,
        framing: 10,
    };
    let (hl, _r) = fx.headless(model.clone(), None, limits, events_log());
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, &user1).await;
    turn_ok(&hl, &user2).await;

    let requests = model.requests();
    assert_eq!(requests.len(), 3, "main, direct-summary, main");
    assert_eq!(requests[1].model, "scripted");
    assert!(request_texts(&requests[1])[0].contains("Summarize the earlier conversation"));
    let joined = request_joined(&requests[2]);
    assert!(
        joined.contains("Summary of earlier conversation (through 2):\nAUTO-SUMMARY-7"),
        "compacted request: {joined:.200}"
    );
    assert!(!joined.contains("U1TOKEN"), "older history summarized away");
    assert!(joined.contains("U2TOKEN"), "recent history verbatim");

    let records = session_records(&fx.store_root, "s1.jsonl");
    let summaries: Vec<&Value> = records
        .iter()
        .filter(|r| r["entry"]["entry_kind"] == "summary")
        .collect();
    assert_eq!(summaries.len(), 1);
    assert_eq!(
        summaries[0]["entry"]["payload"]["summary"],
        json!("AUTO-SUMMARY-7")
    );
    model.check_exhausted();
    within(hl.shutdown()).await;
}

// ---------------------------------------------------------------------------
// 4. Tail recovery: unmatched saved calls resolved exactly once.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn unmatched_tail_recovered_exactly_once_without_replay() {
    let fx = Fixture::new();
    fx.write("work/README.md", ALPHA);
    let model = QueueModel::new();
    model.reply("settled", vec![]);
    model.reply("still-alive", vec![]);

    let (hl, _r) = fx.headless(model.clone(), None, big_limits(), events_log());
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, "first").await;
    within(hl.shutdown()).await;

    // Simulate a crash after an assistant call-group was saved but
    // before any outcome: append two records by hand (pos 3 and 4 —
    // wait, turn used pos 1=user, 2=assistant; ghost group is 3).
    let ghost = json!({
        "pos": 3,
        "entry": { "kind": "assistant", "reply": { "text": "", "calls": [
            { "id": "ghost-1", "name": "read", "args": "{\"path\":\"README.md\"}" },
            { "id": "ghost-2", "name": "edit", "args": "{\"path\":\"README.md\",\"old\":\"a\",\"new\":\"b\"}" }
        ] } }
    });
    {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(fx.store_root.join("s1.jsonl"))
            .unwrap();
        writeln!(file, "{ghost}").unwrap();
    }

    let before = model.requests().len();
    within(hl.resume("s1")).await.unwrap();
    assert_eq!(hl.last_recovery(), vec![4, 5]);
    assert_eq!(
        model.requests().len(),
        before,
        "recovery must not replay calls"
    );

    let records = session_records(&fx.store_root, "s1.jsonl");
    for id in ["ghost-1", "ghost-2"] {
        let found = outcomes_named(&records, id);
        assert_eq!(found.len(), 1, "{id} resolved exactly once");
        assert_eq!(found[0]["entry"]["outcome"]["status"], json!("unresolved"));
    }

    // Second open: outcomes already recorded, nothing appended again.
    within(hl.reload()).await.unwrap();
    assert!(hl.last_recovery().is_empty());
    let records = session_records(&fx.store_root, "s1.jsonl");
    assert_eq!(outcomes_named(&records, "ghost-1").len(), 1);

    turn_ok(&hl, "after recovery").await;
    model.check_exhausted();
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn failing_recovery_save_wakes_with_save_fault() {
    let fx = Fixture::new();
    fx.write("work/README.md", ALPHA);
    let model = QueueModel::new();
    model.reply("settled", vec![]);
    model.reply("still-alive", vec![]);

    let init_ok = custom_store_init(&fx, None, None);
    let (hl, _r) = fx.headless(model.clone(), Some(init_ok), big_limits(), events_log());
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, "first").await;
    within(hl.shutdown()).await;

    // Hand-append an unmatched assistant call-group as pos 3 with no
    // recorded outcomes (a crash after the group was saved).
    let ghost = json!({
        "pos": 3,
        "entry": { "kind": "assistant", "reply": { "text": "", "calls": [
            { "id": "ghost-1", "name": "read", "args": "{\"path\":\"README.md\"}" },
            { "id": "ghost-2", "name": "edit", "args": "{\"path\":\"README.md\",\"old\":\"a\",\"new\":\"b\"}" }
        ] } }
    });
    {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(fx.store_root.join("c-s1.dat"))
            .unwrap();
        writeln!(file, "{ghost}").unwrap();
    }

    // Reopen with a store that fails the append of pos 4 — the first
    // recovery outcome. Opening must wake with the save fault, not
    // hang waiting for a confirmation that will never arrive.
    let init_fail = custom_store_init(&fx, None, Some(4));
    let (hl_fail, _r) = fx.headless(model.clone(), Some(init_fail), big_limits(), events_log());
    let fault = within(hl_fail.resume("s1")).await.unwrap_err();
    assert!(
        matches!(fault, Fault::Save(_)),
        "failing recovery save surfaces as a save fault, got {fault:?}"
    );
    let records = session_records(&fx.store_root, "c-s1.dat");
    assert_eq!(records.len(), 3, "no partial recovery landed: {records:?}");

    // Reopen healthy: recovery completes exactly once.
    let init_ok = custom_store_init(&fx, None, None);
    let (hl2, _r) = fx.headless(model.clone(), Some(init_ok), big_limits(), events_log());
    within(hl2.resume("s1")).await.unwrap();
    assert_eq!(hl2.last_recovery(), vec![4, 5]);
    let records = session_records(&fx.store_root, "c-s1.dat");
    for id in ["ghost-1", "ghost-2"] {
        let found = outcomes_named(&records, id);
        assert_eq!(found.len(), 1, "{id} resolved exactly once");
        assert_eq!(found[0]["entry"]["outcome"]["status"], json!("unresolved"));
    }
    turn_ok(&hl2, "after recovery").await;
    model.check_exhausted();
    within(hl2.shutdown()).await;
}

// ---------------------------------------------------------------------------
// 5. Held and failed saves through the real store plugin.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn held_save_blocks_confirmation_and_rejects_lifecycle() {
    let fx = Fixture::new();
    fx.write("work/README.md", ALPHA);
    // Hold the append of pos 2 (the assistant reply record) until the
    // test writes the release marker into the store root.
    let init = custom_store_init(&fx, Some(2), None);

    let model = QueueModel::new();
    model.reply("", vec![call("c1", "read", json!({ "path": "README.md" }))]);
    model.reply("held-then-done", vec![]);
    model.reply("afterwards", vec![]);

    let (hl, _r) = fx.headless(model.clone(), Some(init), big_limits(), events_log());
    within(hl.create("s1")).await.unwrap();

    let running = Arc::clone(&hl);
    let task = tokio::spawn(async move { running.turn("hold me".to_string()).await });
    // Barrier: wait until the assistant record (pos 2) is the one
    // being held — confirmed stays at the user record (pos 1).
    within(async {
        loop {
            if hl.confirmed_through() >= 1 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert_eq!(hl.confirmed_through(), 1, "save of pos 2 is held");

    for busy in [
        within(hl.reload()).await,
        within(hl.compact()).await.map(|_| ()),
        within(hl.resume("s1")).await.map(|_| ()),
    ] {
        assert!(
            matches!(busy, Err(Fault::Busy)),
            "expected Busy, got {busy:?}"
        );
    }

    std::fs::write(fx.store_root.join("release-hold"), "").unwrap();
    let result = within(task).await.expect("turn task panicked");
    result.unwrap();
    assert_eq!(hl.confirmed_through(), 4);

    turn_ok(&hl, "after release").await;
    model.check_exhausted();
    within(hl.shutdown()).await;
}

/// The store is Lua in the same VM as everything else. A turn that waits for it
/// does not keep Mote from closing.
#[tokio::test]
async fn closing_while_a_reply_is_being_saved_runs_no_call() {
    let fx = Fixture::new();
    fx.write("work/README.md", ALPHA);
    let init = custom_store_init(&fx, Some(2), None);
    let model = QueueModel::new();
    let edit = json!({ "path": "README.md", "old": "alpha", "new": "omega" });
    model.reply("", vec![call("c1", "edit", edit)]);

    let events = events_log();
    let (hl, _r) = fx.headless(model.clone(), Some(init), big_limits(), events.clone());
    within(hl.create("s1")).await.unwrap();
    let running = Arc::clone(&hl);
    let turn = tokio::spawn(async move { running.turn("edit it".to_string()).await });
    let accepted = |pos: Pos| {
        let events = events.clone();
        within(async move {
            let wanted = Event::Accepted(pos);
            while !events.lock().unwrap().iter().any(|(_, e)| *e == wanted) {
                tokio::task::yield_now().await;
            }
        })
    };
    accepted(2).await;
    let closing = Arc::clone(&hl);
    let closing = tokio::spawn(async move { closing.shutdown().await });
    // The call is given up while its request is still being saved.
    accepted(3).await;
    assert!(hl.confirmed_through() < 2, "the reply is not saved yet");

    std::fs::write(fx.store_root.join("release-hold"), "").unwrap();
    within(closing).await.expect("shutdown panicked");
    let fault = within(turn).await.expect("turn task panicked").unwrap_err();
    assert_eq!(fault, Fault::Cancelled);
    assert_eq!(
        std::fs::read_to_string(fx.work.join("README.md")).unwrap(),
        ALPHA
    );
    let records = session_records(&fx.store_root, "c-s1.dat");
    let c1 = outcomes_named(&records, "c1");
    assert_eq!(c1[0]["entry"]["outcome"]["status"], json!("cancelled"));
    model.check_exhausted();
}

#[tokio::test]
async fn failed_save_stops_dispatch_and_shuts_down_cleanly() {
    let fx = Fixture::new();
    fx.write("work/README.md", ALPHA);
    // Fail the append of pos 2 (the assistant reply record). No call runs
    // before the reply that asked for it is saved, so neither edit does.
    let init = custom_store_init(&fx, None, Some(2));

    let model = QueueModel::new();
    model.reply(
        "",
        vec![
            call(
                "c1",
                "edit",
                json!({ "path": "README.md", "old": "alpha", "new": "omega" }),
            ),
            call(
                "c2",
                "edit",
                json!({ "path": "README.md", "old": "readme", "new": "changed" }),
            ),
        ],
    );

    let (hl, _r) = fx.headless(model.clone(), Some(init), big_limits(), events_log());
    within(hl.create("s1")).await.unwrap();
    let running = Arc::clone(&hl);
    let task = tokio::spawn(async move { running.turn("do both".to_string()).await });
    let fault = within(task).await.expect("turn task panicked").unwrap_err();
    assert!(
        matches!(fault, Fault::Save(_)),
        "expected a save fault, got {fault:?}"
    );
    assert_eq!(hl.confirmed_through(), 1);
    assert_eq!(model.requests().len(), 1, "no second step was prepared");

    // Neither edit ran and no outcome for either call was recorded.
    assert_eq!(
        std::fs::read_to_string(fx.work.join("README.md")).unwrap(),
        ALPHA
    );
    let records = session_records(&fx.store_root, "c-s1.dat");
    assert_eq!(
        records.len(),
        1,
        "only the user record persisted: {records:?}"
    );
    // Clean shutdown still completes after the failure.
    within(async { hl.shutdown().await }).await;

    // Reopen (fresh headless, same dirs, healthy store): the tail is
    // just the user record, so recovery appends nothing and the
    // session continues normally. The failed call-group was never
    // saved, so there is nothing to replay.
    model.reply("recovered", vec![]);
    let init_ok = custom_store_init(&fx, None, None);
    let (hl2, _r2) = fx.headless(model.clone(), Some(init_ok), big_limits(), events_log());
    within(hl2.resume("s1")).await.unwrap();
    assert!(hl2.last_recovery().is_empty());
    let records = session_records(&fx.store_root, "c-s1.dat");
    assert_eq!(records.len(), 1, "recovery appended nothing: {records:?}");
    turn_ok(&hl2, "and continue").await;
    model.check_exhausted();
    within(hl2.shutdown()).await;
}

#[tokio::test]
async fn failed_manual_compact_save_retires_work_and_refuses_stale_edit() {
    let fx = Fixture::new();
    fx.write("work/README.md", ALPHA);
    // Fail the append of pos 3: the summary record manual
    // compaction appends after the first turn (user = 1,
    // assistant = 2).
    let init = custom_store_init(&fx, None, Some(3));
    let model = QueueModel::new();
    model.reply("noted-alpha", vec![]);
    model.reply("SUMMARY-NEVER-SAVED", vec![]);

    let (hl, _r) = fx.headless(model.clone(), Some(init), big_limits(), events_log());
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, "remember the alpha token").await;
    assert_eq!(hl.confirmed_through(), 2);

    // The summary append faults: compact surfaces the save fault
    // and retires the session/VM exactly like a failed turn.
    let fault = within(hl.compact()).await.unwrap_err();
    assert!(
        matches!(fault, Fault::Save(_)),
        "expected a save fault, got {fault:?}"
    );
    assert_eq!(
        hl.confirmed_through(),
        2,
        "last confirmed position retained"
    );
    assert_eq!(model.requests().len(), 2, "turn + direct summary only");
    let records = session_records(&fx.store_root, "c-s1.dat");
    assert_eq!(records.len(), 2, "summary never persisted: {records:?}");

    // No stale dispatch: a further turn is refused before any model
    // attempt, which would be an unexpected one, and the file is untouched.
    let fault = within(hl.turn("edit it".to_string())).await.unwrap_err();
    assert!(
        matches!(fault, Fault::Invalid(_)),
        "expected no-VM refusal, got {fault:?}"
    );
    assert_eq!(model.requests().len(), 2, "stale edit never prepared");
    assert_eq!(
        std::fs::read_to_string(fx.work.join("README.md")).unwrap(),
        ALPHA
    );

    // Clean teardown + healthy reopen: recovery appends nothing
    // (the tail is the settled assistant answer) and turns work.
    within(async { hl.shutdown().await }).await;
    let model2 = QueueModel::new();
    model2.reply("recovered", vec![]);
    let init_ok = custom_store_init(&fx, None, None);
    let (hl2, _r2) = fx.headless(model2.clone(), Some(init_ok), big_limits(), events_log());
    within(hl2.resume("s1")).await.unwrap();
    assert!(hl2.last_recovery().is_empty());
    let records = session_records(&fx.store_root, "c-s1.dat");
    assert_eq!(records.len(), 2, "recovery appended nothing: {records:?}");
    turn_ok(&hl2, "and continue").await;
    model2.check_exhausted();
    within(hl2.shutdown()).await;
}

// ---------------------------------------------------------------------------
// 6. Checks, listeners, nested tools, completion feedback (real loop).
// ---------------------------------------------------------------------------

/// A field that does not exist may have been meant to refuse, so the call does
/// not run, whatever the rest of the verdict says.
#[tokio::test]
async fn a_check_that_answers_with_an_unknown_field_blocks_the_call() {
    let fx = Fixture::new();
    fx.write("work/README.md", ALPHA);
    fx.write(
        "plugins/guard.lua",
        r#"return { setup = function()
    local verdicts = {
        { rejected = true, content = "not now" },
        { ok = false },
        { ok = true },
        { allowed = true, reason = "why not" },
        { allowed = true },
    }
    mote.tools.register_check("read", function(ctx) return verdicts[tonumber(ctx.tool.id:sub(2))] end)
end }"#,
    );
    let init = fx.write("plugins/init.lua", r#"return { "./guard.lua" }"#);
    let model = QueueModel::new();
    let read = |id: usize| call(&format!("c{id}"), "read", json!({ "path": "README.md" }));
    model.reply("", (1..=5).map(read).collect());
    model.reply("done", vec![]);
    let (hl, _r) = fx.headless(model.clone(), Some(init), big_limits(), events_log());
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, "read it").await;

    let records = session_records(&fx.store_root, "s1.jsonl");
    let ended = |id: &str| {
        let outcome = outcomes_named(&records, id)[0]["entry"]["outcome"].clone();
        let text = |field: &str| outcome[field].as_str().unwrap().to_string();
        (text("status"), text("content"))
    };
    assert_eq!(ended("c1"), ("rejected".into(), "not now".into()));
    for (id, field) in [("c2", "ok"), ("c3", "ok"), ("c4", "reason")] {
        let (status, content) = ended(id);
        assert_eq!(status, "failed", "{id}: {content}");
        assert!(
            content.contains(&format!("the verdict has an unknown field \"{field}\"")),
            "{id}: {content}"
        );
    }
    assert_eq!(ended("c5").0, "succeeded");
    model.check_exhausted();
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn checks_listeners_nested_tools_and_completion_feedback() {
    let fx = Fixture::new();
    fx.write("work/README.md", ALPHA);
    fx.write("work/notes.txt", "a\n");
    fx.write("work/secret.txt", "shh\n");
    fx.write(
        "plugins/guard.lua",
        r#"local review_done = false
local edited = false
return { setup = function()
    mote.tools.register_check("read", function(call)
        local args = (call.tool and call.tool.args) or {}
        if args.path == "secret.txt" then return "blocked: secret.txt" end
        return nil
    end)
    mote.agent.register_check("review", function(_proposal)
        if review_done then return nil end
        review_done = true
        local out = mote.tools.call("read", { path = "README.md" })
        if out.content == nil or string.find(out.content, "alpha-readme", 1, true) == nil then
            return "review-saw-wrong-content"
        end
        return "needs-more-work"
    end)
    mote.agent.register_check("lint", function() error("linter down") end)
    mote.on("tool_result_accepted", function(payload)
        if edited then return nil end
        local outcome = payload.outcome or {}
        if outcome.status == "succeeded" then
            edited = true
            local out = mote.tools.call("edit", { path = "notes.txt", old = "a", new = "b" })
            return out.status
        end
        return nil
    end)
    mote.tools.register("wrap", function(call)
        local out = mote.tools.call("read", { path = call.args.path })
        return "wrapped:" .. (out.content or "")
    end, { type = "object", title = "WrapTool" })
end }"#,
    );
    let init = fx.write("plugins/init.lua", r#"return { "./guard.lua" }"#);

    let model = QueueModel::new();
    model.reply(
        "",
        vec![
            call("c1", "read", json!({ "path": "README.md" })),
            call("c2", "wrap", json!({ "path": "README.md" })),
            call("c3", "read", json!({ "path": "secret.txt" })),
        ],
    );
    model.reply("answer-v1", vec![]);
    model.reply("answer-v2", vec![]);

    let (hl, _r) = fx.headless(model.clone(), Some(init), big_limits(), events_log());
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, "do the work").await;

    let records = session_records(&fx.store_root, "s1.jsonl");
    let c1 = outcomes_named(&records, "c1");
    assert_eq!(c1[0]["entry"]["outcome"]["content"], json!(ALPHA));
    let c2 = outcomes_named(&records, "c2");
    assert_eq!(
        c2[0]["entry"]["outcome"]["content"],
        json!(format!("wrapped:{ALPHA}"))
    );
    let c3 = outcomes_named(&records, "c3");
    assert_eq!(c3[0]["entry"]["outcome"]["status"], json!("rejected"));
    assert_eq!(
        c3[0]["entry"]["outcome"]["content"],
        json!("blocked: secret.txt")
    );

    // The accepted-outcome listener ran a nested native edit.
    assert_eq!(
        std::fs::read_to_string(fx.work.join("notes.txt")).unwrap(),
        "b\n"
    );

    // Review feedback was recorded as a workflow entry and rendered
    // into the next request; the thrown lint check never becomes
    // feedback (diagnostics only, attributed to its owner).
    let feedback: Vec<&Value> = records
        .iter()
        .filter(|r| r["entry"]["entry_kind"] == "workflow.feedback")
        .collect();
    assert_eq!(feedback.len(), 1);
    assert!(
        feedback[0]["entry"]["payload"]["text"]
            .as_str()
            .unwrap()
            .contains("needs-more-work")
    );

    let requests = model.requests();
    assert_eq!(requests.len(), 3);
    let third = request_joined(&requests[2]);
    assert!(
        third.contains("Workflow feedback: needs-more-work"),
        "feedback rendered: {third:.300}"
    );
    assert!(
        !third.contains("linter down"),
        "thrown check is not feedback"
    );

    let diagnostics = hl.diagnostics();
    let lint_failures: Vec<&mote::extensions::host::Diagnostic> = diagnostics
        .iter()
        .filter(|d| d.message.contains("linter down"))
        .collect();
    assert_eq!(
        lint_failures.len(),
        1,
        "told once, though it failed at both attempts: {diagnostics:?}"
    );
    assert!(
        lint_failures
            .iter()
            .all(|d| d.owner.as_deref() == Some("./guard.lua"))
    );
    assert_eq!(hl.last_preparations(), 3);
    model.check_exhausted();
    within(hl.shutdown()).await;
}

// ---------------------------------------------------------------------------
// 7. Retry reuse, guidance refresh, reload cancellation, required
//    services, warm/cold read counts.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn transient_retry_reuses_prepared_request() {
    let fx = Fixture::new();
    fx.write("work/README.md", ALPHA);
    fx.write("work/guidance.txt", "guidance-v1-token\n");
    // Uncached contributor: encodes its invocation count in the
    // contributed text, so each request shows exactly how many
    // times contribution ran for its step. The listener rewrites
    // the guidance file after the first tool result is accepted,
    // so step 2 must see v2 — and its retry must reuse that exact
    // prepared request (no third contribution, no re-preparation).
    fx.write(
        "plugins/guidance.lua",
        r#"local calls = 0
local edited = false
return { setup = function()
    mote.prompt.register_contributor(function(ctx)
        calls = calls + 1
        local text = mote.fs.read_text((ctx.directory or "") .. "/guidance.txt")
        return (text or "guidance-missing") .. "contrib-call-" .. calls
    end)
    mote.on("tool_result_accepted", function(_payload)
        if edited then return nil end
        edited = true
        return mote.tools.call("edit", { path = "guidance.txt", old = "guidance-v1-token", new = "guidance-v2-token" }).status
    end)
end }"#,
    );
    let init = fx.write("plugins/init.lua", r#"return { "./guidance.lua" }"#);

    let model = QueueModel::new();
    model.reply("", vec![call("c1", "read", json!({ "path": "README.md" }))]);
    // Step 2's first attempt is dropped (transient stop) after the
    // tool result was accepted; the retry reuses the prepared
    // step-2 request verbatim.
    model.fail(Stop::Transient);
    model.reply("recovered-answer", vec![]);

    let events = events_log();
    let (hl, _r) = fx.headless(model.clone(), Some(init), big_limits(), events.clone());
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, "try try").await;

    let requests = model.requests();
    assert_eq!(requests.len(), 3);
    let first = request_joined(&requests[0]);
    assert!(
        first.contains("guidance-v1-token"),
        "step 1 guidance: {first:.300}"
    );
    assert!(
        first.contains("contrib-call-1"),
        "step 1 contributed exactly once: {first:.300}"
    );
    assert!(!first.contains("contrib-call-2"));
    let second = request_joined(&requests[1]);
    assert!(
        second.contains("guidance-v2-token"),
        "changed guidance reaches step 2: {second:.300}"
    );
    assert!(!second.contains("guidance-v1-token"));
    assert!(
        second.contains("contrib-call-2"),
        "step 2 contributed exactly once: {second:.300}"
    );
    assert_eq!(
        second.matches("guidance-v2-token").count(),
        1,
        "guidance appears exactly once per step request"
    );
    assert_eq!(
        requests[1], requests[2],
        "retry reuses the prepared request exactly (input, tools, model)"
    );
    assert_eq!(
        hl.last_preparations(),
        2,
        "one preparation per step, none for the retry"
    );
    assert!(
        events
            .lock()
            .unwrap()
            .iter()
            .any(|(_, event)| matches!(event, Event::Retrying(_)))
    );
    model.check_exhausted();
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn guidance_refreshes_after_reload() {
    let fx = Fixture::new();
    fx.write("work/AGENTS.md", "guides-v1-token\n");
    fx.write(
        "work/.agents/skills/typo-fix/SKILL.md",
        "---\nname: typo-fix\ndescription: skills-v1-token\n---\nSECRET-SKILL-BODY\n",
    );
    let model = QueueModel::new();
    model.reply("one", vec![]);
    model.reply("two", vec![]);
    model.reply("three", vec![]);

    let (hl, _r) = fx.headless(model.clone(), None, big_limits(), events_log());
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, "first").await;
    fx.write("work/AGENTS.md", "guides-v2-token\n");
    fx.write(
        "work/.agents/skills/typo-fix/SKILL.md",
        "---\nname: typo-fix\ndescription: skills-v2-token\n---\nSECRET-SKILL-BODY\n",
    );
    turn_ok(&hl, "second").await;
    within(hl.reload()).await.unwrap();
    turn_ok(&hl, "third").await;

    let requests = model.requests();
    assert_eq!(requests.len(), 3);
    let first = request_joined(&requests[0]);
    assert!(
        first.contains("guides-v1-token"),
        "project guidance v1: {first:.300}"
    );
    assert!(
        first.contains("skills-v1-token"),
        "skill catalog v1: {first:.300}"
    );
    // Both contributors cache per VM: the same VM still sees v1 for
    // project guidance and for the skill catalog alike.
    let second = request_joined(&requests[1]);
    assert!(
        second.contains("guides-v1-token"),
        "cached guidance: {second:.300}"
    );
    assert!(
        second.contains("skills-v1-token"),
        "cached skills: {second:.300}"
    );
    assert!(!second.contains("guides-v2-token"));
    assert!(!second.contains("skills-v2-token"));
    // A fresh VM (reload) rebuilds guidance and skills from disk.
    let third = request_joined(&requests[2]);
    assert!(
        third.contains("guides-v2-token"),
        "reloaded guidance: {third:.300}"
    );
    assert!(
        third.contains("skills-v2-token"),
        "reloaded skills: {third:.300}"
    );
    assert!(!third.contains("guides-v1-token"));
    assert!(!third.contains("skills-v1-token"));
    // Skill bodies are never contributed — only name/description/path.
    for request in &requests {
        assert!(
            !request_joined(request).contains("SECRET-SKILL-BODY"),
            "skill body must never appear in a request"
        );
    }
    model.check_exhausted();
    within(hl.shutdown()).await;
}

/// Appender that only records extension-entry kinds: lets the
/// idle-reload test observe exactly which appends a callback
/// attempted before and after cancellation.
struct RecordingAppender {
    kinds: Arc<Mutex<Vec<String>>>,
}

impl Appender for RecordingAppender {
    fn append(&self, entry: Entry) -> Pending<'_, ResultOf<Pos>> {
        if let Entry::Extension(extension) = entry {
            self.kinds.lock().unwrap().push(extension.kind);
        }
        Box::pin(async move { Ok(1) })
    }
}

#[tokio::test]
async fn reload_cancels_pending_idle_callback() {
    let fx = Fixture::new();
    fx.write(
        "plugins/blocker.lua",
        r#"local calls = 0
return { setup = function()
    mote.extensions.export("blocker", {
        bump = function()
            calls = calls + 1
            return calls
        end,
        block = function()
            mote.history.record_extension("before-model", {})
            local rep = mote.model.request({ input = { { kind = "instruction", text = "idle-block" } } })
            mote.history.record_extension("after-model", {})
            return rep.text
        end,
    })
end }"#,
    );
    let init = fx.write("plugins/init.lua", r#"return { "./blocker.lua" }"#);

    let model = QueueModel::new();
    model.reply("ready", vec![]);
    let gate = Gate::new();
    // Reload drops it.
    model.attempt_with(
        Attempt::reply(reply("idle-model-reply", vec![]))
            .hold(&gate)
            .cut_off(),
    );
    model.reply("after-reload", vec![]);
    model.reply("after-fork", vec![]);

    let (hl, resolver) = fx.headless(model.clone(), Some(init), big_limits(), events_log());
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, "warm up").await;

    // Direct model over the same scripted queue: the callback parks
    // inside a gated model attempt — a real extension awaiting the
    // injected direct model, not a fake history view.
    let kinds = Arc::new(Mutex::new(Vec::new()));
    let appender = Arc::new(RecordingAppender {
        kinds: Arc::clone(&kinds),
    });
    let host = hl.host().expect("VM host");
    let direct = Arc::new(InjectedDirectModel::new(
        model.clone() as Arc<dyn Model>,
        resolver as Arc<dyn ModelResolver>,
        Arc::new(|_| {}),
    ));
    let mut services = HostServices::new(
        host.generation(),
        host.cancel_token(),
        Arc::new(mote::contracts::CharEstimator),
    );
    services.appender = Some(appender as Arc<dyn Appender>);
    services.direct_model = Some(direct as Arc<dyn DirectModel>);
    let request = InvokeRequest::new(
        host.generation(),
        host.cancel_token(),
        "./blocker.lua",
        "blocker.block",
        CallbackKind::Export,
        vec![],
    )
    .with_services(services);
    let pending = tokio::spawn(async move { host.invoke(request).await });
    // Barrier: the direct model attempt has started and the callback
    // is parked on the gate inside it.
    within(async {
        while model.requests().len() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert_eq!(
        *kinds.lock().unwrap(),
        vec!["before-model".to_string()],
        "append before the model await landed"
    );

    // Retirement (fresh VM on reload) cancels the idle callback that
    // is still outstanding against the old generation.
    within(hl.reload()).await.unwrap();
    let outcome = within(pending).await.expect("invoke task panicked");
    assert!(
        matches!(outcome, Err(Fault::Cancelled)),
        "pending idle callback cancelled on retirement, got {outcome:?}"
    );

    // Releasing the model gate afterwards produces no stale write:
    // the retired callback never resumes, so "after-model" is never
    // attempted, and nothing reaches the session either.
    gate.release();
    turn_ok(&hl, "fresh vm works").await;
    assert_eq!(
        *kinds.lock().unwrap(),
        vec!["before-model".to_string()],
        "no stale append after retirement"
    );
    let records = session_records(&fx.store_root, "s1.jsonl");
    assert_eq!(records.len(), 4, "warm + fresh turns only: {records:?}");
    assert!(
        !records.iter().any(
            |r| r.to_string().contains("before-model") || r.to_string().contains("after-model")
        ),
        "retired callback wrote nothing to the session: {records:?}"
    );

    // Fresh VM state: the plugin counter restarts at 1 in the
    // reloaded VM, and again in a forked (fresh) VM.
    async fn bump(headless: &PersistentHeadless) -> Value {
        let host = headless.host().expect("VM host");
        let services = HostServices::new(
            host.generation(),
            host.cancel_token(),
            Arc::new(mote::contracts::CharEstimator),
        );
        let request = InvokeRequest::new(
            host.generation(),
            host.cancel_token(),
            "./blocker.lua",
            "blocker.bump",
            CallbackKind::Export,
            vec![],
        )
        .with_services(services);
        host.invoke(request).await.expect("bump invoke")
    }
    assert_eq!(
        within(bump(&hl)).await,
        json!(1),
        "fresh VM counter starts at 1"
    );
    assert_eq!(within(bump(&hl)).await, json!(2));
    let through = hl.confirmed_through();
    within(hl.fork(through, None)).await.unwrap();
    assert_eq!(
        within(bump(&hl)).await,
        json!(1),
        "fork starts a fresh VM with fresh state"
    );
    turn_ok(&hl, "in fork").await;
    model.check_exhausted();
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn missing_required_service_fails_open() {
    for (disabled, role) in [
        ("bundled.context", "context.manager"),
        ("bundled.store", "session.store"),
        ("bundled.prompt", "prompt.builder"),
    ] {
        let fx = Fixture::new();
        let init = fx.write(
            "plugins/init.lua",
            &format!(r#"return {{ {{ name = "{disabled}", enabled = false }} }}"#),
        );
        let model = QueueModel::new();
        let (hl, _r) = fx.headless(model.clone(), Some(init), big_limits(), events_log());
        let fault = within(hl.create("s1")).await.unwrap_err();
        assert!(
            matches!(&fault, Fault::Invalid(message) if message.contains(role)),
            "disabling {disabled} must fail open for {role}, got {fault:?}"
        );
        model.check_exhausted();
        within(hl.shutdown()).await;
    }
}

#[tokio::test]
async fn warm_turn_reads_less_from_store_than_cold_turn() {
    let fx = Fixture::new();
    let model = QueueModel::new();
    model.reply("one", vec![]);
    model.reply("two", vec![]);
    model.reply("three", vec![]);

    let (hl, _r) = fx.headless(model.clone(), None, big_limits(), events_log());
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, &format!("warmup {}", "z".repeat(2000))).await;

    let store = hl.byte_store().expect("byte store");
    let warm_before = store.counters();
    turn_ok(&hl, "warm turn").await;
    let warm_after = store.counters();
    let warm_reads = warm_after.read_calls - warm_before.read_calls;
    let warm_bytes = warm_after.bytes_read - warm_before.bytes_read;

    // Cold: a fresh VM + session must fetch history from the store.
    within(hl.resume("s1")).await.unwrap();
    let cold_store = hl.byte_store().expect("byte store after resume");
    let cold_before = cold_store.counters();
    turn_ok(&hl, "cold turn").await;
    let cold_after = cold_store.counters();
    let cold_reads = cold_after.read_calls - cold_before.read_calls;
    let cold_bytes = cold_after.bytes_read - cold_before.bytes_read;

    assert!(cold_reads > 0, "cold turn fetched from the store");
    assert!(
        cold_bytes > warm_bytes && cold_reads > warm_reads,
        "warm reads {warm_reads} calls/{warm_bytes} bytes < cold {cold_reads} calls/{cold_bytes} bytes"
    );
    model.check_exhausted();
    within(hl.shutdown()).await;
}

// ---- persist = true notices -------------------------------------------------

/// A plugin whose Ctrl+N action posts a notice that is saved with the session.
const NOTE_PLUGIN: &str = r#"return { setup = function()
    mote.ui.register_action("note", function()
        mote.ui.notify("saved note", { persist = true })
    end)
    mote.ui.register_action("flash", function()
        mote.ui.notify("footer note")
    end)
end }"#;

/// Start the terminal loop on `headless` with an injected clock. Returns the
/// trace, the input and the task. Stop it with [`stop_loop`].
async fn start_loop(
    headless: &Arc<PersistentHeadless>,
    clock: Arc<mote::terminal::ManualClock>,
) -> (
    Arc<Mutex<Vec<mote::terminal::TraceEntry>>>,
    mote::terminal::SharedQueueInput,
    tokio::task::JoinHandle<mote::contracts::ResultOf<()>>,
) {
    use mote::terminal::{
        CaptureSink, Clock, LoopConfig, SharedQueueInput, run_terminal_with_theme,
    };
    let clock: Arc<dyn Clock> = clock;
    let sink = CaptureSink::new(clock.clone());
    let trace = sink.trace_handle();
    let input = SharedQueueInput::new();
    let handle = tokio::spawn(run_terminal_with_theme(
        Arc::clone(headless),
        input.clone(),
        sink,
        clock,
        LoopConfig {
            width: 80,
            height: 24,
            tick_interval: Duration::from_millis(1),
        },
        None,
        mote::terminal::frontend::theme::ColorCapability::TrueColor,
    ));
    (trace, input, handle)
}

/// Run the named action the way a keystroke would: invoke it on the host,
/// then send one input so the loop draws a frame and drains its notices.
async fn post_from_host(
    headless: &PersistentHeadless,
    input: &mote::terminal::SharedQueueInput,
    action: &str,
) {
    let host = headless.ui_host().expect("extension host is loaded");
    let registration = host
        .action_registrations()
        .into_iter()
        .find(|reg| reg.action_name == action)
        .unwrap_or_else(|| panic!("action {action} registered"));
    within(host.invoke_action(&registration.owner, action, Vec::new(), None))
        .await
        .unwrap();
    input.push(mote::terminal::InputEvent::Char('x'));
}

/// Wait until the live frame or the transcript satisfies `check`.
async fn wait_trace(
    trace: &Arc<Mutex<Vec<mote::terminal::TraceEntry>>>,
    what: &str,
    check: impl Fn(&[mote::terminal::TraceEntry]) -> bool,
) {
    let found = tokio::time::timeout(DEADLOCK, async {
        loop {
            if check(&trace.lock().unwrap()) {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
    if found.is_err() {
        panic!(
            "timed out waiting for {what}: live {:?}",
            live_text(&trace.lock().unwrap())
        );
    }
}

/// Stop a loop started by [`start_loop`] and return its committed rows.
async fn stop_loop(
    trace: &Arc<Mutex<Vec<mote::terminal::TraceEntry>>>,
    input: &mote::terminal::SharedQueueInput,
    handle: tokio::task::JoinHandle<mote::contracts::ResultOf<()>>,
) -> Vec<String> {
    use mote::terminal::{InputEvent, WriteKind};
    within(async {
        while !handle.is_finished() {
            input.push(InputEvent::InterruptKey);
            tokio::task::yield_now().await;
        }
    })
    .await;
    handle.await.expect("terminal task panicked").unwrap();
    trace
        .lock()
        .unwrap()
        .iter()
        .filter(|entry| entry.kind == WriteKind::Committed)
        .flat_map(|entry| entry.lines.iter().cloned())
        .collect()
}

fn live_text(trace: &[mote::terminal::TraceEntry]) -> String {
    use mote::terminal::WriteKind;
    trace
        .iter()
        .rev()
        .find(|entry| entry.kind == WriteKind::Live)
        .map(|entry| entry.lines.join("\n"))
        .unwrap_or_default()
}

/// Post NOTE_PLUGIN's saved notice. The loop draws it on its first frame.
async fn post_note(headless: &Arc<PersistentHeadless>) {
    let host = headless.ui_host().expect("a loaded host");
    let owner = host
        .action_registrations()
        .into_iter()
        .find(|action| action.action_name == "note")
        .expect("the note action")
        .owner;
    within(host.invoke_action(&owner, "note", Vec::new(), None))
        .await
        .unwrap();
}

/// Run the real terminal loop on `headless` until `needle` is committed to
/// the transcript, press Ctrl+C, and return every committed row.
async fn loop_until_committed(
    headless: &Arc<PersistentHeadless>,
    keys: Vec<mote::terminal::InputEvent>,
    needle: &str,
) -> Vec<String> {
    use mote::terminal::{
        CaptureSink, Clock, InputEvent, LoopConfig, ManualClock, SharedQueueInput, WriteKind,
        run_terminal_with_theme,
    };
    let clock: Arc<dyn Clock> = Arc::new(ManualClock::new());
    let sink = CaptureSink::new(clock.clone());
    let trace = sink.trace_handle();
    let input = SharedQueueInput::new();
    let handle = tokio::spawn(run_terminal_with_theme(
        Arc::clone(headless),
        input.clone(),
        sink,
        clock,
        LoopConfig {
            width: 80,
            height: 24,
            tick_interval: Duration::from_millis(1),
        },
        None,
        mote::terminal::frontend::theme::ColorCapability::TrueColor,
    ));
    // Keys go in once the composer is drawn, so the host has loaded.
    within(async {
        while !trace
            .lock()
            .unwrap()
            .iter()
            .any(|entry| entry.kind == WriteKind::Live)
        {
            tokio::task::yield_now().await;
        }
    })
    .await;
    for key in keys {
        input.push(key);
    }
    let found = tokio::time::timeout(DEADLOCK, async {
        loop {
            let seen = trace.lock().unwrap().iter().any(|entry| {
                entry.kind == WriteKind::Committed
                    && entry.lines.iter().any(|line| line.contains(needle))
            });
            if seen {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
    if found.is_err() {
        let dump: Vec<String> = trace
            .lock()
            .unwrap()
            .iter()
            .map(|e| format!("{:?}{:?}", e.kind, e.lines))
            .collect();
        panic!("notice never committed: {dump:#?}");
    }
    // A repeated row would come with a later frame, so let some pass.
    tokio::time::sleep(Duration::from_millis(100)).await;
    // Ctrl+C repeats until the loop exits, as in the other loop tests.
    within(async {
        while !handle.is_finished() {
            input.push(InputEvent::InterruptKey);
            tokio::task::yield_now().await;
        }
    })
    .await;
    handle.await.expect("terminal task panicked").unwrap();
    let entries = trace.lock().unwrap().clone();
    entries
        .iter()
        .filter(|entry| entry.kind == WriteKind::Committed)
        .flat_map(|entry| entry.lines.iter().cloned())
        .collect()
}

/// A `persist = true` notice is saved as a `mote.notice` record, shown in the
/// transcript on resume and after a fork (once each), and never sent to the
/// model. Runs on both bundled store backends.
#[tokio::test]
async fn persisted_notice_survives_resume_and_fork_and_stays_out_of_the_model() {
    for backend in ["jsonl", "sqlite"] {
        let fx = Fixture::new();
        fx.write("plugins/notes.lua", NOTE_PLUGIN);
        let init = if backend == "jsonl" {
            fx.write("plugins/init.lua", r#"return { "./notes.lua" }"#)
        } else {
            // Naming store.lua keeps the fixture from adding its own backend.
            fx.write(
                "plugins/init.lua",
                "-- store.lua: explicit backend\nreturn { {name='bundled.store',opts={backend='sqlite'}}, './notes.lua' }",
            )
        };
        let model = QueueModel::new();
        model.reply("answer-1", vec![]);

        let (first, _r) = fx.headless(
            model.clone(),
            Some(init.clone()),
            big_limits(),
            events_log(),
        );
        within(first.create("s1")).await.unwrap();
        // Posted once here; the resumed and forked sessions only replay it.
        post_note(&first).await;
        let shown = loop_until_committed(&first, Vec::new(), "saved note").await;
        assert_eq!(
            shown
                .iter()
                .filter(|row| row.contains("saved note"))
                .count(),
            1,
            "{backend}: shown once when posted"
        );
        if backend == "jsonl" {
            // The writer flushes in the background, so wait for the file.
            within(async {
                while !session_records(&fx.store_root, "s1.jsonl")
                    .iter()
                    .any(|record| {
                        record["entry"]["owner"] == "mote.notice"
                            && record.to_string().contains("saved note")
                    })
                {
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            })
            .await;
        }

        turn_ok(&first, "after the note").await;
        for request in model.requests() {
            assert!(
                !request_joined(&request).contains("saved note"),
                "{backend}: the model never sees a saved notice"
            );
        }

        // Close the session first: only then is every record on disk.
        within(first.shutdown()).await;

        // Resume in a new process-equivalent headless: shown once, in place.
        let (resumed, _r) = fx.headless(
            model.clone(),
            Some(init.clone()),
            big_limits(),
            events_log(),
        );
        within(resumed.resume("s1")).await.unwrap();
        let replayed = loop_until_committed(&resumed, vec![], "saved note").await;
        assert_eq!(
            replayed
                .iter()
                .filter(|row| row.contains("saved note"))
                .count(),
            1,
            "{backend}: shown once on resume"
        );

        within(resumed.shutdown()).await;

        // Fork keeps the notice in the child session.
        let (forking, _r) = fx.headless(
            model.clone(),
            Some(init.clone()),
            big_limits(),
            events_log(),
        );
        within(forking.resume("s1")).await.unwrap();
        let through = forking.confirmed_through();
        within(forking.fork(through, None)).await.unwrap();
        let forked = loop_until_committed(&forking, vec![], "saved note").await;
        assert_eq!(
            forked
                .iter()
                .filter(|row| row.contains("saved note"))
                .count(),
            1,
            "{backend}: shown once in the fork"
        );
    }
}

/// Posts a saved notice while it selects the second request of a turn, so
/// between a call's outcome and the reply.
const NOTIFYING_MANAGER: &str = r#"return { setup = function()
    local selects = 0
    mote.context.register({
        select = function(ctx)
            selects = selects + 1
            if selects == 2 then mote.ui.notify("mid-turn note", { persist = true }) end
            return { { kind = "history", first = 1, last = ctx.through } }
        end,
        compact = function() return nil end,
    })
end }"#;

fn notes_in(rows: &[String]) -> usize {
    rows.iter()
        .filter(|row| row.contains("mid-turn note"))
        .count()
}

async fn saved_notices(headless: &PersistentHeadless) -> usize {
    use mote::terminal::SessionPort;
    let session = SessionPort::session_id(headless);
    let through = headless.confirmed_through();
    let page = within(SessionPort::page(headless, session, through, 1, 100))
        .await
        .unwrap();
    assert!(page.next.is_none(), "one page holds the session");
    page.records
        .iter()
        .filter(|record| {
            matches!(&record.entry, Entry::Extension(entry)
                if entry.owner == mote::contracts::NOTICE_OWNER)
        })
        .count()
}

/// A notice posted during a turn is saved at once, with a follow-up queued
/// behind the turn too: drawn once live, after a resize, on resume and in a
/// fork, and never sent to the model. Runs on both bundled store backends.
#[tokio::test]
async fn a_notice_posted_during_a_turn_is_saved() {
    use mote::terminal::{InputEvent, ManualClock, SessionPort, WriteKind};
    for backend in ["jsonl", "sqlite"] {
        let fx = Fixture::new();
        fx.write("plugins/manager.lua", NOTIFYING_MANAGER);
        let init = if backend == "jsonl" {
            fx.write("plugins/init.lua", r#"return { "./manager.lua" }"#)
        } else {
            fx.write(
                "plugins/init.lua",
                "-- store.lua: explicit backend\nreturn { {name='bundled.store',opts={backend='sqlite'}}, './manager.lua' }",
            )
        };
        let model = QueueModel::new();
        model.reply(
            "",
            vec![call(
                "s1",
                "shell",
                json!({"command": "while [ ! -f go ]; do sleep 0.02; done"}),
            )],
        );
        model.reply("answer-1", vec![]);
        model.reply("answer-2", vec![]);

        let (first, _r) = fx.headless(
            model.clone(),
            Some(init.clone()),
            big_limits(),
            events_log(),
        );
        within(first.create("s1")).await.unwrap();
        let clock = Arc::new(ManualClock::new());
        let (trace, input, handle) = start_loop(&first, Arc::clone(&clock)).await;
        wait_trace(&trace, "the composer", |trace| !trace.is_empty()).await;
        let running = tokio::spawn({
            let first = Arc::clone(&first);
            async move { first.turn("go on".to_string()).await }
        });
        wait_trace(&trace, "the running call", |trace| {
            live_text(trace).contains("while")
        })
        .await;
        within(SessionPort::followup(
            &*first,
            "and then".to_string().into(),
        ))
        .await
        .unwrap();
        std::fs::write(fx.work.join("go"), "").unwrap();
        within(running).await.unwrap().unwrap();
        wait_trace(&trace, "the follow-up's answer", |trace| {
            trace.iter().any(|entry| {
                entry.kind == WriteKind::Committed
                    && entry.lines.iter().any(|line| line.contains("answer-2"))
            })
        })
        .await;

        input.push(InputEvent::Resize {
            width: 79,
            height: 24,
        });
        wait_trace(&trace, "the redraw", |trace| {
            // A resize redraws after a quiet moment.
            clock.advance(Duration::from_secs(1));
            trace.iter().any(|entry| entry.kind == WriteKind::Replaced)
        })
        .await;
        let redrawn = trace
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|entry| entry.kind == WriteKind::Replaced)
            .map(|entry| entry.lines.clone())
            .expect("redrawn");
        let live = stop_loop(&trace, &input, handle).await;
        assert_eq!(notes_in(&live), 1, "{backend}: live {live:?}");
        assert_eq!(notes_in(&redrawn), 1, "{backend}: redrawn {redrawn:?}");
        for rows in [&live, &redrawn] {
            assert!(
                !rows.iter().any(|row| row.contains("not saved")),
                "{backend}: {rows:?}"
            );
        }
        assert_eq!(saved_notices(&first).await, 1, "{backend}");
        within(first.shutdown()).await;

        let (resumed, _r) = fx.headless(
            model.clone(),
            Some(init.clone()),
            big_limits(),
            events_log(),
        );
        within(resumed.resume("s1")).await.unwrap();
        let replayed = loop_until_committed(&resumed, vec![], "answer-2").await;
        assert_eq!(notes_in(&replayed), 1, "{backend}: resume {replayed:?}");
        let through = resumed.confirmed_through();
        within(resumed.fork(through, None)).await.unwrap();
        let forked = loop_until_committed(&resumed, vec![], "answer-2").await;
        assert_eq!(notes_in(&forked), 1, "{backend}: fork {forked:?}");
        assert_eq!(saved_notices(&resumed).await, 1, "{backend}: fork");
        within(resumed.shutdown()).await;

        model.check_exhausted();
        for request in model.requests() {
            assert!(
                !request_joined(&request).contains("mid-turn note"),
                "{backend}: the model never sees a saved notice"
            );
        }
    }
}

/// Keeps notices out of the transcript and shows the latest one in the footer
/// for four seconds.
const FOOTER_NOTIFIER: &str = r#"
local shown
return { setup = function()
    mote.ui.register_notice(function(notice, ctx)
        if ctx.replay then return false end
        shown = { text = notice.text, since = ctx.now_ms }
        mote.ui.request_refresh("<status>")
        mote.ui.request_refresh("<status>", 4000)
        return false
    end)
    mote.ui.register_status(function(ctx)
        local fresh = shown and ctx.now_ms - shown.since < 4000
        return { lines = { fresh and shown.text or "" } }
    end)
end }"#;

/// A notifier for the footer: a notice is kept out of the transcript, shown in
/// the footer while it is fresh (by the injected clock), and gone after its
/// time. A saved notice shows in the footer and, like any notice, stays out of
/// the transcript. A redraw and a resume run the notifier again with
/// `ctx.replay`, and neither brings an old notice back to the footer.
#[tokio::test]
async fn a_footer_notifier_shows_for_a_few_seconds_and_not_on_replay() {
    use mote::terminal::ManualClock;
    let fx = Fixture::new();
    fx.write("plugins/notes.lua", NOTE_PLUGIN);
    fx.write("plugins/footer.lua", FOOTER_NOTIFIER);
    let init = fx.write(
        "plugins/init.lua",
        r#"return { "./footer.lua", "./notes.lua" }"#,
    );
    let model = QueueModel::new();
    model.reply("an answer to redraw", vec![]);
    let (headless, _r) = fx.headless(
        model.clone(),
        Some(init.clone()),
        big_limits(),
        events_log(),
    );
    within(headless.create("s1")).await.unwrap();
    turn_ok(&headless, "hello").await;

    let clock = Arc::new(ManualClock::new());
    let (trace, input, handle) = start_loop(&headless, clock.clone()).await;
    wait_trace(&trace, "the history is drawn", |entries| {
        entries
            .iter()
            .any(|entry| entry.lines.iter().any(|line| line.contains("redraw")))
    })
    .await;
    post_from_host(&headless, &input, "flash").await;
    wait_trace(&trace, "footer shows the flash notice", |entries| {
        live_text(entries).contains("footer note")
    })
    .await;
    clock.advance(Duration::from_millis(3_000));
    tokio::task::yield_now().await;
    assert!(
        live_text(&trace.lock().unwrap()).contains("footer note"),
        "still fresh at 3 s"
    );
    clock.advance(Duration::from_millis(2_000));
    // The loop sleeps by a real clock, so an input wakes it.
    input.push(mote::terminal::InputEvent::Char('x'));
    wait_trace(&trace, "footer note expires after 4 s", |entries| {
        !live_text(entries).contains("footer note")
    })
    .await;

    // A saved notice shows in the footer too, then expires.
    post_from_host(&headless, &input, "note").await;
    wait_trace(&trace, "saved note reaches the footer", |entries| {
        live_text(entries).contains("saved note")
    })
    .await;
    clock.advance(Duration::from_millis(5_000));
    // The loop sleeps by a real clock, so an input wakes it.
    input.push(mote::terminal::InputEvent::Char('x'));
    wait_trace(&trace, "saved note expires", |entries| {
        !live_text(entries).contains("saved note")
    })
    .await;

    // A resize redraws the transcript, running the notifier for the old
    // notices again.
    let before = trace.lock().unwrap().len();
    input.push(mote::terminal::InputEvent::Resize {
        width: 60,
        height: 24,
    });
    let replaced = |entries: &[mote::terminal::TraceEntry]| {
        entries[before..]
            .iter()
            .position(|entry| entry.kind == mote::terminal::WriteKind::Replaced)
    };
    within(async {
        while replaced(&trace.lock().unwrap()).is_none() {
            clock.advance(Duration::from_millis(100));
            tokio::task::yield_now().await;
        }
    })
    .await;
    // The frames after the redraw, once one more input has been drawn.
    input.push(mote::terminal::InputEvent::Char('q'));
    wait_trace(&trace, "a frame after the redraw", |entries| {
        live_text(entries).contains('q')
    })
    .await;
    for entry in &trace.lock().unwrap()[before..] {
        assert!(
            !entry
                .lines
                .iter()
                .any(|line| line.contains("footer note") || line.contains("saved note")),
            "a redraw brings no old notice back: {:?}",
            entry.lines
        );
    }

    let committed = stop_loop(&trace, &input, handle).await;
    assert!(
        !committed.iter().any(|row| row.contains("footer note")),
        "the flash notice is kept out of the transcript: {committed:?}"
    );
    // The example's hook keeps every notice out of the transcript, saved or
    // not. Saving is checked in the persist test.
    assert!(
        !committed.iter().any(|row| row.contains("saved note")),
        "the saved notice is kept out of the transcript too: {committed:?}"
    );
    within(headless.shutdown()).await;

    let (resumed, _r) = fx.headless(model.clone(), Some(init), big_limits(), events_log());
    within(resumed.resume("s1")).await.unwrap();
    let (trace, input, handle) = start_loop(&resumed, Arc::new(ManualClock::new())).await;
    wait_trace(&trace, "the history is replayed", |entries| {
        entries
            .iter()
            .any(|entry| entry.lines.iter().any(|line| line.contains("redraw")))
    })
    .await;
    input.push(mote::terminal::InputEvent::Char('q'));
    wait_trace(&trace, "a frame after the replay", |entries| {
        live_text(entries).contains('q')
    })
    .await;
    stop_loop(&trace, &input, handle).await;
    for entry in trace.lock().unwrap().iter() {
        assert!(
            !entry.lines.iter().any(|line| line.contains("saved note")),
            "a resume brings no old notice back: {:?}",
            entry.lines
        );
    }
}

/// Mote's own notices reach the notifier like any other, with no owner.
#[tokio::test]
async fn motes_own_notice_reaches_the_notifier_with_no_owner() {
    use mote::terminal::InputEvent;
    let fx = Fixture::new();
    fx.write(
        "plugins/notifier.lua",
        r#"return { setup = function()
    mote.ui.register_notice(function(notice)
        return { lines = { "owner=" .. type(notice.owner) .. " " .. notice.level .. " " .. notice.text } }
    end)
end }"#,
    );
    let init = fx.write("plugins/init.lua", r#"return { "./notifier.lua" }"#);
    let no_model = QueueModel::new();
    let (headless, _r) = fx.headless(no_model.clone(), Some(init), big_limits(), events_log());
    within(headless.create("s1")).await.unwrap();
    let (trace, input, handle) =
        start_loop(&headless, Arc::new(mote::terminal::ManualClock::new())).await;
    wait_trace(&trace, "the composer is drawn", |entries| {
        !live_text(entries).is_empty()
    })
    .await;
    for c in "/interrupt".chars() {
        input.push(InputEvent::Char(c));
    }
    input.push(InputEvent::Enter);
    wait_trace(&trace, "the notifier drew Mote's notice", |entries| {
        entries.iter().any(|entry| {
            entry.kind == mote::terminal::WriteKind::Committed
                && entry.lines.iter().any(|line| line.contains("owner="))
        })
    })
    .await;
    let rows = stop_loop(&trace, &input, handle).await;
    assert!(
        rows.iter()
            .any(|row| row.contains("owner=nil warning no active turn to interrupt")),
        "{rows:?}"
    );
}

/// A notifier that answers each notice with `body` (a Lua snippet that sees
/// `notice` and `ctx`). The notice "done" always draws "DONE", so a test can
/// wait for it after the notices under test.
fn notifier_plugin(body: &str) -> String {
    NOTIFIER_TEMPLATE.replace("BODY", body)
}

const NOTIFIER_TEMPLATE: &str = r#"return { setup = function()
    mote.ui.register_notice(function(notice, ctx)
        if notice.text == "done" then return { lines = { "DONE" } } end
        BODY
    end)
    mote.ui.register_action("note", function() mote.ui.notify("hello") end)
    mote.ui.register_action("fail", function() mote.ui.notify("hello", { level = "error" }) end)
    mote.ui.register_action("finish", function() mote.ui.notify("done") end)
end }"#;

/// Actions only, with no notifier of its own.
const NOTE_ACTIONS: &str = r#"return { setup = function()
    mote.ui.register_action("note", function() mote.ui.notify("hello") end)
    mote.ui.register_action("fail", function() mote.ui.notify("hello", { level = "error" }) end)
    mote.ui.register_action("finish", function() mote.ui.notify("done") end)
end }"#;

/// Run the actions through the real loop and return the committed rows once
/// the final "done" notice has been drawn.
async fn committed_for_actions(
    init: &str,
    files: &[(&str, &str)],
    actions: &[&str],
) -> Vec<String> {
    let fx = Fixture::new();
    for (rel, source) in files {
        fx.write(rel, source);
    }
    let init = fx.write("plugins/init.lua", init);
    let model = QueueModel::new();
    let (headless, _r) = fx.headless(model.clone(), Some(init), big_limits(), events_log());
    within(headless.create("s1")).await.unwrap();
    let clock = Arc::new(mote::terminal::ManualClock::new());
    let (trace, input, handle) = start_loop(&headless, clock).await;
    for action in actions.iter().chain(std::iter::once(&"finish")) {
        post_from_host(&headless, &input, action).await;
    }
    wait_trace(&trace, "the done notice is drawn", |entries| {
        entries.iter().any(|entry| {
            entry.kind == mote::terminal::WriteKind::Committed
                && entry
                    .lines
                    .iter()
                    .any(|line| line.to_lowercase().contains("done"))
        })
    })
    .await;
    stop_loop(&trace, &input, handle).await
}

/// Whether the rows hold `text`, wherever it wraps.
fn says(rows: &[String], text: &str) -> bool {
    let joined: Vec<&str> = rows.iter().map(|row| row.trim()).collect();
    joined.join(" ").contains(text)
}

/// Notifier behaviour through the real loop: rows, nil, false, a raised
/// error and an invalid value (native fallback plus a diagnostic), a notice
/// posted from inside a notifier (native, no recursion).
#[tokio::test]
async fn notifier_rows_nil_false_error_and_invalid_are_handled_in_the_loop() {
    let init = r#"return { "./notifier.lua", "./actions.lua" }"#;
    let actions = ("plugins/actions.lua", NOTE_ACTIONS);
    let case = |body: &str| {
        let notifier = notifier_plugin(body);
        let init = init.to_string();
        async move {
            let files = [("plugins/notifier.lua", notifier.as_str()), actions];
            committed_for_actions(&init, &files, &["note"]).await
        }
    };

    let rows = case(r#"return { lines = { "ROW " .. notice.text } }"#).await;
    assert!(
        rows.iter().any(|row| row.contains("ROW hello")),
        "rows: {rows:?}"
    );
    assert!(
        !rows
            .iter()
            .any(|row| row.contains("hello") && !row.contains("ROW")),
        "no native copy beside the rows: {rows:?}"
    );

    let rows = case("return nil").await;
    assert!(
        rows.iter().any(|row| row.contains("hello")),
        "native look: {rows:?}"
    );
    assert!(!rows.iter().any(|row| row.contains("ROW")), "{rows:?}");

    let rows = case("return false").await;
    assert!(
        !rows.iter().any(|row| row.contains("hello")),
        "hidden: {rows:?}"
    );

    let rows = case(r#"error("boom")"#).await;
    assert!(
        rows.iter().any(|row| row.contains("hello")),
        "notice kept: {rows:?}"
    );
    assert!(says(&rows, "native look is used"), "diagnostic: {rows:?}");

    // A line object with no text is malformed. (Numbers are drawn as text by
    // the shared parser on every surface, so they are not an invalid value.)
    let rows = case("return { lines = { { bogus = true } } }").await;
    assert!(
        rows.iter().any(|row| row.contains("hello")),
        "notice kept: {rows:?}"
    );
    assert!(says(&rows, "native look is used"), "diagnostic: {rows:?}");

    // A notice posted from inside the notifier draws natively; the notifier
    // is not run on it again.
    let rows = case(
        r#"mote.ui.notify("nested")
        return { lines = { "ROW " .. notice.text } }"#,
    )
    .await;
    assert!(rows.iter().any(|row| row.contains("ROW hello")), "{rows:?}");
    assert!(rows.iter().any(|row| row.contains("nested")), "{rows:?}");
    assert!(
        !rows.iter().any(|row| row.contains("ROW nested")),
        "{rows:?}"
    );
}

/// A later plugin's notifier wins over an earlier one.
#[tokio::test]
async fn the_last_notifier_draws_the_notice() {
    let first = notifier_plugin(r#"return { lines = { "FIRST " .. notice.text } }"#);
    let last = notifier_plugin(r#"return { lines = { "LAST " .. notice.text } }"#);
    let rows = committed_for_actions(
        r#"return { "./first.lua", "./last.lua", "./actions.lua" }"#,
        &[
            ("plugins/first.lua", first.as_str()),
            ("plugins/last.lua", last.as_str()),
            ("plugins/actions.lua", NOTE_ACTIONS),
        ],
        &["note"],
    )
    .await;
    assert!(
        rows.iter().any(|row| row.contains("LAST hello")),
        "{rows:?}"
    );
    assert!(!rows.iter().any(|row| row.contains("FIRST")), "{rows:?}");
}

/// 512 notices saved by 64 owners all come back on resume. They reach the
/// store in the background, so the first process shuts down before the
/// second one reads the session, as a real exit does.
#[tokio::test]
async fn many_saved_notices_are_all_drawn_again_on_resume() {
    let fx = Fixture::new();
    let mut list = String::from("return {");
    for owner in 0..64 {
        fx.write(
            &format!("plugins/n{owner:02}.lua"),
            &format!(
                r#"return {{ setup = function()
    mote.ui.register_action("note{owner:02}", function()
        for i = 1, 8 do mote.ui.notify("saved {owner:02}." .. i .. ";", {{ persist = true }}) end
    end)
end }}"#
            ),
        );
        list.push_str(&format!("'./n{owner:02}.lua',"));
    }
    list.push('}');
    let init = fx.write("plugins/init.lua", &list);
    let no_model = QueueModel::new();
    let (first, _r) = fx.headless(
        no_model.clone(),
        Some(init.clone()),
        big_limits(),
        events_log(),
    );
    within(first.create("s1")).await.unwrap();
    let (trace, input, handle) =
        start_loop(&first, Arc::new(mote::terminal::ManualClock::new())).await;
    for owner in 0..64 {
        post_from_host(&first, &input, &format!("note{owner:02}")).await;
    }
    wait_trace(&trace, "the last notice is drawn", |entries| {
        entries.iter().any(|entry| {
            entry.kind == mote::terminal::WriteKind::Committed
                && entry.lines.iter().any(|line| line.contains("saved 63.8;"))
        })
    })
    .await;
    stop_loop(&trace, &input, handle).await;
    within(first.shutdown()).await;
    let saved = session_records(&fx.store_root, "s1.jsonl")
        .iter()
        .filter(|record| record["entry"]["owner"] == "mote.notice")
        .count();
    assert_eq!(saved, 512, "every notice is saved");

    let no_model = QueueModel::new();
    let (resumed, _r) = fx.headless(no_model.clone(), Some(init), big_limits(), events_log());
    within(resumed.resume("s1")).await.unwrap();
    let rows = loop_until_committed(&resumed, vec![], "saved 63.8;").await;
    let notices: Vec<&String> = rows.iter().filter(|row| row.contains("saved ")).collect();
    let expected: Vec<String> = (0..64)
        .flat_map(|owner| (1..=8).map(move |i| format!("saved {owner:02}.{i};")))
        .collect();
    assert_eq!(notices.len(), expected.len(), "every notice is drawn once");
    for (row, text) in notices.iter().zip(&expected) {
        assert!(row.contains(text), "in order: {row:?} is not {text:?}");
    }
}

/// A view that keeps failing posts its warning into the transcript once.
#[tokio::test]
async fn a_failing_view_warns_once_in_the_transcript() {
    let fx = Fixture::new();
    fx.write(
        "plugins/broken.lua",
        r#"return { setup = function()
    mote.ui.register_view("broken", function() error("boom") end)
    mote.ui.register_action("poke", function() mote.ui.notify("poked") end)
end }"#,
    );
    let init = fx.write("plugins/init.lua", r#"return { "./broken.lua" }"#);
    let no_model = QueueModel::new();
    let (headless, _r) = fx.headless(no_model.clone(), Some(init), big_limits(), events_log());
    within(headless.create("s1")).await.unwrap();
    let (trace, input, handle) =
        start_loop(&headless, Arc::new(mote::terminal::ManualClock::new())).await;
    for _ in 0..3 {
        post_from_host(&headless, &input, "poke").await;
    }
    wait_trace(&trace, "the warning and the pokes are drawn", |entries| {
        let committed: Vec<&String> = entries
            .iter()
            .filter(|entry| entry.kind == mote::terminal::WriteKind::Committed)
            .flat_map(|entry| &entry.lines)
            .collect();
        committed.iter().filter(|row| row.contains("poked")).count() == 3
            && committed.iter().any(|row| row.contains("failed to render"))
    })
    .await;
    let rows = stop_loop(&trace, &input, handle).await;
    let warnings = rows
        .iter()
        .filter(|row| row.contains("failed to render"))
        .count();
    assert_eq!(warnings, 1, "{rows:?}");
}

/// What `tool_result_accepted` tells: one name for each fact, a position that
/// can be read at once, to every listener, before the turn goes on.
#[tokio::test]
async fn an_accepted_result_reaches_every_listener_before_the_turn_goes_on() {
    let fx = Fixture::new();
    fx.write(
        "plugins/results.lua",
        r#"return { setup = function()
    local seen = {}
    mote.on("tool_result_accepted", function(result)
        local keys = {}
        for key in pairs(result) do keys[#keys + 1] = key end
        table.sort(keys)
        local record = mote.history.read(result.pos, result.pos)[1]
        seen.first = table.concat(keys, " ") .. " | " .. result.name .. " " .. result.status
            .. " " .. tostring(record.entry.outcome.id == result.outcome.id)
        error("listener failed")
    end)
    mote.on("tool_result_accepted", function(result)
        mote.promise():wait(20)
        seen.second = result.outcome.status
    end)
    mote.prompt.register_contributor(function()
        return "SEEN " .. (seen.first or "-") .. " / " .. (seen.second or "-")
    end)
end }"#,
    );
    let init = fx.write("plugins/init.lua", r#"return { "./results.lua" }"#);
    let model = QueueModel::new();
    model.reply("", vec![call("c1", "read", json!({ "path": "README.md" }))]);
    model.reply("done", vec![]);
    let (headless, _r) = fx.headless(model.clone(), Some(init), big_limits(), events_log());
    within(headless.create("s1")).await.unwrap();
    turn_ok(&headless, "go").await;
    let requests = format!("{:?}", model.requests()[1].input);
    let wanted = "SEEN name outcome pos status | read failed true / failed";
    assert!(requests.contains(wanted), "{requests}");
    within(headless.shutdown()).await;
}

/// A contributor runs at every step. When it fails, the step goes on without
/// its text, and the user hears of it once.
#[tokio::test]
async fn a_failed_prompt_contribution_is_told_once() {
    let fx = Fixture::new();
    fx.write(
        "plugins/guidance.lua",
        r#"return { setup = function()
    mote.prompt.register_contributor(function() error("no such file") end)
    mote.prompt.register_contributor(function() return "THE OTHER TEXT" end)
end }"#,
    );
    let init = fx.write("plugins/init.lua", r#"return { "./guidance.lua" }"#);
    let model = QueueModel::new();
    model.reply("", vec![call("c1", "read", json!({ "path": "README.md" }))]);
    model.reply("done", vec![]);
    let (headless, _r) = fx.headless(model.clone(), Some(init), big_limits(), events_log());
    within(headless.create("s1")).await.unwrap();
    turn_ok(&headless, "go").await;

    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    for request in &requests {
        assert!(request_joined(request).contains("THE OTHER TEXT"));
    }
    let notices = headless.ui_host().unwrap().take_notices();
    let notices: Vec<_> = notices
        .iter()
        .map(|notice| (notice.level.as_str(), notice.text.as_str()))
        .collect();
    assert_eq!(notices.len(), 1, "{notices:?}");
    let (level, text) = notices[0];
    assert_eq!(level, "warning");
    assert!(
        text.starts_with("./guidance.lua: left out of the system prompt, because it failed: ")
            && text.ends_with("no such file"),
        "{text}"
    );
    let known = headless.diagnostics();
    assert_eq!(known.len(), 1, "{known:?}");
    within(headless.shutdown()).await;
}

/// `mote.timers.after` runs while a headless turn does, with the session's
/// services. A reload or shutdown drops what is pending without waiting for it.
#[tokio::test]
async fn runtime_timers_run_headless_during_a_turn_and_end_with_the_session() {
    let fx = Fixture::new();
    fx.write(
        "plugins/timers.lua",
        r#"return { setup = function()
    mote.on("turn_started", function()
        mote.timers.after("check", 30000, function()
            mote.ui.notify("history reaches " .. mote.history.bound())
        end)
        mote.ui.notify("armed")
    end)
end }"#,
    );
    let init = fx.write("plugins/init.lua", r#"return { "./timers.lua" }"#);
    let model = QueueModel::new();
    let gate = Gate::new();
    model.reply_held("done", &gate);
    model.reply("again", vec![]);
    let (headless, _r) = fx.headless(model.clone(), Some(init), big_limits(), events_log());
    let headless = Arc::new(headless);
    within(headless.create("s1")).await.unwrap();
    let notice = async |host: &mote::extensions::host::Loaded| {
        within(async {
            loop {
                if let Some(notice) = host.take_notices().pop() {
                    return notice.text;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
    };
    let skip = async |time: Duration| {
        tokio::time::pause();
        tokio::time::advance(time).await;
        tokio::time::resume();
    };

    let turn = tokio::spawn({
        let headless = Arc::clone(&headless);
        async move { headless.turn("go".into()).await }
    });
    within(async {
        while model.requests().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await;
    let host = headless.ui_host().unwrap();
    assert_eq!(notice(&host).await, "armed");
    skip(Duration::from_secs(31)).await;
    assert_eq!(notice(&host).await, "history reaches 1");
    assert!(!turn.is_finished(), "the turn still waits for the model");
    gate.release();
    within(turn).await.unwrap().unwrap();

    turn_ok(&headless, "again").await;
    assert_eq!(notice(&host).await, "armed");
    within(headless.reload()).await.unwrap();
    skip(Duration::from_secs(31)).await;
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    assert!(host.take_notices().is_empty(), "a reload drops it");
    assert!(headless.ui_host().unwrap().take_notices().is_empty());
    within(headless.shutdown()).await;
}

/// `mote.ui.after` through the real loop on the injected clock: the same key
/// debounces, a failing callback becomes its owner's diagnostic, and a reload
/// or shutdown cancels what is pending.
#[tokio::test]
async fn after_callbacks_debounce_report_errors_and_stop_at_reload_and_shutdown() {
    use mote::terminal::{InputEvent, ManualClock, WriteKind};
    let fx = Fixture::new();
    fx.write(
        "plugins/timers.lua",
        r#"return { setup = function()
    mote.ui.register_action("arm", function()
        mote.ui.after("k", 1000, function() mote.ui.notify("first fired") end)
        mote.ui.after("k", 2000, function() mote.ui.notify("second fired") end)
    end)
    mote.ui.register_action("break", function()
        mote.ui.after("bad", 10, function() error("boom") end)
    end)
    mote.ui.register_action("late", function()
        mote.ui.after("late", 1000, function() mote.ui.notify("late fired") end)
    end)
    mote.ui.register_action("flush", function() mote.ui.notify("flushed") end)
end }"#,
    );
    let init = fx.write("plugins/init.lua", r#"return { "./timers.lua" }"#);
    let no_model = QueueModel::new();
    let (headless, _r) = fx.headless(no_model.clone(), Some(init), big_limits(), events_log());
    within(headless.create("s1")).await.unwrap();
    let clock = Arc::new(ManualClock::new());
    let (trace, input, handle) = start_loop(&headless, clock.clone()).await;

    let committed = |needle: &'static str| {
        move |entries: &[mote::terminal::TraceEntry]| {
            entries.iter().any(|entry| {
                entry.kind == WriteKind::Committed
                    && entry.lines.iter().any(|line| line.contains(needle))
            })
        }
    };
    // Post the action, then wait until the loop has drawn the key that
    // follows it, so the timer is armed before the clock moves.
    let arm = async |action: &str, drawn: &'static str| {
        post_from_host(&headless, &input, action).await;
        wait_trace(&trace, "the key after the action", |entries| {
            live_text(entries).contains(drawn)
        })
        .await;
    };

    arm("arm", "x").await;
    clock.advance(Duration::from_millis(1_500));
    arm("flush", "xx").await;
    wait_trace(&trace, "a frame past the first time", committed("flushed")).await;
    assert!(
        !committed("fired")(&trace.lock().unwrap()),
        "the replaced callback and time are gone"
    );
    clock.advance(Duration::from_millis(600));
    wait_trace(&trace, "the later callback", committed("second fired")).await;

    arm("break", "xxx").await;
    clock.advance(Duration::from_millis(20));
    wait_trace(
        &trace,
        "the failure notice",
        committed("callback for 'bad'"),
    )
    .await;
    let diagnostics = headless.ui_host().unwrap().live_diagnostics();
    assert!(
        diagnostics.iter().any(|diagnostic| {
            diagnostic.owner.is_some() && diagnostic.message.contains("callback for 'bad' failed")
        }),
        "{diagnostics:?}"
    );

    arm("late", "xxxx").await;
    input.push(InputEvent::Escape);
    for c in "/reload".chars() {
        input.push(InputEvent::Char(c));
    }
    input.push(InputEvent::Enter);
    wait_trace(&trace, "the reload", committed("reloaded")).await;
    clock.advance(Duration::from_millis(5_000));
    post_from_host(&headless, &input, "flush").await;
    wait_trace(&trace, "a frame after the reload", |entries| {
        entries
            .iter()
            .flat_map(|entry| &entry.lines)
            .filter(|line| line.contains("flushed"))
            .count()
            >= 2
    })
    .await;
    let rows = stop_loop(&trace, &input, handle).await;
    assert!(
        !rows.iter().any(|row| row.contains("late fired")),
        "a reload cancels it: {rows:?}"
    );
    assert!(
        !rows.iter().any(|row| row.contains("first fired")),
        "{rows:?}"
    );

    // Shutdown retires the host, so a callback still pending never runs.
    let host = headless.ui_host().unwrap();
    let registration = host
        .action_registrations()
        .into_iter()
        .find(|reg| reg.action_name == "late")
        .unwrap();
    within(host.invoke_action(&registration.owner, "late", Vec::new(), None))
        .await
        .unwrap();
    let pending = host.take_after_requests();
    assert_eq!(pending.len(), 1);
    within(headless.shutdown()).await;
    assert_eq!(
        within(host.run_after(&pending[0])).await,
        Err(Fault::Cancelled)
    );
    assert!(host.take_notices().is_empty());
}
