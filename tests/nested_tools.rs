//! Phase 5D: nested-tool visibility over the persistent headless.
//! A real QuickJsEngine and real Lua checks/filters run against a
//! JSONL store; the model is a scripted queue (an unexpected attempt
//! panics) and MCP is the shared duplex fake — no live models, no
//! network. Proves: the model receives one parent result while the
//! frontend and history retain compact child records, direct calls
//! stay sequential around an unawaited held write, script failure
//! still attaches settled children, indirect recursion is rejected
//! and inspectable, filtered MCP tools never reach the server, and
//! a cancelled or failed parent tells the model which nested calls
//! ran, with an unknown outcome where one has none.

use crate::mcp as fake;
use crate::scripted::{QueueModel, Resolver};

use mote::headless::PreparedRoute;
use std::{
    future::Future,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use mote::{
    contracts::{Entry, Fault, Limits, LiveEvent, Message, Model, ModelResolver, Request, TurnId},
    headless::{PersistentConfig, PersistentHeadless},
    terminal::SessionPort as _,
    tools::{
        McpServerEntry, ToolOptions,
        mcp::{McpClient as _, McpServerConfig, McpTransport, NativeMcpClient},
    },
};
use serde_json::{Value, json};
use tempfile::TempDir;

const DEADLOCK: Duration = Duration::from_secs(15);
const ALPHA: &str = "alpha-readme-content\n";

async fn within<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(DEADLOCK, future)
        .await
        .expect("deadlock guard expired")
}

fn call(id: &str, name: &str, args: &Value) -> mote::contracts::Call {
    mote::contracts::Call {
        id: id.to_string(),
        name: name.to_string(),
        args: args.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Scripted model + resolver (injected everywhere; never a real LLM).
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Fixture.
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

    fn jsonl_init(&self, init: Option<PathBuf>) -> PathBuf {
        let source = init
            .map(|path| std::fs::read_to_string(path).unwrap())
            .unwrap_or_else(|| "return {}".to_string());
        let source = source.replacen(
            "return {",
            "return {{name='bundled.store',opts={backend='jsonl'}},",
            1,
        );
        self.write("plugins/jsonl-init.lua", &source)
    }

    fn headless(
        &self,
        model: Arc<QueueModel>,
        init: Option<PathBuf>,
        options: ToolOptions,
    ) -> Arc<PersistentHeadless> {
        Arc::new(PersistentHeadless::new_with_tools(
            PersistentConfig {
                init: Some(self.jsonl_init(init)),
                home: Some(self.home.clone()),
                store_root: self.store_root.clone(),
                directory: self.work.clone(),
                route: Some(PreparedRoute {
                    effort: Default::default(),
                    model: model as Arc<dyn Model>,
                    resolver: Arc::new(Resolver) as Arc<dyn ModelResolver>,
                    limits: big_limits(),
                }),
                model_alias: None,
                observe: Arc::new(|_, _| {}) as mote::contracts::Observe,
            },
            options,
        ))
    }
}

fn big_limits() -> Limits {
    Limits {
        window: 100_000,
        reserve: 1_000,
        framing: 100,
    }
}

async fn turn_ok(headless: &PersistentHeadless, text: &str) {
    within(headless.turn(text.to_string()))
        .await
        .unwrap_or_else(|fault| panic!("turn {text:?} failed: {fault:?}"));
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

fn outcome_of<'a>(records: &'a [Value], id: &str) -> &'a Value {
    records
        .iter()
        .find(|record| record["entry"]["kind"] == "tool" && record["entry"]["outcome"]["id"] == id)
        .map(|record| &record["entry"]["outcome"])
        .unwrap_or_else(|| panic!("no saved outcome {id}"))
}

fn children_of(records: &[Value], id: &str) -> Value {
    // RecordData keeps children as a sibling of the outcome DTO on
    // the tool entry, never inside the outcome the model sees.
    let record = records
        .iter()
        .find(|record| record["entry"]["kind"] == "tool" && record["entry"]["outcome"]["id"] == id)
        .unwrap_or_else(|| panic!("no saved outcome {id}"));
    let children = &record["entry"]["children"];
    if children.is_null() {
        json!([])
    } else {
        children.clone()
    }
}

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
        Entry::Tool(outcome) => {
            format!("{}:{:?}:{}", outcome.id, outcome.status, outcome.content)
        }
        Entry::Extension(entry) => entry.payload.to_string(),
    }
}

fn request_joined(request: &Request) -> String {
    request
        .input
        .iter()
        .map(|message| match message {
            Message::Instruction(text) => text.clone(),
            Message::Conversation(entry) => entry_text(entry),
        })
        .collect::<Vec<_>>()
        .join("\n<<<MSG>>>\n")
}

/// Tool-outcome ids visible to the model in one request, in order.
fn model_tool_ids(request: &Request) -> Vec<String> {
    request
        .input
        .iter()
        .filter_map(|message| match message {
            Message::Conversation(Entry::Tool(outcome)) => Some(outcome.id.clone()),
            _ => None,
        })
        .collect()
}

/// Drain queued live events after a turn (all events are queued by
/// the time `turn` returns; the short timeout only bounds the tail).
async fn drain_live(attached: &mut mote::terminal::Attached) -> Vec<LiveEvent> {
    let mut events = Vec::new();
    while let Ok(Some(event)) =
        tokio::time::timeout(Duration::from_millis(300), attached.source.recv()).await
    {
        events.push(event);
    }
    events
}

fn settled_children(events: &[LiveEvent]) -> Vec<(String, String, String)> {
    events
        .iter()
        .filter_map(|event| match event {
            LiveEvent::Call { call, .. } if call.parent.is_some() && call.outcome().is_some() => {
                let outcome = call.outcome().expect("settled outcome");
                Some((
                    call.id.clone(),
                    call.name.clone(),
                    format!("{:?}", outcome.status),
                ))
            }
            _ => None,
        })
        .collect()
}

