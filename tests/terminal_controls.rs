//! Phase 3D (preliminary): the persistent headless wires the Phase
//! 3B command registry to genuine life-cycle operations. Offline
//! and deterministic: the model is a strict scripted queue (an
//! unexpected attempt fails the test — command invocation must never
//! consume a model attempt), plugins are real Lua files loaded
//! through a real init, and every wait is bounded by a deadlock
//! guard — no sleeps, no live models.

use crate::jsonl;
use crate::scripted::{Attempt, Gate, QueueModel, Resolver, reply};

use mote::clients::local::PreparedRoute;
use std::{
    future::Future,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use mote::{
    clients::local::{LocalClient, LocalConfig},
    commands::FrontendInvokeOutcome,
    contracts::{
        Call, ControlReply, Event, Fault, InvokeOutcome, Limits, LiveEvent, Model, ModelResolver,
        QueueChange, Reply, Stop, TurnId, Usage,
    },
};
use serde_json::{Value, json};
use tempfile::TempDir;

#[path = "terminal_controls/acceptance.rs"]
mod acceptance;
#[path = "terminal_controls/context.rs"]
mod context;
#[path = "terminal_controls/images.rs"]
mod images;
#[path = "terminal_controls/picker.rs"]
mod picker;
#[path = "terminal_controls/recall.rs"]
mod recall;
#[path = "terminal_controls/rewind.rs"]
mod rewind;
#[path = "terminal_controls/sessions.rs"]
mod sessions;
#[path = "terminal_controls/shell.rs"]
mod shell;

const DEADLOCK: Duration = Duration::from_secs(15);

async fn within<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(DEADLOCK, future)
        .await
        .expect("deadlock guard expired")
}

// ---------------------------------------------------------------------------
// Fixture.
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Fixture.
// ---------------------------------------------------------------------------

/// A reply whose provider counted `input` tokens in and 100 out.
fn reply_using(text: &str, input: u64) -> Reply {
    Reply {
        thinking: String::new(),
        usage: Some(Usage {
            input_tokens: Some(input),
            output_tokens: Some(100),
            ..Usage::default()
        }),
        ..reply(text, Vec::new())
    }
}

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

    fn write(&self, rel: &str, contents: &str) -> PathBuf {
        let path = self.root.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, contents).unwrap();
        path
    }

    fn headless(&self, model: Arc<QueueModel>, init: Option<PathBuf>) -> Arc<LocalClient> {
        let events: Arc<Mutex<Vec<(TurnId, Event)>>> = Arc::new(Mutex::new(Vec::new()));
        let observe = {
            let events = Arc::clone(&events);
            Arc::new(move |turn: TurnId, event: Event| {
                events.lock().unwrap().push((turn, event));
            }) as mote::contracts::Observe
        };
        let headless = LocalClient::new(LocalConfig {
            init: Some(jsonl::init(&self.store_root, init)),
            home: Some(self.home.clone()),
            store_root: self.store_root.clone(),
            directory: self.work.clone(),
            route: Some(PreparedRoute {
                effort: Default::default(),
                model: model as Arc<dyn Model>,
                resolver: Arc::new(Resolver) as Arc<dyn ModelResolver>,
                limits: Limits {
                    window: 100_000,
                    reserve: 1_000,
                    framing: 100,
                },
            }),
            model_alias: None,
            observe,
        });
        Arc::new(headless)
    }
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

async fn turn_ok(headless: &LocalClient, text: &str) {
    within(headless.turn(text.to_string()))
        .await
        .unwrap_or_else(|fault| panic!("turn {text:?} failed: {fault:?}"));
}

fn extension_kinds(records: &[Value]) -> Vec<String> {
    records
        .iter()
        .filter(|record| record["entry"]["kind"] == "extension")
        .map(|record| {
            record["entry"]["entry_kind"]
                .as_str()
                .unwrap_or_default()
                .to_string()
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Real Lua command through the headless: invocation is not a turn.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn lua_command_invokes_without_turn_and_selection_is_exposed() {
    let fx = Fixture::new();
    fx.write(
        "plugins/goaler.lua",
        r#"return { setup = function()
    mote.commands.register("goal", function(call)
        mote.history.record_extension("goal-started", { args = call.arguments })
        return "back"
    end, { description = "set a goal", required_args = 1,
           completions = { "fix", "test" } })
    mote.commands.register({ name = "stash", target = "frontend",
        handler = function(call)
            return { draft = (call.draft or "") .. "+popped" }
        end,
        completions = function(request)
            assert(request.prefix == "po")
            return { "pop", "push", "other" }
        end })
end }"#,
    );
    let init = fx.write("plugins/init.lua", r#"return { "./goaler.lua" }"#);

    let model = QueueModel::new();
    model.reply("noted", vec![]);
    let hl = fx.headless(model.clone(), Some(init));
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, "hello").await;
    assert_eq!(model.requests().len(), 1);

    // Selected definitions: builtins plus the plugin's commands.
    let definitions = hl.command_definitions();
    let goal = hl
        .command_definition("goal")
        .expect("goal definition selected");
    assert!(!goal.builtin, "plugin command is not marked builtin");
    assert_eq!(goal.required_args, 1);
    assert!(
        definitions
            .iter()
            .any(|d| d.name.ends_with("fork") && d.builtin)
    );
    let stash = hl.command_definition("stash").expect("stash selected");
    assert_eq!(stash.target, mote::commands::CommandTarget::Frontend);

    // Missing-required-args and unknown names are vocabulary, not errors.
    assert_eq!(
        within(hl.invoke_command("goal", vec![])).await.unwrap(),
        InvokeOutcome::MissingArgs
    );
    assert_eq!(
        within(hl.invoke_command("no-such-command", vec![]))
            .await
            .unwrap(),
        InvokeOutcome::Unavailable
    );

    // The real Lua handler runs with headless services and appends
    // its extension entry — without submitting a turn or consuming
    // a model attempt.
    assert_eq!(
        within(hl.invoke_command("goal", vec!["ship it".to_string()]))
            .await
            .unwrap(),
        InvokeOutcome::Handled
    );
    assert_eq!(
        model.requests().len(),
        1,
        "invoke consumed no model attempt"
    );
    let records = session_records(&fx.store_root, "s1.jsonl");
    assert_eq!(records.len(), 3, "user, assistant, goal entry: {records:?}");
    assert_eq!(
        records[0]["entry"]["kind"],
        json!("user"),
        "no literal command entry"
    );
    assert_eq!(records[2]["entry"]["entry_kind"], json!("goal-started"));
    assert_eq!(records[2]["entry"]["payload"]["args"], json!(["ship it"]));

    // Frontend command: session invoke refuses, frontend invoke gets
    // the draft and returns its replacement; dynamic completion is
    // prefix-filtered.
    assert_eq!(
        within(hl.invoke_command("stash", vec!["pop".to_string()]))
            .await
            .unwrap(),
        InvokeOutcome::Unavailable
    );
    assert_eq!(
        within(hl.invoke_frontend_command("stash", vec!["pop".to_string()], Some("hello"),))
            .await
            .unwrap(),
        FrontendInvokeOutcome::Handled {
            replacement_draft: Some("hello+popped".to_string())
        }
    );
    assert_eq!(
        within(hl.complete_command_argument("stash", "po", vec![]))
            .await
            .unwrap(),
        vec!["pop".to_string()]
    );
    // Static completions from the goal definition.
    assert_eq!(
        within(hl.complete_command_argument("goal", "f", vec![]))
            .await
            .unwrap(),
        vec!["fix".to_string()]
    );

    model.check_exhausted();
    within(hl.shutdown()).await;
}

// ---------------------------------------------------------------------------
// Genuine built-ins through invoke: fork(pos[,dir]), compact, reload.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn builtin_fork_compact_and_reload_run_genuine_operations() {
    let fx = Fixture::new();
    let model = QueueModel::new();
    model.reply("first-answer", vec![]);
    model.reply("child-answer", vec![]);
    model.reply("SUMMARY-TEXT-42", vec![]); // consumed by compact's direct model
    model.reply("reloaded-answer", vec![]);

    let hl = fx.headless(model.clone(), None);
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, "first question").await;
    assert_eq!(hl.confirmed_through(), 2);

    // Too few arguments is MissingArgs and forks nothing.
    assert_eq!(
        within(hl.invoke_command("fork", vec![])).await.unwrap(),
        InvokeOutcome::MissingArgs
    );
    assert_eq!(hl.session_id().as_deref(), Some("s1"));
    // A non-numeric position is an Invalid fault, not a silent no-op.
    let fault = within(hl.invoke_command("fork", vec!["two".to_string()]))
        .await
        .unwrap_err();
    assert!(format!("{fault:?}").contains("Invalid"), "got {fault:?}");
    assert_eq!(hl.session_id().as_deref(), Some("s1"));

    // fork(pos, dir): genuine fork + switch to the child session in
    // the override directory, through the fresh registry.
    let override_dir = fx.root.path().join("elsewhere");
    std::fs::create_dir_all(&override_dir).unwrap();
    assert_eq!(
        within(hl.invoke_command(
            "fork",
            vec!["2".to_string(), override_dir.to_string_lossy().into_owned()],
        ))
        .await
        .unwrap(),
        InvokeOutcome::Handled
    );
    let child_id = hl.session_id().expect("child session open");
    assert_ne!(child_id, "s1");
    assert_eq!(hl.directory(), override_dir);
    assert_eq!(hl.confirmed_through(), 2);
    let child_records = session_records(&fx.store_root, &format!("{child_id}.jsonl"));
    assert_eq!(
        child_records.len(),
        2,
        "fork through pos 2 only: {child_records:?}"
    );
    assert!(hl.command_definition("fork").unwrap().builtin);

    turn_ok(&hl, "child question").await;

    // compact through invoke runs the genuine manual compaction.
    assert_eq!(
        within(hl.invoke_command("compact", vec![])).await.unwrap(),
        InvokeOutcome::Handled
    );
    let records = session_records(&fx.store_root, &format!("{child_id}.jsonl"));
    assert!(
        extension_kinds(&records)
            .iter()
            .any(|kind| kind == "summary"),
        "summary entry appended by invoke compact: {records:?}"
    );

    // reload through invoke: same session, fresh registry, and the
    // session stays fully usable afterwards.
    assert_eq!(
        within(hl.invoke_command("reload", vec![])).await.unwrap(),
        InvokeOutcome::Handled
    );
    assert_eq!(hl.session_id().as_deref(), Some(child_id.as_str()));
    assert!(hl.command_definition("compact").unwrap().builtin);
    turn_ok(&hl, "after reload").await;

    model.check_exhausted();
    within(hl.shutdown()).await;
}