const GUARD_PLUGIN: &str = r#"local secret = "secret.txt"
return { setup = function()
    mote.tools.register_check("read", function(call)
        local args = (call.tool and call.tool.args) or {}
        if args.path == secret then return "blocked: secret.txt" end
        return nil
    end)
    mote.tools.register("review", function(_call)
        local denied = mote.tools.call("read", { path = secret })
        local ok = mote.tools.call("read", { path = "README.md" })
        local rec = mote.tools.call("codemode", { code = "return 1" })
        return "denied=" .. tostring(denied.status) .. ":" .. (denied.content or "")
            .. "; ok=" .. tostring(ok.status)
            .. "; recursion=" .. tostring(rec.status) .. ":" .. (rec.content or "")
    end, { type = "object", title = "ReviewTool" })
end }"#;

fn guard_fixture() -> (Fixture, PathBuf) {
    let fx = Fixture::new();
    fx.write("work/README.md", ALPHA);
    fx.write("work/secret.txt", "shh\n");
    fx.write("plugins/guard.lua", GUARD_PLUGIN);
    let init = fx.write("plugins/init.lua", r#"return { "./guard.lua" }"#);
    (fx, init)
}

// ---------------------------------------------------------------------------
// 1. Successful comparison with a denied child: one parent result
//    for the model, children for frontend + history, JSONL reopen.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn codemode_children_attach_model_gets_single_parent_frontend_gets_children() {
    let (fx, init) = guard_fixture();
    let model = QueueModel::new();
    model.reply(
        "",
        vec![call(
            "c1",
            "codemode",
            &json!({ "code": "const ok = await tools.read({path:'README.md'}); \
const denied = await tools.read({path:'secret.txt'}); \
return 'ok=' + ok.status + ':' + ok.content.includes('alpha-readme') \
+ '; denied=' + denied.status + ':' + denied.content;" }),
        )],
    );
    model.reply("done", vec![]);

    let hl = fx.headless(model.clone(), Some(init), ToolOptions::default());
    within(hl.create("s1")).await.unwrap();
    let mut attached = hl.attach().await.unwrap();
    turn_ok(&hl, "compare reads").await;
    let events = drain_live(&mut attached).await;
    drop(attached);

    // Frontend: both child outcomes arrived as settled activities.
    assert_eq!(
        settled_children(&events),
        vec![
            (
                "c1:1".to_string(),
                "read".to_string(),
                "Succeeded".to_string()
            ),
            (
                "c1:2".to_string(),
                "read".to_string(),
                "Rejected".to_string()
            ),
        ]
    );

    // History: compact child records persisted on the parent entry.
    let records = session_records(&fx.store_root, "s1.jsonl");
    let outcome = outcome_of(&records, "c1");
    assert_eq!(outcome["status"], json!("succeeded"));
    assert_eq!(
        outcome["content"],
        json!("ok=succeeded:true; denied=rejected:blocked: secret.txt")
    );
    assert_eq!(
        children_of(&records, "c1"),
        json!([
            {"id": "c1:1", "name": "read", "parent": "c1", "status": "succeeded"},
            {"id": "c1:2", "name": "read", "parent": "c1", "status": "rejected"},
        ])
    );

    // Model: exactly one tool result (the parent), no child ids.
    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(model_tool_ids(&requests[1]), vec!["c1".to_string()]);
    for message in &requests[1].input {
        if let Message::Conversation(Entry::Tool(outcome)) = message {
            assert!(
                outcome.children.is_empty(),
                "children leaked into the model-visible outcome"
            );
        }
    }
    let joined = request_joined(&requests[1]);
    assert!(
        joined.contains("ok=succeeded:true; denied=rejected:blocked: secret.txt"),
        "parent result rendered: {joined:.300}"
    );
    assert!(
        !joined.contains("c1:1"),
        "child id leaked to model: {joined:.300}"
    );
    assert!(
        !joined.contains("c1:2"),
        "child id leaked to model: {joined:.300}"
    );
    model.check_exhausted();

    // Reopen over the same JSONL store: children survive the round trip.
    within(hl.shutdown()).await;
    let model2 = QueueModel::new();
    let hl2 = fx.headless(model2.clone(), None, ToolOptions::default());
    within(hl2.resume("s1")).await.unwrap();
    let snapshot = hl2.attach().await.unwrap().snapshot;
    let page = within(hl2.page(snapshot.session.clone(), snapshot.through, 1, 100))
        .await
        .unwrap();
    let parent = page
        .records
        .iter()
        .find_map(|record| match &record.entry {
            Entry::Tool(outcome) if outcome.id == "c1" => Some(outcome),
            _ => None,
        })
        .expect("reopened parent outcome");
    assert_eq!(parent.children.len(), 2);
    assert_eq!(parent.children[0].id, "c1:1");
    assert_eq!(
        parent.children[0].status,
        mote::contracts::Status::Succeeded
    );
    assert_eq!(parent.children[1].id, "c1:2");
    assert_eq!(parent.children[1].status, mote::contracts::Status::Rejected);
    within(hl2.shutdown()).await;
}

/// Calls a plugin makes for a turn outside any tool call show in that turn.
#[tokio::test]
async fn calls_from_listeners_and_completion_checks_are_listed_in_the_turn() {
    let fx = Fixture::new();
    fx.write("work/README.md", ALPHA);
    fx.write("work/notes.txt", "n\n");
    fx.write(
        "plugins/watch.lua",
        r#"local listened, checked = false, false
return { setup = function()
    mote.on("tool_result_accepted", function()
        if listened then return end
        listened = true
        mote.tools.call("read", { path = "notes.txt" })
    end)
    mote.agent.register_check("review", function()
        if checked then return nil end
        checked = true
        mote.tools.call("read", { path = "README.md" })
        return nil
    end)
end }"#,
    );
    let init = fx.write("plugins/init.lua", r#"return { "./watch.lua" }"#);
    let model = QueueModel::new();
    model.reply(
        "",
        vec![call("c1", "read", &json!({ "path": "README.md" }))],
    );
    model.reply("done", vec![]);

    let hl = fx.headless(model.clone(), Some(init), ToolOptions::default());
    within(hl.create("s1")).await.unwrap();
    let mut attached = hl.attach().await.unwrap();
    turn_ok(&hl, "read it").await;
    let events = drain_live(&mut attached).await;
    drop(attached);

    let plugin_calls: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            LiveEvent::Call { call, .. }
                if call.id.starts_with("./watch.lua:") && call.outcome().is_some() =>
            {
                Some(call.id.as_str())
            }
            _ => None,
        })
        .collect();
    assert_eq!(plugin_calls.len(), 2, "{plugin_calls:?}");
    model.check_exhausted();
    within(hl.shutdown()).await;
}

// ---------------------------------------------------------------------------
// 2. Unawaited held write: the script settles only after the child,
//    and the next direct call (sequential dispatch) sees the file.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn held_write_completes_before_next_direct_call() {
    let (fx, _init) = guard_fixture();
    let model = QueueModel::new();
    model.reply(
        "",
        vec![
            call(
                "c1",
                "codemode",
                &json!({ "code": "tools.write({path:'held.txt', content:'held-content'}); return 'script-done';" }),
            ),
            call("c2", "read", &json!({ "path": "held.txt" })),
        ],
    );
    model.reply("done", vec![]);

    let hl = fx.headless(model.clone(), None, ToolOptions::default());
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, "write then read").await;

    assert_eq!(
        std::fs::read_to_string(fx.work.join("held.txt")).unwrap(),
        "held-content"
    );
    let records = session_records(&fx.store_root, "s1.jsonl");
    assert_eq!(outcome_of(&records, "c1")["content"], json!("script-done"));
    assert_eq!(
        children_of(&records, "c1"),
        json!([
            {"id": "c1:1", "name": "write", "parent": "c1", "status": "succeeded"},
        ])
    );
    // Direct sequential call ran after the script settled: it read
    // the held write's content and carries no children of its own.
    assert_eq!(outcome_of(&records, "c2")["content"], json!("held-content"));
    assert_eq!(children_of(&records, "c2"), json!([]));
    model.check_exhausted();
    within(hl.shutdown()).await;
}

// ---------------------------------------------------------------------------
// 2b. Gated unawaited MCP write: while the fake server holds the
//     edit response, the parent script cannot settle, the turn
//     stays pending, no tool outcome is saved, and the following
//     direct call has not started. Release proves the order.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn gated_unawaited_mcp_write_holds_following_direct_call_until_release() {
    let fx = Fixture::new();
    let config = fake::FakeMcpServerConfig {
        gate_calls: true,
        ..fake::FakeMcpServerConfig::default()
    };
    let (options, handle, fake_task) = within(mcp_options(config)).await;
    let model = QueueModel::new();
    model.reply(
        "",
        vec![
            call(
                "c1",
                "codemode",
                &json!({ "code": "tools.srv__edit({path:'remote.txt'}); return 'script-done';" }),
            ),
            call("c2", "srv__get_issue", &json!({ "id": 9 })),
        ],
    );
    model.reply("done", vec![]);

    let hl = fx.headless(model.clone(), None, options);
    within(hl.create("s1")).await.unwrap();
    let drive = Arc::clone(&hl);
    let task = tokio::spawn(async move { drive.turn("edit then look up".to_string()).await });

    // Barrier: the unawaited edit has reached the gated server.
    assert!(
        within(handle.wait_for_calls(1, DEADLOCK)).await,
        "edit never reached the fake server"
    );
    // While held: turn pending, following direct call not started,
    // and no tool outcome has been saved for either call.
    assert!(!task.is_finished(), "turn settled while edit was gated");
    assert_eq!(
        handle.call_count(),
        1,
        "following direct call started early"
    );
    assert_eq!(handle.calls()[0]["name"], json!("edit"));
    let records = session_records(&fx.store_root, "s1.jsonl");
    assert!(
        records.iter().all(|r| r["entry"]["kind"] != "tool"),
        "tool outcome saved while edit was gated"
    );

    handle.release_calls();
    within(task)
        .await
        .expect("turn task panicked")
        .unwrap_or_else(|fault| panic!("turn failed: {fault:?}"));
    within(hl.shutdown()).await;

    // Server saw edit first, then the following direct call.
    let calls = handle.calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0]["name"], json!("edit"));
    assert_eq!(calls[1]["name"], json!("get_issue"));
    assert_eq!(calls[1]["arguments"]["id"], json!(9));

    let records = session_records(&fx.store_root, "s1.jsonl");
    assert_eq!(outcome_of(&records, "c1")["content"], json!("script-done"));
    assert_eq!(
        children_of(&records, "c1"),
        json!([
            {"id": "c1:1", "name": "srv__edit", "parent": "c1", "status": "succeeded"},
        ])
    );
    assert_eq!(outcome_of(&records, "c2")["status"], json!("succeeded"));
    assert_eq!(children_of(&records, "c2"), json!([]));
    model.check_exhausted();
    fake_task.abort();
}