// ---------------------------------------------------------------------------
// Replacement: a sole plugin takes the fork role; the built-in does
// not run. Conflicts keep the built-in and route diagnostics.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn sole_plugin_replaces_builtin_fork() {
    let fx = Fixture::new();
    fx.write(
        "plugins/forker.lua",
        r#"return { setup = function()
    mote.commands.register({ name = "fork", handler = function(call)
        mote.history.record_extension("forked", { at = call.arguments[1] })
    end })
end }"#,
    );
    let init = fx.write("plugins/init.lua", r#"return { "./forker.lua" }"#);

    let model = QueueModel::new();
    model.reply("noted", vec![]);
    let hl = fx.headless(model.clone(), Some(init));
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, "hello").await;

    let fork = hl.command_definition("fork").expect("fork selected");
    assert!(!fork.builtin, "sole plugin replaces the built-in role");
    assert_eq!(
        within(hl.invoke_command("fork", vec!["1".to_string()]))
            .await
            .unwrap(),
        InvokeOutcome::Handled
    );
    // The plugin handler ran in the current session; no fork/switch.
    assert_eq!(hl.session_id().as_deref(), Some("s1"));
    let records = session_records(&fx.store_root, "s1.jsonl");
    assert_eq!(
        records.len(),
        3,
        "plugin entry appended, nothing forked: {records:?}"
    );
    assert_eq!(records[2]["entry"]["entry_kind"], json!("forked"));
    assert_eq!(records[2]["entry"]["payload"]["at"], json!("1"));

    model.check_exhausted();
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn conflicting_fork_registrations_keep_builtin_and_route_diagnostics() {
    let fx = Fixture::new();
    for file in ["a", "b"] {
        fx.write(
            &format!("plugins/{file}.lua"),
            r#"return { setup = function()
    mote.commands.register({ name = "fork", handler = function(_call) end })
end }"#,
        );
    }
    let init = fx.write("plugins/init.lua", r#"return { "./a.lua", "./b.lua" }"#);

    let model = QueueModel::new();
    model.reply("noted", vec![]);
    let hl = fx.headless(model.clone(), Some(init));
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, "hello").await;

    let fork = hl.command_definition("fork").expect("fork selected");
    assert!(fork.builtin, "conflict retains the built-in");
    assert_eq!(hl.command_conflicts().len(), 1);
    let routed = hl
        .command_diagnostics()
        .iter()
        .any(|message| message.contains("/fork"));
    assert!(
        routed,
        "registry diagnostics exposed: {:?}",
        hl.command_diagnostics()
    );
    let in_diagnostics = hl
        .diagnostics()
        .iter()
        .any(|diagnostic| diagnostic.message.contains("/fork"));
    assert!(
        in_diagnostics,
        "registry diagnostics routed into diagnostics()"
    );

    // Invoking fork runs the genuine built-in: session switches.
    assert_eq!(
        within(hl.invoke_command("fork", vec!["2".to_string()]))
            .await
            .unwrap(),
        InvokeOutcome::Handled
    );
    assert_ne!(hl.session_id().as_deref(), Some("s1"));

    model.check_exhausted();
    within(hl.shutdown()).await;
}

// ---------------------------------------------------------------------------
// No stale registry after shutdown; fresh registry on switch.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn shutdown_clears_registry_and_switch_installs_fresh_one() {
    let fx = Fixture::new();
    fx.write(
        "plugins/goaler.lua",
        r#"return { setup = function()
    mote.commands.register("goal", function(_call)
        mote.history.record_extension("goal-started", {})
    end)
end }"#,
    );
    let init = fx.write("plugins/init.lua", r#"return { "./goaler.lua" }"#);

    let model = QueueModel::new();
    let hl = fx.headless(model.clone(), Some(init));
    within(hl.create("s1")).await.unwrap();
    assert!(hl.command_definition("goal").is_some());

    // Switch: resume enters a fresh VM + session with a fresh registry.
    within(hl.create("s2")).await.unwrap();
    assert_eq!(hl.session_id().as_deref(), Some("s2"));
    assert!(
        hl.command_definition("goal").is_some(),
        "fresh registry after switch"
    );
    assert_eq!(
        within(hl.invoke_command("goal", vec![])).await.unwrap(),
        InvokeOutcome::Handled
    );
    let records = session_records(&fx.store_root, "s2.jsonl");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["entry"]["entry_kind"], json!("goal-started"));

    // Shutdown: no stale definitions or dispatch survive.
    within(hl.shutdown()).await;
    assert!(hl.command_definitions().is_empty());
    assert!(hl.command_definition("goal").is_none());
    assert_eq!(
        within(hl.invoke_command("goal", vec![])).await.unwrap(),
        InvokeOutcome::Unavailable
    );
    assert_eq!(
        within(hl.invoke_frontend_command("goal", vec![], None))
            .await
            .unwrap(),
        FrontendInvokeOutcome::Unavailable
    );
    assert!(
        within(hl.complete_command_argument("goal", "", vec![]))
            .await
            .unwrap()
            .is_empty()
    );

    model.check_exhausted();
}