// ---------------------------------------------------------------------------
// 3. Script failure still attaches the children settled before it.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn script_failure_still_attaches_settled_children() {
    let (fx, _init) = guard_fixture();
    let model = QueueModel::new();
    model.reply(
        "",
        vec![call(
            "c1",
            "codemode",
            &json!({ "code": "const r = await tools.read({path:'README.md'}); throw new Error('boom');" }),
        )],
    );
    model.reply("recovered", vec![]);

    let hl = fx.headless(model.clone(), None, ToolOptions::default());
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, "fail in script").await;

    let records = session_records(&fx.store_root, "s1.jsonl");
    let outcome = outcome_of(&records, "c1");
    assert_eq!(outcome["status"], json!("failed"));
    assert!(
        outcome["content"].as_str().unwrap().contains("boom"),
        "parent failure content: {outcome}"
    );
    assert_eq!(
        children_of(&records, "c1"),
        json!([
            {"id": "c1:1", "name": "read", "parent": "c1", "status": "succeeded"},
        ])
    );
    // The model hears what ran, so that it does not assume nothing did.
    let request = request_joined(&model.requests()[1]);
    assert!(
        request.contains("boom") && request.contains("Nested calls that ran: read succeeded."),
        "{request}"
    );
    model.check_exhausted();
    within(hl.shutdown()).await;
}

/// What is cut from a long result is cut from the history and from the next
/// request alike.
#[tokio::test]
async fn long_script_output_is_saved_and_sent_without_its_middle() {
    let (fx, _init) = guard_fixture();
    let model = QueueModel::new();
    let code = "output('START'); output('m'.repeat(200000)); return 'END';";
    model.reply("", vec![call("c1", "codemode", &json!({ "code": code }))]);
    model.reply("done", vec![]);

    let hl = fx.headless(model.clone(), None, ToolOptions::default());
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, "print a lot").await;

    let records = session_records(&fx.store_root, "s1.jsonl");
    let outcome = outcome_of(&records, "c1");
    assert_eq!(outcome["status"], json!("succeeded"));
    let saved = outcome["content"].as_str().unwrap();
    assert!(saved.starts_with("START\nm") && saved.ends_with("m\nEND"));
    assert!(saved.contains("[truncated ") && saved.len() < 128 * 1024 + 40);
    assert!(request_joined(&model.requests()[1]).contains(saved));
    model.check_exhausted();
    within(hl.shutdown()).await;
}

/// `tool_result_accepted` tells plugins the outcome as the history has it,
/// with what the script had done before it failed.
#[tokio::test]
async fn a_plugin_hears_what_a_failed_script_did() {
    let fx = Fixture::new();
    fx.write(
        "plugins/heard.lua",
        r#"return { setup = function()
    local heard = "nothing"
    mote.on("tool_result_accepted", function(result) heard = mote.json.encode(result) end)
    mote.prompt.register_contributor(function() return "HEARD " .. heard end)
end }"#,
    );
    let init = fx.write("plugins/init.lua", r#"return { "./heard.lua" }"#);
    let model = QueueModel::new();
    let code = "await tools.write({path:'a.txt', content:'x'}); throw new Error('boom');";
    model.reply("", vec![call("c1", "codemode", &json!({ "code": code }))]);
    model.reply("recovered", vec![]);

    let hl = fx.headless(model.clone(), Some(init), ToolOptions::default());
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, "write and throw").await;
    within(hl.shutdown()).await;

    assert!(fx.path("work/a.txt").exists());
    let request = request_joined(&model.requests()[1]);
    let (_, heard) = request.split_once("HEARD ").expect("the plugin's text");
    let heard: Value = serde_json::from_str(heard.lines().next().unwrap()).unwrap();
    let records = session_records(&fx.store_root, "s1.jsonl");
    let record = records
        .iter()
        .find(|record| record["pos"] == heard["pos"])
        .expect("a record at the position the plugin heard");
    assert_eq!(heard["outcome"], record["entry"]["outcome"]);
    assert_eq!(heard["status"], json!("failed"));
    let content = heard["outcome"]["content"].as_str().unwrap();
    assert!(
        content.contains("boom") && content.contains("Nested calls that ran: write succeeded."),
        "{content}"
    );
}

// ---------------------------------------------------------------------------
// 4. Indirect recursion: a Lua tool's nested codemode call is
//    rejected (descendants inherit the restriction) and inspectable.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn indirect_recursion_through_lua_rejected_and_attached() {
    let (fx, init) = guard_fixture();
    let model = QueueModel::new();
    model.reply(
        "",
        vec![call(
            "c1",
            "codemode",
            &json!({ "code": "const r = await tools.review({}); return r.status + ':' + r.content;" }),
        )],
    );
    model.reply("done", vec![]);

    let hl = fx.headless(model.clone(), Some(init), ToolOptions::default());
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, "review via script").await;

    let records = session_records(&fx.store_root, "s1.jsonl");
    let content = outcome_of(&records, "c1")["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        content.contains("denied=rejected:blocked: secret.txt"),
        "denied grandchild handled by review: {content}"
    );
    assert!(content.contains("ok=succeeded"), "ok grandchild: {content}");
    assert!(
        content.contains("recursion=rejected:")
            && content.contains("not available inside code mode"),
        "indirect recursion rejected: {content}"
    );
    // Transitive descendants attach to the top-level parent, each
    // record naming its immediate parent.
    assert_eq!(
        children_of(&records, "c1"),
        json!([
            {"id": "c1:1", "name": "review", "parent": "c1", "status": "succeeded"},
            {"id": "c1:1:2", "name": "read", "parent": "c1:1", "status": "rejected"},
            {"id": "c1:1:3", "name": "read", "parent": "c1:1", "status": "succeeded"},
            {"id": "c1:1:4", "name": "codemode", "parent": "c1:1", "status": "rejected"},
        ])
    );
    model.check_exhausted();
    within(hl.shutdown()).await;
}