// ---------------------------------------------------------------------------
// SessionPort over the persistent headless: acknowledged prompt,
// driven turns, interruption, paused follow-ups.
// ---------------------------------------------------------------------------

async fn wait_idle(hl: &LocalClient) {
    within(async {
        loop {
            if !hl.is_busy() {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
}

async fn wait_through(hl: &LocalClient, expected: u64) {
    use mote::clients::port::SessionPort as _;
    within(async {
        loop {
            let attached = hl.attach().await.expect("attach during wait");
            if attached.snapshot.through >= expected {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
}

#[tokio::test]
async fn port_prompt_acknowledges_on_acceptance_and_drives_to_completion() {
    use mote::clients::port::SessionPort as _;
    let fx = Fixture::new();
    let gate = Gate::new();
    let model = QueueModel::new();
    model.reply_held("port-answer", &gate);
    let hl = fx.headless(model.clone(), None);
    within(hl.create("s1")).await.unwrap();

    // Subscribe before prompting, as a terminal client would.
    let mut attached = within(hl.attach()).await.unwrap();
    assert_eq!(attached.snapshot.phase, mote::contracts::Phase::Idle);

    // The acknowledgement returns with the accepted turn while the
    // model attempt is still gated; the driver owns the turn.
    let reply = within(hl.prompt("hello port".to_string().into()))
        .await
        .unwrap();
    let turn = match reply {
        ControlReply::Started(turn) => turn,
        other => panic!("expected Started, got {other:?}"),
    };
    within(async {
        while model.requests().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert!(hl.is_busy(), "driver is holding the turn");

    // Registry reads stay available during the turn.
    let definitions = within(mote::clients::port::SessionPort::command_definitions(&*hl))
        .await
        .unwrap();
    assert!(
        definitions
            .iter()
            .any(|d| d.name.ends_with("fork") && d.builtin)
    );
    // A busy prompt is rejected, not queued.
    assert!(matches!(
        within(hl.prompt("while busy".to_string().into())).await,
        Err(Fault::Busy)
    ));

    gate.release();
    within(async {
        loop {
            match attached.source.recv().await {
                Some(LiveEvent::Completed {
                    turn: completed, ..
                }) if completed == turn => break,
                Some(_) => continue,
                None => panic!("live source closed before Completed"),
            }
        }
    })
    .await;
    wait_idle(&hl).await;

    let records = session_records(&fx.store_root, "s1.jsonl");
    assert_eq!(records.len(), 2);
    assert_eq!(records[1]["entry"]["reply"]["text"], "port-answer");
    model.check_exhausted();
}

#[tokio::test]
async fn port_interrupt_pauses_followups_and_resume_drives_the_next() {
    use mote::clients::port::SessionPort as _;
    let fx = Fixture::new();
    let model = QueueModel::new();
    model.never_answer();
    model.reply("second-answer", vec![]);
    let hl = fx.headless(model.clone(), None);
    within(hl.create("s1")).await.unwrap();

    let turn = match within(hl.prompt("question one".to_string().into()))
        .await
        .unwrap()
    {
        ControlReply::Started(turn) => turn,
        other => panic!("expected Started, got {other:?}"),
    };
    assert_eq!(
        within(hl.followup("queued A".to_string().into()))
            .await
            .unwrap(),
        ControlReply::QueuedForLater
    );
    assert_eq!(
        within(hl.followup("queued B".to_string().into()))
            .await
            .unwrap(),
        ControlReply::QueuedForLater
    );
    // Steering an unknown turn is an honest error, not a silent drop.
    assert!(
        within(hl.steer(turn + 10_000, "correction".to_string().into()))
            .await
            .is_err()
    );

    // Interrupt only once the model has been asked: a turn stopped earlier
    // would leave its scripted reply for the next one.
    within(async {
        while model.requests().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert_eq!(
        within(hl.interrupt(turn)).await.unwrap(),
        ControlReply::Stopping(turn)
    );
    // Cancellation ends the turn without an answer.
    wait_idle(&hl).await;

    // Only the accepted user entry was saved; follow-ups are paused.
    let records = session_records(&fx.store_root, "s1.jsonl");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["entry"]["text"], "question one");

    // Removing the second paused follow-up returns its text.
    assert_eq!(
        within(hl.change_queue(QueueChange::Take {
            ids: vec![hl.queue()[1].id]
        }))
        .await
        .unwrap(),
        ["queued B"]
    );

    within(hl.resume_followups()).await.unwrap();
    wait_through(&hl, 3).await;
    wait_idle(&hl).await;

    let records = session_records(&fx.store_root, "s1.jsonl");
    assert_eq!(records.len(), 3);
    assert_eq!(records[1]["entry"]["text"], "queued A");
    assert_eq!(records[2]["entry"]["reply"]["text"], "second-answer");
    model.check_exhausted();
}

/// Session `s1` with a finished turn, then a stopped one, which holds the
/// follow-up queued during it.
async fn session_with_held_follow_up(fx: &Fixture, model: &Arc<QueueModel>) -> Arc<LocalClient> {
    use mote::clients::port::SessionPort as _;
    model.reply("first-answer", vec![]);
    model.never_answer();
    let hl = fx.headless(model.clone(), None);
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, "first question").await;

    let turn = match within(hl.prompt("question".to_string().into()))
        .await
        .unwrap()
    {
        ControlReply::Started(turn) => turn,
        other => panic!("expected Started, got {other:?}"),
    };
    within(hl.followup("waiting words".to_string().into()))
        .await
        .unwrap();
    // Stopped any earlier, the turn would leave its reply for the next one.
    within(async {
        while model.requests().len() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await;
    within(hl.interrupt(turn)).await.unwrap();
    wait_idle(&hl).await;
    assert!(hl.queue()[0].is_held(), "{:?}", hl.queue());
    hl
}

/// `command` is refused for the one queued message, which stays held. After
/// removing it, the command works.
async fn refused_until_the_queue_is_empty(hl: &LocalClient, command: &str, arguments: &[&str]) {
    use mote::clients::port::SessionPort as _;
    let arguments: Vec<String> = arguments.iter().map(ToString::to_string).collect();
    let waiting = hl.queue();
    let sessions = within(hl.list()).await.unwrap();

    let fault = within(hl.invoke_command(command, arguments.clone()))
        .await
        .unwrap_err();
    assert_eq!(
        fault,
        Fault::Invalid(
            "1 queued message would be lost · /resume-followups runs, /remove-followup drops"
                .to_string()
        )
    );
    assert_eq!(hl.queue(), waiting, "still queued and still paused");
    assert_eq!(hl.session_id().as_deref(), Some("s1"));
    assert_eq!(within(hl.list()).await.unwrap(), sessions);

    within(hl.change_queue(QueueChange::Take {
        ids: vec![waiting[0].id],
    }))
    .await
    .unwrap();
    assert_eq!(
        within(hl.invoke_command(command, arguments)).await.unwrap(),
        InvokeOutcome::Handled
    );
}

/// A reload opens the session again with an empty queue, so it is refused
/// while a message waits there.
#[tokio::test]
async fn a_reload_is_refused_while_a_follow_up_waits() {
    let fx = Fixture::new();
    let model = QueueModel::new();
    let hl = session_with_held_follow_up(&fx, &model).await;
    refused_until_the_queue_is_empty(&hl, "reload", &[]).await;
    model.check_exhausted();
    within(hl.shutdown()).await;
}

/// A fork goes on in a new session, whose queue is empty. A refused one leaves
/// no new session behind.
#[tokio::test]
async fn a_fork_is_refused_while_a_follow_up_waits() {
    let fx = Fixture::new();
    let model = QueueModel::new();
    let hl = session_with_held_follow_up(&fx, &model).await;
    refused_until_the_queue_is_empty(&hl, "fork", &["2"]).await;
    assert_ne!(hl.session_id().as_deref(), Some("s1"));
    assert_eq!(within(hl.list()).await.unwrap().len(), 2);
    model.check_exhausted();
    within(hl.shutdown()).await;
}

/// A failed turn holds queued follow-ups as an interrupt does: nothing starts
/// by itself, a new follow-up joins the held queue, and resuming runs it in
/// order.
#[tokio::test]
async fn port_failed_turn_holds_followups_until_resume() {
    use mote::clients::port::SessionPort as _;
    let fx = Fixture::new();
    let model = QueueModel::new();
    let gate = Gate::new();
    model.attempt_with(Attempt::fail(Stop::Failed).hold(&gate));
    model.reply("second-answer", vec![]);
    model.reply("third-answer", vec![]);
    model.reply("fourth-answer", vec![]);
    let hl = fx.headless(model.clone(), None);
    within(hl.create("s1")).await.unwrap();

    assert!(matches!(
        within(hl.prompt("question one".to_string().into()))
            .await
            .unwrap(),
        ControlReply::Started(_)
    ));
    // The failing attempt is gated, so the follow-up is queued while the
    // turn is still running.
    assert_eq!(
        within(hl.followup("queued A".to_string().into()))
            .await
            .unwrap(),
        ControlReply::QueuedForLater
    );
    gate.release();
    wait_idle(&hl).await;
    assert_eq!(model.requests().len(), 1, "only the failed attempt ran");

    // A later turn that completes must not start the held follow-up.
    assert!(matches!(
        within(hl.prompt("question two".to_string().into()))
            .await
            .unwrap(),
        ControlReply::Started(_)
    ));
    wait_idle(&hl).await;
    assert_eq!(
        model.requests().len(),
        2,
        "the held follow-up did not start after a later turn"
    );

    assert_eq!(
        within(hl.followup("queued B".to_string().into()))
            .await
            .unwrap(),
        ControlReply::QueuedForLater
    );
    within(hl.resume_followups()).await.unwrap();
    within(async {
        while model.requests().len() < 4 {
            tokio::task::yield_now().await;
        }
    })
    .await;
    wait_idle(&hl).await;
    let records = session_records(&fx.store_root, "s1.jsonl");
    let users: Vec<&str> = records
        .iter()
        .filter_map(|r| r["entry"]["text"].as_str())
        .filter(|text| !text.ends_with("-answer"))
        .collect();
    assert_eq!(
        users,
        ["question one", "question two", "queued A", "queued B"],
        "the held follow-ups run in order only after resume"
    );
    model.check_exhausted();
}

/// Two interrupts that both end turn 1 of session A (A is reopened after a
/// switch away, so its turn numbering starts again) each return their own
/// steering. The frontend gets both back, from the snapshot after each one.
#[tokio::test]
async fn port_undelivered_steering_returns_for_each_interrupt_across_session_switch() {
    use mote::clients::port::SessionPort as _;
    use mote::clients::tui::TerminalCore;
    let fx = Fixture::new();
    let model = QueueModel::new();
    model.never_answer();
    model.never_answer();
    let hl = fx.headless(model.clone(), None);
    within(hl.create("A")).await.unwrap();
    let mut core = TerminalCore::new(60, 12);

    let first = match within(hl.prompt("one".to_string().into())).await.unwrap() {
        ControlReply::Started(turn) => turn,
        other => panic!("expected Started, got {other:?}"),
    };
    assert_eq!(
        within(hl.steer(first, "steer-A".to_string().into()))
            .await
            .unwrap(),
        ControlReply::Queued(first)
    );
    // The model is asked first, or the turn would leave its reply behind.
    within(async {
        while model.requests().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert_eq!(
        within(hl.interrupt(first)).await.unwrap(),
        ControlReply::Stopping(first)
    );
    wait_idle(&hl).await;
    let snapshot = within(hl.attach()).await.unwrap().snapshot;
    core.on_attached(snapshot);
    assert_eq!(core.draft(), "steer-A");

    within(hl.create("B")).await.unwrap();
    let snapshot = within(hl.attach()).await.unwrap().snapshot;
    core.on_attached(snapshot);
    within(hl.resume("A")).await.unwrap();
    let snapshot = within(hl.attach()).await.unwrap().snapshot;
    core.on_attached(snapshot);

    let second = match within(hl.prompt("two".to_string().into())).await.unwrap() {
        ControlReply::Started(turn) => turn,
        other => panic!("expected Started, got {other:?}"),
    };
    assert_eq!(second, first, "a reopened session numbers its turns again");
    assert_eq!(
        within(hl.steer(second, "steer-A2".to_string().into()))
            .await
            .unwrap(),
        ControlReply::Queued(second)
    );
    // The model is asked first, or the turn would leave its reply behind.
    within(async {
        while model.requests().len() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert_eq!(
        within(hl.interrupt(second)).await.unwrap(),
        ControlReply::Stopping(second)
    );
    wait_idle(&hl).await;
    let snapshot = within(hl.attach()).await.unwrap().snapshot;
    core.on_attached(snapshot);
    assert_eq!(
        core.draft(),
        "steer-A2\nsteer-A",
        "the second interrupt's steering comes back too"
    );
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn port_ui_command_replaces_draft_and_errors_preserve_it() {
    use mote::clients::port::SessionPort as _;
    let fx = Fixture::new();
    fx.write(
        "plugins/front.lua",
        r#"return { setup = function()
    mote.commands.register("goal", function(call)
        return "back"
    end, { required_args = 1 })
    mote.commands.register({ name = "stash", target = "frontend",
        handler = function(call)
            return { draft = (call.draft or "") .. "+popped" }
        end,
        completions = function(request)
            return { "pop", "push", "other" }
        end })
end }"#,
    );
    let init = fx.write("plugins/init.lua", r#"return { "./front.lua" }"#);

    // Empty model queue: any model attempt panics, proving no turn ran.
    let model = QueueModel::new();
    let hl = fx.headless(model.clone(), Some(init));
    within(hl.create("s1")).await.unwrap();

    assert_eq!(
        within(hl.ui_command("stash", vec![], "draft".to_string()))
            .await
            .unwrap(),
        Some("draft+popped".to_string())
    );
    // Missing arguments and unknown names error so the terminal
    // restores/keeps the submitted draft.
    assert!(
        within(hl.ui_command("goal", vec![], "draft".to_string()))
            .await
            .is_err()
    );
    assert!(
        within(hl.ui_command("nope", vec![], "draft".to_string()))
            .await
            .is_err()
    );
    // Dynamic completion through the port, prefix-filtered.
    let completions = within(hl.complete_argument("stash", "po", vec![]))
        .await
        .unwrap();
    assert_eq!(completions, vec!["pop".to_string()]);
    model.check_exhausted();
}

#[tokio::test]
async fn headless_turn_drives_followup_queued_via_port_during_turn() {
    use mote::clients::port::SessionPort as _;
    let fx = Fixture::new();
    let gate = Gate::new();
    let model = QueueModel::new();
    model.reply_held("first-answer", &gate);
    model.reply("second-answer", vec![]);
    let hl = fx.headless(model.clone(), None);
    within(hl.create("s1")).await.unwrap();

    // `turn()` drives the first turn; the follow-up arrives
    // concurrently through the terminal port on the same session.
    let turn_hl = Arc::clone(&hl);
    let driven = tokio::spawn(async move { turn_hl.turn("first question".to_string()).await });
    within(async {
        while model.requests().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert!(hl.is_busy());
    assert_eq!(
        within(hl.followup("second question".to_string().into()))
            .await
            .unwrap(),
        ControlReply::QueuedForLater
    );

    gate.release();
    // Without driven follow-ups in `turn()`, the accepted second
    // turn would never run and this await would deadlock-guard out.
    within(driven)
        .await
        .expect("driven turn task panicked")
        .unwrap();
    wait_idle(&hl).await;

    let records = session_records(&fx.store_root, "s1.jsonl");
    assert_eq!(records.len(), 4, "{records:?}");
    assert_eq!(records[0]["entry"]["text"], "first question");
    assert_eq!(records[1]["entry"]["reply"]["text"], "first-answer");
    assert_eq!(records[2]["entry"]["text"], "second question");
    assert_eq!(records[3]["entry"]["reply"]["text"], "second-answer");
    model.check_exhausted();
}

#[tokio::test]
async fn shutdown_cancels_gated_turn_and_starts_no_followup() {
    use mote::clients::port::SessionPort as _;

    let fx = Fixture::new();
    // Only cancellation can end this turn. The follow-up has no answer, so
    // asking for one would fail the test.
    let model = QueueModel::new();
    model.never_answer();
    let hl = fx.headless(model.clone(), None);
    within(hl.create("s1")).await.unwrap();

    let turn = match within(hl.prompt("gated question".to_string().into()))
        .await
        .unwrap()
    {
        ControlReply::Started(turn) => turn,
        other => panic!("expected Started, got {other:?}"),
    };
    let _ = turn;
    within(async {
        while model.requests().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert!(hl.is_busy(), "gated turn is active");
    assert_eq!(
        within(hl.followup("queued later".to_string().into()))
            .await
            .unwrap(),
        ControlReply::QueuedForLater
    );

    // Bounded by the deadlock guard: shutdown must cancel the
    // gated turn rather than wait for it to complete.
    within(hl.shutdown()).await;

    // Only the accepted user entry was saved; the queued
    // follow-up was never started.
    let records = session_records(&fx.store_root, "s1.jsonl");
    assert_eq!(records.len(), 1, "only the user entry: {records:?}");
    assert_eq!(records[0]["entry"]["text"], "gated question");
    assert_eq!(model.requests().len(), 1, "no follow-up attempt");
}

/// Minimal custom store (one JSONL file per session) whose append
/// fails at `FAIL_POS`, for the failing-idle-save test below.
const FAILING_STORE_LUA: &str = r#"
local FAIL_POS = 3
local sessions = {}
local current = nil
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
local function create_session(id, directory)
    local handle = mote.store.io.create_exclusive(id .. ".jsonl")
    local header = mote.json.encode({ mote_header = 1, id = id, directory = directory }) .. "\n"
    if mote.store.io.append(handle, 0, header) ~= #header then error("short header write") end
    current = { id = id, handle = handle, directory = directory, parent = nil,
        forked_through = nil, confirmed = 0, file_len = #header, records = {} }
    sessions[id] = current
    return descriptor(current)
end
local function open_session(id)
    current = sessions[id]
    return { descriptor = descriptor(current) }
end
local function list_sessions()
    local out = mote.json.array()
    for _, s in pairs(sessions) do out[#out + 1] = descriptor(s) end
    return out
end
local function read_range(id, first, last)
    local sess = sessions[id]
    local out = mote.json.array()
    for _, rec in ipairs(sess.records) do
        if rec.pos >= first and rec.pos <= last then out[#out + 1] = normalize(rec) end
    end
    local nxt = nil
    if last < sess.confirmed then nxt = last + 1 end
    return { records = out, next = nxt }
end
local function append_record(record)
    local sess = current
    local pos = record.pos
    if pos == FAIL_POS then error("simulated save failure at pos " .. tostring(pos)) end
    local line = mote.json.encode(normalize(record)) .. "\n"
    local next_len = sess.file_len + #line
    if mote.store.io.append(sess.handle, sess.file_len, line) ~= next_len then error("short write") end
    sess.file_len = next_len
    sess.records[#sess.records + 1] = normalize(record)
    sess.confirmed = pos
    return pos
end
local function fork_session(req)
    error("fork unsupported in failing test store")
end
return { setup = function(_opts)
    mote.store.register({
        list = list_sessions, create = create_session, open = open_session,
        read = read_range, fork = fork_session, append = append_record,
    })
end }
"#;

#[tokio::test]
async fn command_with_failing_idle_save_reports_save_fault() {
    let fx = Fixture::new();
    fx.write("plugins/failstore.lua", FAILING_STORE_LUA);
    fx.write(
        "plugins/goaler.lua",
        r#"return { setup = function()
    mote.commands.register("goal", function(call)
        mote.history.record_extension("goal-started", { args = call.arguments })
        return "back"
    end)
end }"#,
    );
    let init = fx.write(
        "plugins/init.lua",
        r#"return { "./failstore.lua", "./goaler.lua" }"#,
    );

    let model = QueueModel::new();
    model.reply("noted", vec![]);
    let hl = fx.headless(model.clone(), Some(init));
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, "hello").await;

    // The handler appends at pos 3, where the store fails: the
    // entry is accepted synchronously but never confirms, so
    // invocation must surface the save fault (and retire the
    // session) instead of reporting success.
    let outcome = within(hl.invoke_command("goal", vec!["ship it".to_string()])).await;
    assert!(
        matches!(outcome, Err(Fault::Save(_))),
        "failing idle save propagates: {outcome:?}"
    );
    assert!(
        hl.session_id().is_none(),
        "session retired after save fault"
    );
    let records = session_records(&fx.store_root, "s1.jsonl");
    assert_eq!(records.len(), 2, "user + assistant only: {records:?}");
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn concurrent_command_invocations_each_settle_their_own_append() {
    let fx = Fixture::new();
    fx.write(
        "plugins/pair.lua",
        r#"return { setup = function()
    mote.commands.register("ga", function(call)
        mote.history.record_extension("ga-done", {})
        return "a"
    end)
    mote.commands.register("gb", function(call)
        mote.history.record_extension("gb-done", {})
        return "b"
    end)
end }"#,
    );
    let init = fx.write("plugins/init.lua", r#"return { "./pair.lua" }"#);

    let model = QueueModel::new();
    model.reply("noted", vec![]);
    let hl = fx.headless(model.clone(), Some(init));
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, "hello").await;

    // Both invocations run interleaved on this task; whichever
    // order their callbacks complete in, each invocation must
    // settle exactly its own append before reporting success.
    let (a, b) = tokio::join!(
        within(hl.invoke_command("ga", vec![])),
        within(hl.invoke_command("gb", vec![])),
    );
    assert_eq!(a.unwrap(), InvokeOutcome::Handled);
    assert_eq!(b.unwrap(), InvokeOutcome::Handled);

    let records = session_records(&fx.store_root, "s1.jsonl");
    assert_eq!(records.len(), 4, "user, assistant, ga, gb: {records:?}");
    let mut kinds: Vec<&str> = records
        .iter()
        .filter(|record| record["entry"]["kind"] == "extension")
        .map(|record| record["entry"]["entry_kind"].as_str().unwrap())
        .collect();
    kinds.sort();
    assert_eq!(kinds, vec!["ga-done", "gb-done"]);
    model.check_exhausted();
    within(hl.shutdown()).await;
}

/// `retry` asks again for an unanswered turn, in a later process too. It adds
/// no user message and runs no finished tool again.
#[tokio::test]
async fn retry_reuses_the_saved_turn_and_refuses_an_answered_one() {
    let fx = Fixture::new();
    let model = QueueModel::new();
    let write = Call {
        id: "c1".to_string(),
        name: "write".to_string(),
        args: json!({ "path": "out.txt", "content": "one" }).to_string(),
    };
    model.reply("", vec![write]);
    model.fail(Stop::Failed);

    let first = fx.headless(model.clone(), None);
    within(first.create("s1")).await.unwrap();
    assert!(within(first.turn("write it".to_string())).await.is_err());
    within(first.shutdown()).await;
    let written = fx.work.join("out.txt");
    std::fs::write(&written, "changed since").unwrap();

    model.reply("done", vec![]);
    let second = fx.headless(model.clone(), None);
    within(second.resume("s1")).await.unwrap();
    within(second.retry()).await.unwrap();

    assert_eq!(std::fs::read_to_string(&written).unwrap(), "changed since");
    let records = session_records(&fx.store_root, "s1.jsonl");
    let kinds: Vec<&str> = records
        .iter()
        .filter_map(|r| r["entry"]["kind"].as_str())
        .filter(|kind| *kind != "extension")
        .collect();
    assert_eq!(kinds, ["user", "assistant", "tool", "assistant"]);
    assert_eq!(
        within(second.retry()).await,
        Err(Fault::Invalid("nothing to retry".to_string()))
    );
    model.check_exhausted();
}