// ---------------------------------------------------------------------------
// 5. Unknown tools: direct unknown is rejected; an unknown JS
//    binding simply does not exist. Neither attaches children.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn unknown_tools_rejected_without_children() {
    let fx = Fixture::new();
    fx.write("work/README.md", ALPHA);
    let model = QueueModel::new();
    model.reply(
        "",
        vec![
            call("c1", "nope_missing", &json!({})),
            call(
                "c2",
                "codemode",
                &json!({ "code": "return typeof tools.nope_missing;" }),
            ),
        ],
    );
    model.reply("done", vec![]);

    let hl = fx.headless(model.clone(), None, ToolOptions::default());
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, "unknowns").await;

    let records = session_records(&fx.store_root, "s1.jsonl");
    let direct = outcome_of(&records, "c1");
    assert_eq!(direct["status"], json!("rejected"));
    assert!(
        direct["content"].as_str().unwrap().contains("unknown tool"),
        "unknown content: {direct}"
    );
    assert_eq!(children_of(&records, "c1"), json!([]));
    assert_eq!(outcome_of(&records, "c2")["content"], json!("undefined"));
    assert_eq!(children_of(&records, "c2"), json!([]));
    model.check_exhausted();
    within(hl.shutdown()).await;
}

// ---------------------------------------------------------------------------
// MCP wiring over the shared duplex fake.
// ---------------------------------------------------------------------------

async fn mcp_options(
    config: fake::FakeMcpServerConfig,
) -> (
    ToolOptions,
    fake::FakeMcpHandle,
    tokio::task::JoinHandle<()>,
) {
    let (client_end, fake_end) = fake::FakeMcpServer::duplex_pair();
    let (server, handle) = fake::FakeMcpServer::new(config);
    let (read, write) = tokio::io::split(fake_end);
    let task = tokio::spawn(server.run(read, write));
    let client = NativeMcpClient::with_duplex(client_end);
    let server_config = McpServerConfig {
        name: "srv".to_string(),
        transport: McpTransport::LocalDuplex,
        exposure: Default::default(),
        description: None,
    };
    // Discovery is the embedder's job (the CLI does its own); the
    // test mimics it exactly once, before building options.
    let tools = client.discover(&server_config).await.unwrap();
    assert_eq!(tools.len(), 2);
    let instructions = client.instructions(&server_config).await;
    let options = ToolOptions {
        mcp_servers: vec![McpServerEntry {
            config: server_config,
            client: Arc::new(client),
            tools,
            instructions,
        }]
        .into(),
        ..ToolOptions::default()
    };
    (options, handle, task)
}

// ---------------------------------------------------------------------------
// 6. MCP: direct and JS calls keep server + original name; the JS
//    child carries the qualified name and a Rust-assigned child id.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn mcp_direct_and_js_calls_use_qualified_names_with_child_ids() {
    let fx = Fixture::new();
    let (options, handle, fake_task) =
        within(mcp_options(fake::FakeMcpServerConfig::default())).await;
    let model = QueueModel::new();
    model.reply(
        "",
        vec![
            call("c1", "srv__get_issue", &json!({ "id": 7 })),
            call(
                "c2",
                "codemode",
                &json!({ "code": "const r = await tools.srv__get_issue({id: 3}); return r.status + ':' + r.content;" }),
            ),
        ],
    );
    model.reply("done", vec![]);

    let hl = fx.headless(model.clone(), None, options);
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, "mcp calls").await;
    within(hl.shutdown()).await;

    let records = session_records(&fx.store_root, "s1.jsonl");
    assert_eq!(outcome_of(&records, "c1")["status"], json!("succeeded"));
    assert_eq!(outcome_of(&records, "c2")["status"], json!("succeeded"));
    assert!(
        outcome_of(&records, "c2")["content"]
            .as_str()
            .unwrap()
            .starts_with("succeeded:"),
        "js child result: {}",
        outcome_of(&records, "c2")["content"]
    );
    assert_eq!(
        children_of(&records, "c2"),
        json!([
            {"id": "c2:1", "name": "srv__get_issue", "parent": "c2", "status": "succeeded"},
        ])
    );
    // Server saw the original (unqualified) names, in order.
    let calls = handle.calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0]["name"], json!("get_issue"));
    assert_eq!(calls[0]["arguments"]["id"], json!(7));
    assert_eq!(calls[1]["name"], json!("get_issue"));
    assert_eq!(calls[1]["arguments"]["id"], json!(3));
    model.check_exhausted();
    fake_task.abort();
}

// ---------------------------------------------------------------------------
// 7. MCP filtered by a Lua tool filter: zero server calls from
//    both the direct and the JS path.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn mcp_filtered_direct_and_js_make_zero_server_calls() {
    let fx = Fixture::new();
    fx.write(
        "plugins/filter.lua",
        r#"return { setup = function()
    mote.tools.register_filter(function(info)
        return info.source ~= "mcp"
    end)
end }"#,
    );
    let init = fx.write("plugins/init.lua", r#"return { "./filter.lua" }"#);
    let (options, handle, fake_task) =
        within(mcp_options(fake::FakeMcpServerConfig::default())).await;
    let model = QueueModel::new();
    model.reply(
        "",
        vec![
            call("c1", "srv__get_issue", &json!({ "id": 7 })),
            call(
                "c2",
                "codemode",
                &json!({ "code": "return typeof tools.srv__get_issue;" }),
            ),
        ],
    );
    model.reply("done", vec![]);

    let hl = fx.headless(model.clone(), Some(init), options);
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, "filtered mcp").await;
    within(hl.shutdown()).await;

    let records = session_records(&fx.store_root, "s1.jsonl");
    let direct = outcome_of(&records, "c1");
    assert_eq!(direct["status"], json!("rejected"));
    assert!(
        direct["content"]
            .as_str()
            .unwrap()
            .contains("not currently available"),
        "filter denial: {direct}"
    );
    assert_eq!(children_of(&records, "c1"), json!([]));
    assert_eq!(outcome_of(&records, "c2")["content"], json!("undefined"));
    assert_eq!(children_of(&records, "c2"), json!([]));
    assert_eq!(handle.call_count(), 0, "filtered calls reached the server");
    model.check_exhausted();
    fake_task.abort();
}

// ---------------------------------------------------------------------------
// 8. MCP tools are not declared to the model. `codemode` names the
//    server, and scripts search, describe and call its tools.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn mcp_tools_are_found_and_called_from_scripts() {
    let fx = Fixture::new();
    let (options, handle, fake_task) = within(mcp_options(fake::FakeMcpServerConfig {
        instructions: Some("# Tracker\n\nThe issues of the project.".to_string()),
        ..fake::FakeMcpServerConfig::default()
    }))
    .await;
    let model = QueueModel::new();
    let script = |id: &str, code: &str| vec![call(id, "codemode", &json!({ "code": code }))];
    model.reply(
        "",
        script(
            "c1",
            "return search('look up an issue', {namespace: 'srv'});",
        ),
    );
    model.reply(
        "",
        script(
            "c2",
            "const server = describe('srv');
             return [server.instructions, describe('srv__get_issue').schema.required];",
        ),
    );
    model.reply(
        "",
        script("c3", "return (await tools.srv__get_issue({id: 7})).status;"),
    );
    model.reply("done", vec![]);

    let hl = fx.headless(model.clone(), None, options);
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, "find an issue tool").await;
    within(hl.shutdown()).await;

    let request = model.requests().remove(0);
    assert!(
        request
            .tools
            .iter()
            .all(|tool| !tool.name.starts_with("srv__"))
    );
    let codemode = request
        .tools
        .iter()
        .find(|tool| tool.name == "codemode")
        .expect("codemode offered");
    assert!(
        codemode
            .description
            .contains("\n- srv (2 tools): The issues of the project."),
        "{}",
        codemode.description
    );

    let records = session_records(&fx.store_root, "s1.jsonl");
    let text = |id: &str| {
        outcome_of(&records, id)["content"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let found: Value = serde_json::from_str(&text("c1")).unwrap();
    assert_eq!(found[0]["name"], json!("srv__get_issue"));
    assert_eq!(found[0]["schema"]["required"], json!(["id"]));
    assert_eq!(
        serde_json::from_str::<Value>(&text("c2")).unwrap(),
        json!(["# Tracker\n\nThe issues of the project.", ["id"]])
    );
    assert_eq!(text("c3"), "succeeded");
    assert_eq!(handle.calls()[0]["arguments"]["id"], json!(7));
    model.check_exhausted();
    fake_task.abort();
}

// ---------------------------------------------------------------------------
// 8b. Cancellation of a direct MCP call after it was sent: the server
//     never answers within the grace, so the call is recorded with its
//     own unknown-outcome text, not the agent loop's generic one.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn cancelled_direct_mcp_call_keeps_its_own_unknown_outcome() {
    let fx = Fixture::new();
    let config = fake::FakeMcpServerConfig {
        gate_calls: true,
        ..fake::FakeMcpServerConfig::default()
    };
    let (options, handle, fake_task) = within(mcp_options(config)).await;
    let model = QueueModel::new();
    model.reply("", vec![call("c1", "srv__get_issue", &json!({ "id": 7 }))]);

    let hl = fx.headless(model.clone(), None, options);
    within(hl.create("s1")).await.unwrap();
    let drive = Arc::clone(&hl);
    let task = tokio::spawn(async move { drive.turn("call the issue".to_string()).await });

    assert!(
        within(handle.wait_for_calls(1, DEADLOCK)).await,
        "call never reached the fake server"
    );
    let snapshot = hl.attach().await.unwrap().snapshot;
    let turn_id: TurnId = snapshot.turn.expect("active turn");
    assert_eq!(
        within(hl.interrupt(turn_id)).await.unwrap(),
        mote::contracts::ControlReply::Stopping(turn_id)
    );
    let result = within(task).await.expect("turn task panicked");
    assert!(
        matches!(result, Err(Fault::Cancelled)),
        "cancelled turn result: {result:?}"
    );
    within(hl.shutdown()).await;
    handle.release_calls();

    let records = session_records(&fx.store_root, "s1.jsonl");
    let outcome = outcome_of(&records, "c1");
    assert_eq!(outcome["status"], json!("unresolved"));
    assert_eq!(
        outcome["content"],
        json!(
            "outcome unknown: mcp tool srv__get_issue was cancelled after its request was sent; the server may still have carried it out"
        )
    );
    model.check_exhausted();
    fake_task.abort();
}

const WORKFLOW_PLUGIN: &str = r#"return { setup = function()
    mote.tools.register("workflow", function(_call)
        local child = mote.tools.call("srv__get_issue", { id = 7 })
        return "child=" .. tostring(child.status) .. ":" .. (child.content or "")
    end, { type = "object", title = "WorkflowTool" })
end }"#;

// ---------------------------------------------------------------------------
// 8c. Cancellation of an MCP call made by a Lua workflow: the workflow's
//     call settles with the server's unknown outcome, the turn ends.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn cancelled_workflow_mcp_call_keeps_its_own_unknown_outcome() {
    let fx = Fixture::new();
    fx.write("plugins/workflow.lua", WORKFLOW_PLUGIN);
    let init = fx.write("plugins/init.lua", r#"return { "./workflow.lua" }"#);
    let config = fake::FakeMcpServerConfig {
        gate_calls: true,
        ..fake::FakeMcpServerConfig::default()
    };
    let (options, handle, fake_task) = within(mcp_options(config)).await;
    let model = QueueModel::new();
    model.reply("", vec![call("w1", "workflow", &json!({}))]);

    let hl = fx.headless(model.clone(), Some(init), options);
    within(hl.create("s1")).await.unwrap();
    let drive = Arc::clone(&hl);
    let task = tokio::spawn(async move { drive.turn("run the workflow".to_string()).await });

    assert!(
        within(handle.wait_for_calls(1, DEADLOCK)).await,
        "workflow call never reached the fake server"
    );
    let snapshot = hl.attach().await.unwrap().snapshot;
    let turn_id: TurnId = snapshot.turn.expect("active turn");
    assert_eq!(
        within(hl.interrupt(turn_id)).await.unwrap(),
        mote::contracts::ControlReply::Stopping(turn_id)
    );
    let result = within(task).await.expect("turn task panicked");
    assert!(
        matches!(result, Err(Fault::Cancelled)),
        "cancelled turn result: {result:?}"
    );
    handle.release_calls();
    model.reply("understood", vec![]);
    turn_ok(&hl, "what happened?").await;
    let request = request_joined(model.requests().last().unwrap());
    assert!(
        request.contains("w1:Unresolved:")
            && request.contains("Nested calls that ran: srv__get_issue unresolved.")
            && request.contains("may have taken effect"),
        "{request}"
    );
    within(hl.shutdown()).await;
    fake_task.abort();

    let records = session_records(&fx.store_root, "s1.jsonl");
    assert_eq!(outcome_of(&records, "w1")["status"], json!("unresolved"));
    let children = children_of(&records, "w1");
    let child = children
        .as_array()
        .and_then(|children| children.first())
        .expect("workflow child recorded");
    assert_eq!(child["status"], json!("unresolved"), "{children}");
}

// ---------------------------------------------------------------------------
// 8. Cancellation with a gated MCP child: the child's outcome is unknown,
//    so the parent's is too, and the model is told (recorded by the
//    session from tracked reports before the save).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn cancellation_gated_child_leaves_parent_unresolved() {
    let fx = Fixture::new();
    let config = fake::FakeMcpServerConfig {
        gate_calls: true,
        ..fake::FakeMcpServerConfig::default()
    };
    let (options, handle, fake_task) = within(mcp_options(config)).await;
    let model = QueueModel::new();
    model.reply(
        "",
        vec![call(
            "c1",
            "codemode",
            &json!({ "code": "const r = await tools.srv__get_issue({id: 7}); return 'got:' + r.status;" }),
        )],
    );

    let hl = fx.headless(model.clone(), None, options);
    within(hl.create("s1")).await.unwrap();
    let drive = Arc::clone(&hl);
    let task = tokio::spawn(async move { drive.turn("call the issue".to_string()).await });

    // Barrier: the child has reached the (gated) server.
    assert!(
        within(handle.wait_for_calls(1, DEADLOCK)).await,
        "child never reached the fake server"
    );
    let snapshot = hl.attach().await.unwrap().snapshot;
    let turn_id: TurnId = snapshot.turn.expect("active turn");
    assert_eq!(
        within(hl.interrupt(turn_id)).await.unwrap(),
        mote::contracts::ControlReply::Stopping(turn_id)
    );
    let result = within(task).await.expect("turn task panicked");
    assert!(
        matches!(result, Err(Fault::Cancelled)),
        "cancelled turn result: {result:?}"
    );
    handle.release_calls();
    model.reply("understood", vec![]);
    turn_ok(&hl, "what happened?").await;
    let request = request_joined(model.requests().last().unwrap());
    assert!(
        request.contains(
            "c1:Unresolved:cancelled\n\nNested calls that ran: srv__get_issue unresolved. \
             The outcome of an unresolved call is unknown: it may have taken effect."
        ),
        "{request}"
    );
    within(hl.shutdown()).await;

    let records = session_records(&fx.store_root, "s1.jsonl");
    assert_eq!(outcome_of(&records, "c1")["status"], json!("unresolved"));
    // The child was sent before the cancel, so it is not reported as
    // cancelled: the server was told to stop and never answered within
    // the grace period, so its outcome is unknown.
    assert_eq!(
        children_of(&records, "c1"),
        json!([
            {"id": "c1:1", "name": "srv__get_issue", "parent": "c1", "status": "unresolved"},
        ])
    );
    model.check_exhausted();
    fake_task.abort();
}

// ---------------------------------------------------------------------------
// 9. A script cancelled after a nested call finished: that call is named,
//    and nothing is left unknown, so the parent stays cancelled.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn cancelled_script_names_the_calls_that_finished() {
    let (fx, _init) = guard_fixture();
    let model = QueueModel::new();
    model.reply(
        "",
        vec![call(
            "c1",
            "codemode",
            &json!({ "code": "await tools.read({path:'README.md'}); for (;;) {}" }),
        )],
    );

    let hl = fx.headless(model.clone(), None, ToolOptions::default());
    within(hl.create("s1")).await.unwrap();
    let mut attached = hl.attach().await.unwrap();
    let drive = Arc::clone(&hl);
    let task = tokio::spawn(async move { drive.turn("read and spin".to_string()).await });

    // Barrier: the session knows that the read finished.
    within(async {
        loop {
            let event = attached.source.recv().await.expect("live events ended");
            if !settled_children(&[event]).is_empty() {
                break;
            }
        }
    })
    .await;
    let turn_id: TurnId = hl
        .attach()
        .await
        .unwrap()
        .snapshot
        .turn
        .expect("active turn");
    within(hl.interrupt(turn_id)).await.unwrap();
    let result = within(task).await.expect("turn task panicked");
    assert!(
        matches!(result, Err(Fault::Cancelled)),
        "cancelled turn result: {result:?}"
    );

    model.reply("understood", vec![]);
    turn_ok(&hl, "what happened?").await;
    let request = request_joined(model.requests().last().unwrap());
    assert!(
        request.contains("c1:Cancelled:cancelled\n\nNested calls that ran: read succeeded."),
        "{request}"
    );
    model.check_exhausted();
    within(hl.shutdown()).await;
}

// ---------------------------------------------------------------------------
// 12. Fake observation waits: an event is seen whether it lands before
//     the wait starts or while the wait is pending, and a wait whose
//     event never comes returns false. The fake answers lines in order,
//     so a ping answered after a line proves the line was handled.
// ---------------------------------------------------------------------------

/// The fake over a raw duplex, so each request and notification is
/// written by the test in the order the test chooses.
struct RawFake {
    handle: fake::FakeMcpHandle,
    writer: tokio::io::WriteHalf<tokio::io::DuplexStream>,
    replies: tokio::io::Lines<tokio::io::BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>>,
    task: tokio::task::JoinHandle<()>,
}

impl RawFake {
    fn start(config: fake::FakeMcpServerConfig) -> RawFake {
        use tokio::io::{AsyncBufReadExt as _, BufReader};

        let (client_end, fake_end) = fake::FakeMcpServer::duplex_pair();
        let (server, handle) = fake::FakeMcpServer::new(config);
        let (fake_read, fake_write) = tokio::io::split(fake_end);
        let task = tokio::spawn(server.run(fake_read, fake_write));
        let (client_read, writer) = tokio::io::split(client_end);
        RawFake {
            handle,
            writer,
            replies: BufReader::new(client_read).lines(),
            task,
        }
    }

    async fn send(&mut self, message: Value) {
        use tokio::io::AsyncWriteExt as _;

        let line = format!("{message}\n");
        self.writer.write_all(line.as_bytes()).await.unwrap();
    }

    async fn call(&mut self, id: u64, name: &str, arguments: Value) {
        self.send(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": {"name": name, "arguments": arguments},
        }))
        .await;
    }

    async fn cancel(&mut self, request_id: u64) {
        self.send(json!({
            "jsonrpc": "2.0",
            "method": "notifications/cancelled",
            "params": {"requestId": request_id},
        }))
        .await;
    }

    /// Returns once the fake has handled every line sent before this.
    async fn barrier(&mut self) {
        self.send(json!({"jsonrpc": "2.0", "id": "barrier", "method": "ping"}))
            .await;
        loop {
            let line = within(self.replies.next_line())
                .await
                .unwrap()
                .expect("fake server closed its reply stream");
            let reply: Value = serde_json::from_str(&line).unwrap();
            if reply["id"] == json!("barrier") {
                return;
            }
        }
    }
}

/// Polls `future` once and reports whether it is still pending.
async fn pending_after_one_poll<F: Future>(mut future: std::pin::Pin<&mut F>) -> bool {
    std::future::poll_fn(|cx| std::task::Poll::Ready(future.as_mut().poll(cx).is_pending())).await
}

#[tokio::test]
async fn call_recorded_before_wait_is_seen() {
    let mut fake = RawFake::start(fake::FakeMcpServerConfig::default());
    fake.call(1, "get_issue", json!({"id": 3})).await;
    fake.barrier().await;

    assert!(within(fake.handle.wait_for_calls(1, DEADLOCK)).await);
    assert_eq!(fake.handle.calls()[0]["name"], json!("get_issue"));
    fake.task.abort();
}

#[tokio::test]
async fn call_recorded_while_wait_is_pending_wakes_it() {
    let mut fake = RawFake::start(fake::FakeMcpServerConfig::default());
    let handle = fake.handle.clone();
    let wait = handle.wait_for_calls(1, DEADLOCK);
    tokio::pin!(wait);
    assert!(
        pending_after_one_poll(wait.as_mut()).await,
        "wait finished before any call was sent"
    );

    fake.call(1, "get_issue", json!({"id": 3})).await;
    assert!(within(wait).await);
    fake.task.abort();
}

#[tokio::test]
async fn cancellation_recorded_before_wait_is_seen() {
    let config = fake::FakeMcpServerConfig {
        gate_calls: true,
        ..fake::FakeMcpServerConfig::default()
    };
    let mut fake = RawFake::start(config);
    fake.call(1, "get_issue", json!({"id": 3})).await;
    fake.cancel(1).await;
    fake.barrier().await;

    assert!(within(fake.handle.wait_for_cancelled(DEADLOCK)).await);
    fake.task.abort();
}

#[tokio::test]
async fn cancellation_arriving_while_wait_is_pending_wakes_it() {
    let config = fake::FakeMcpServerConfig {
        gate_calls: true,
        ..fake::FakeMcpServerConfig::default()
    };
    let mut fake = RawFake::start(config);
    fake.call(1, "get_issue", json!({"id": 3})).await;
    assert!(within(fake.handle.wait_for_calls(1, DEADLOCK)).await);

    let handle = fake.handle.clone();
    let wait = handle.wait_for_cancelled(DEADLOCK);
    tokio::pin!(wait);
    assert!(
        pending_after_one_poll(wait.as_mut()).await,
        "wait finished before any cancellation was sent"
    );

    fake.cancel(1).await;
    assert!(within(wait).await);
    fake.task.abort();
}

#[tokio::test(start_paused = true)]
async fn waits_for_events_that_never_come_return_false() {
    let (_server, handle) = fake::FakeMcpServer::new(fake::FakeMcpServerConfig::default());

    assert!(!handle.wait_for_calls(1, Duration::from_secs(5)).await);
    assert!(!handle.wait_for_cancelled(Duration::from_secs(5)).await);
}
