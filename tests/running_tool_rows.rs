//! Running tool rows: a native call shows its row above the composer while it
//! runs, in the same header the finished row uses (visual language, "Calls").
//! Scripted model and shell commands that wait on files; offline only.

use crate::jsonl;
use crate::scripted::{QueueModel, Resolver, Scripted};

use mote::headless::PreparedRoute;
use std::{
    future::Future,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use mote::contracts::{Call, Limits, Model, ModelResolver, ResultOf};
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

const DEADLOCK: Duration = Duration::from_secs(20);

struct Fixture {
    root: TempDir,
    model: Scripted,
}

impl Fixture {
    fn new() -> Fixture {
        let root = TempDir::new().unwrap();
        for dir in ["work", "store", "home"] {
            std::fs::create_dir_all(root.path().join(dir)).unwrap();
        }
        Fixture {
            root,
            model: QueueModel::new(),
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    /// A headless session. `plugin` is an init entry list such as
    /// `{ name = '/path/to/plugin.lua' }`.
    async fn open(&self, plugin: Option<&str>) -> Arc<PersistentHeadless> {
        let hl = self.headless(plugin);
        within(hl.create("s1")).await.unwrap();
        hl
    }

    /// The same, with no session open yet.
    fn headless(&self, plugin: Option<&str>) -> Arc<PersistentHeadless> {
        let store_root = self.path("store");
        let init = plugin.map(|entry| {
            let path = self.path("user.lua");
            std::fs::write(&path, format!("return {{ {entry} }}")).unwrap();
            path
        });
        let observe = Arc::new(|_turn: mote::contracts::TurnId, _event: mote::contracts::Event| {})
            as mote::contracts::Observe;
        Arc::new(PersistentHeadless::new(PersistentConfig {
            init: Some(jsonl::init(&store_root, init)),
            home: Some(self.path("home")),
            store_root,
            directory: self.path("work"),
            route: Some(PreparedRoute {
                effort: Default::default(),
                model: Arc::clone(&self.model) as Arc<dyn Model>,
                resolver: Arc::new(Resolver) as Arc<dyn ModelResolver>,
                limits: Limits {
                    window: 100_000,
                    reserve: 1_000,
                    framing: 100,
                },
            }),
            model_alias: None,
            observe,
        }))
    }
}

async fn within<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(DEADLOCK, future)
        .await
        .expect("deadlock guard expired")
}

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

/// The transcript, then the newest live rows: what is on screen.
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

fn count(screen: &str, needle: &str) -> usize {
    screen.matches(needle).count()
}

struct Terminal {
    clock: Arc<ManualClock>,
    typed: Arc<Mutex<Vec<TypedTraceEntry>>>,
    input: SharedQueueInput,
    handle: tokio::task::JoinHandle<ResultOf<()>>,
}

impl Terminal {
    fn start(hl: &Arc<PersistentHeadless>) -> Terminal {
        let manual = Arc::new(ManualClock::new());
        let clock: Arc<dyn Clock> = manual.clone();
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
            clock: manual,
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
                let shown = self.screen();
                if ready(&shown) {
                    return shown;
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

/// Start a turn on another task so the terminal loop can draw it live.
fn turn(hl: &Arc<PersistentHeadless>, text: &str) -> tokio::task::JoinHandle<ResultOf<()>> {
    let hl = Arc::clone(hl);
    let text = text.to_string();
    tokio::spawn(async move { hl.turn(text).await })
}

fn shell(id: &str, command: &str) -> Call {
    Call {
        id: id.to_string(),
        name: "shell".to_string(),
        args: json!({ "command": command }).to_string(),
    }
}

/// A shell command that prints `label` and then waits until `gate` exists.
fn waits_for(label: &str, gate: &str) -> String {
    format!("echo OUT\"\"PUT_{label}; while [ ! -f {gate} ]; do sleep 0.02; done")
}

/// A plugin entry for the Lua file at `path`.
fn lua_entry(path: &std::path::Path) -> String {
    format!(
        "{{ name = {} }}",
        crate::quote::lua_string(path.to_str().unwrap())
    )
}

#[tokio::test]
async fn a_running_native_call_shows_its_row_before_it_finishes() {
    let fixture = Fixture::new();
    let hl = fixture.open(None).await;
    fixture
        .model
        .reply("", vec![shell("s1", &waits_for("SOLO", "go"))]);
    fixture.model.reply("AFTERTOOL", vec![]);
    let terminal = Terminal::start(&hl);
    let running = turn(&hl, "run it");
    let during = terminal
        .wait("the running row", |s| s.contains("· $ "))
        .await;
    assert_eq!(count(&during, "· $ "), 1, "{during}");
    assert!(!during.contains("OUTPUT_SOLO"), "{during}");
    std::fs::write(fixture.path("work/go"), "").unwrap();
    within(running).await.unwrap().unwrap();
    let after = terminal.shows("AFTERTOOL").await;
    assert_eq!(count(&after, "$ "), 1, "{after}");
    assert!(after.contains("OUTPUT_SOLO"), "{after}");
    terminal.stop().await;
    hl.shutdown().await;
}

#[tokio::test]
async fn a_long_running_command_is_one_truncated_row() {
    let fixture = Fixture::new();
    let hl = fixture.open(None).await;
    let padding = "word ".repeat(80);
    let command =
        format!("echo OUT\"\"PUT_LONG; while [ ! -f go ]; do sleep 0.02; done # {padding}");
    fixture.model.reply("", vec![shell("s1", &command)]);
    fixture.model.reply("AFTERTOOL", vec![]);
    let terminal = Terminal::start(&hl);
    let running = turn(&hl, "run long");
    let during = terminal
        .wait("the running row", |s| s.contains("· $ "))
        .await;
    let rows: Vec<&str> = during
        .lines()
        .filter(|line| line.contains("· $ "))
        .collect();
    assert_eq!(rows.len(), 1, "{during}");
    assert!(rows[0].chars().count() <= 70, "{during}");
    assert!(rows[0].contains('…'), "{during}");
    std::fs::write(fixture.path("work/go"), "").unwrap();
    within(running).await.unwrap().unwrap();
    terminal.shows("AFTERTOOL").await;
    terminal.stop().await;
    hl.shutdown().await;
}

#[tokio::test]
async fn ctrl_o_mid_call_keeps_one_running_row_and_expands_the_result() {
    let fixture = Fixture::new();
    let hl = fixture.open(None).await;
    fixture
        .model
        .reply("", vec![shell("s1", &waits_for("EXPAND", "go"))]);
    fixture.model.reply("AFTERTOOL", vec![]);
    let terminal = Terminal::start(&hl);
    let running = turn(&hl, "expand");
    terminal
        .wait("the running row", |s| s.contains("· $ "))
        .await;
    terminal.key("ctrl+o");
    let during = terminal
        .wait("the running row after ctrl+o", |s| s.contains("· $ "))
        .await;
    assert_eq!(count(&during, "· $ "), 1, "{during}");
    assert_eq!(count(&during, "EXPAND"), 1, "{during}");
    std::fs::write(fixture.path("work/go"), "").unwrap();
    within(running).await.unwrap().unwrap();
    let after = terminal.shows("AFTERTOOL").await;
    assert_eq!(count(&after, "OUTPUT_EXPAND"), 1, "{after}");
    assert_eq!(count(&after, "· $ "), 0, "{after}");
    terminal.stop().await;
    hl.shutdown().await;
}

#[tokio::test]
async fn escape_mid_call_shows_the_call_unresolved_once() {
    let fixture = Fixture::new();
    let hl = fixture.open(None).await;
    let command = format!("touch started; {}", waits_for("STOPPED", "never"));
    fixture.model.reply("", vec![shell("s1", &command)]);
    let terminal = Terminal::start(&hl);
    let running = turn(&hl, "stop it");
    terminal
        .wait("the running row", |s| s.contains("· $ "))
        .await;
    // The row comes with the reply, the command only once that is saved.
    let started = fixture.path("work/started");
    within(async {
        while !started.exists() {
            tokio::task::yield_now().await;
        }
    })
    .await;
    terminal.input.push(InputEvent::Escape);
    let _ = within(running).await.expect("turn task panicked");
    let after = terminal
        .wait("the stopped row", |s| s.contains("interrupted"))
        .await;
    assert_eq!(count(&after, "· $ "), 1, "{after}");
    assert_eq!(count(&after, "unresolved"), 1, "{after}");
    assert_eq!(count(&after, "outcome unknown"), 1, "{after}");
    assert_eq!(count(&after, r#"OUT""PUT_STOPPED;"#), 1, "{after}");
    // Esc can come before the command has printed.
    assert!(count(&after, "OUTPUT_STOPPED") <= 1, "{after}");
    terminal.stop().await;
    hl.shutdown().await;
}

#[tokio::test]
async fn a_look_that_draws_its_own_groups_shows_one_row() {
    let fixture = Fixture::new();
    let hl = fixture
        .open(Some(
            "{ name = os.getenv('CARGO_MANIFEST_DIR') .. '/tests/fixtures/look.lua' }",
        ))
        .await;
    fixture
        .model
        .reply("", vec![shell("s1", &waits_for("PRESET", "go"))]);
    fixture.model.reply("AFTERTOOL", vec![]);
    let terminal = Terminal::start(&hl);
    let running = turn(&hl, "preset");
    let during = terminal
        .wait("the running row", |s| s.contains("PRESET"))
        .await;
    assert_eq!(count(&during, "PRESET"), 1, "{during}");
    std::fs::write(fixture.path("work/go"), "").unwrap();
    within(running).await.unwrap().unwrap();
    let after = terminal.shows("AFTERTOOL").await;
    assert_eq!(count(&after, "OUTPUT_PRESET"), 1, "{after}");
    terminal.stop().await;
    hl.shutdown().await;
}

/// The transcript after a turn whose second step got a message from `send`,
/// which is printed as `message`. `plugin` adds what sends it and `second` is
/// the rest of that step. With `attach_late` the terminal watched is one that
/// opens while the second call runs, so it has that call from history.
/// Returns what was printed live and what a redraw of the same history prints.
async fn turn_with_a_message(
    attach_late: bool,
    plugin: Option<&str>,
    second: Vec<Call>,
    send: impl AsyncFnOnce(&PersistentHeadless),
    message: &str,
) -> (String, String) {
    let fixture = Fixture::new();
    let entry = plugin.map(|lua| {
        let path = fixture.path("message.lua");
        std::fs::write(&path, lua).unwrap();
        lua_entry(&path)
    });
    let hl = fixture.open(entry.as_deref()).await;
    fixture
        .model
        .reply("", vec![shell("s1", "echo OUT\"\"PUT_ONE")]);
    let mut calls = vec![shell("s2", &waits_for("TWO", "go"))];
    calls.extend(second);
    fixture.model.reply("", calls);
    fixture
        .model
        .reply("", vec![shell("s3", &waits_for("THREE", "end"))]);
    fixture.model.reply("AFTERTOOL", vec![]);
    let mut terminal = Terminal::start(&hl);
    let running = turn(&hl, "run them");
    terminal
        .wait("the second call", |s| s.contains("PUT_TWO"))
        .await;
    let mut first = None;
    if attach_late {
        first = Some(std::mem::replace(&mut terminal, Terminal::start(&hl)));
        terminal
            .wait("the second call again", |s| s.contains("PUT_TWO"))
            .await;
    }
    send(&hl).await;
    std::fs::write(fixture.path("work/go"), "").unwrap();
    terminal
        .wait("the call after the message", |s| {
            s.contains(message) && s.contains("PUT_THREE")
        })
        .await;
    std::fs::write(fixture.path("work/end"), "").unwrap();
    within(running).await.unwrap().unwrap();
    terminal.shows("AFTERTOOL").await;

    let transcript = |entries: &[TypedTraceEntry]| {
        let rows: Vec<String> = committed(entries)
            .iter()
            .map(StyledLine::plain_text)
            .collect();
        let rows = rows.join("\n");
        rows[rows.find("run them").expect("the prompt")..]
            .trim_end()
            .to_string()
    };
    let live = transcript(&terminal.typed.lock().unwrap());
    terminal.input.push(InputEvent::Resize {
        width: 69,
        height: 30,
    });
    terminal
        .wait("the redraw", |_| {
            // A resize redraws after a quiet moment.
            terminal.clock.advance(Duration::from_secs(1));
            let entries = terminal.typed.lock().unwrap();
            entries
                .iter()
                .any(|entry| entry.kind == WriteKind::Replaced)
        })
        .await;
    let redrawn = transcript(&terminal.typed.lock().unwrap());
    terminal.stop().await;
    if let Some(first) = first {
        first.stop().await;
    }
    hl.shutdown().await;
    (live, redrawn)
}

/// The calls made before the message stay above it, with their commands.
fn assert_message_splits_the_calls(live: &str, message: &str) {
    let at = |needle: &str| {
        live.find(needle)
            .unwrap_or_else(|| panic!("no {needle}:\n{live}"))
    };
    let order = [
        at(r#"$ echo OUT""PUT_ONE"#),
        at(r#"$ echo OUT""PUT_TWO"#),
        at(message),
        at(r#"$ echo OUT""PUT_THREE"#),
    ];
    assert!(order.is_sorted(), "{live}");
}

async fn steer(hl: &PersistentHeadless) {
    within(SessionPort::steer(hl, 1, "STEERNOW".to_string().into()))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_steer_message_follows_the_calls_made_before_it() {
    let (live, redrawn) = turn_with_a_message(false, None, Vec::new(), steer, "STEERNOW").await;
    assert_message_splits_the_calls(&live, "STEERNOW");
    assert_eq!(live, redrawn);
}

#[tokio::test]
async fn a_steer_message_follows_a_call_that_the_terminal_has_from_history() {
    let (live, redrawn) = turn_with_a_message(true, None, Vec::new(), steer, "STEERNOW").await;
    assert_message_splits_the_calls(&live, "STEERNOW");
    // Attaching mid-call makes two groups of the calls before the message,
    // so only the blank rows between them differ from a redraw.
    let rows = |screen: &str| -> Vec<String> {
        let rows = screen.lines().filter(|row| !row.is_empty());
        rows.map(str::to_string).collect()
    };
    assert_eq!(rows(&live), rows(&redrawn));
}

#[tokio::test]
async fn a_plugin_message_follows_the_calls_made_before_it() {
    let plugin = "return { setup = function()
        mote.tools.register('tell', function()
            mote.agent.send('for the model', { display = { title = 'PLUGINNOTE' } })
            return 'sent'
        end)
    end }";
    let tell = Call {
        id: "t1".to_string(),
        name: "tell".to_string(),
        args: "{}".to_string(),
    };
    let (live, redrawn) =
        turn_with_a_message(false, Some(plugin), vec![tell], async |_| {}, "PLUGINNOTE").await;
    assert_message_splits_the_calls(&live, "PLUGINNOTE");
    assert_eq!(live, redrawn);
}

/// A tool that posts a notice, called between shell commands.
fn telling(persist: bool) -> (String, Call) {
    let plugin = format!(
        "return {{ setup = function()
            mote.tools.register('tell', function()
                mote.ui.notify('PLUGINNOTE', {{ persist = {persist} }})
                return 'sent'
            end)
        end }}"
    );
    let tell = Call {
        id: "t1".to_string(),
        name: "tell".to_string(),
        args: "{}".to_string(),
    };
    (plugin, tell)
}

/// A notice does not end a group of calls, so it is printed above the group
/// that was open when it was posted, and a redraw puts it there too.
async fn assert_notice_stays_above_the_calls(persist: bool) {
    let (plugin, tell) = telling(persist);
    let (live, redrawn) =
        turn_with_a_message(false, Some(&plugin), vec![tell], async |_| {}, "PLUGINNOTE").await;
    assert!(!live.contains("not saved"), "{live}");
    assert_eq!(count(&live, "PLUGINNOTE"), 1, "{live}");
    let notice = live.find("PLUGINNOTE").expect("the notice");
    let first = live.find("PUT_ONE").expect("the first call");
    assert!(notice < first, "{live}");
    assert_eq!(live, redrawn);
}

#[tokio::test]
async fn a_notice_posted_between_calls_stays_above_them_on_redraw() {
    assert_notice_stays_above_the_calls(false).await;
}

#[tokio::test]
async fn a_saved_notice_posted_between_calls_stays_above_them_on_redraw() {
    assert_notice_stays_above_the_calls(true).await;
}

#[tokio::test]
async fn a_resumed_session_draws_a_mid_turn_notice_above_its_calls() {
    let fixture = Fixture::new();
    let (lua, tell) = telling(true);
    let path = fixture.path("message.lua");
    std::fs::write(&path, lua).unwrap();
    let entry = lua_entry(&path);
    let hl = fixture.open(Some(&entry)).await;
    fixture
        .model
        .reply("", vec![shell("s1", "echo OUT\"\"PUT_ONE")]);
    fixture.model.reply("", vec![tell]);
    fixture.model.reply("AFTERTOOL", vec![]);
    let terminal = Terminal::start(&hl);
    within(turn(&hl, "run them")).await.unwrap().unwrap();
    terminal.shows("AFTERTOOL").await;
    terminal.stop().await;
    // Its records are on disk once it is closed.
    hl.shutdown().await;

    let resumed = fixture.headless(Some(&entry));
    within(resumed.resume("s1")).await.unwrap();
    let terminal = Terminal::start(&resumed);
    let shown = terminal.shows("AFTERTOOL").await;
    assert_eq!(count(&shown, "PLUGINNOTE"), 1, "{shown}");
    let notice = shown.find("PLUGINNOTE").expect("the notice");
    let first = shown.find("PUT_ONE").expect("the first call");
    assert!(notice < first, "{shown}");
    terminal.stop().await;
    resumed.shutdown().await;
}

/// A turn that ends without text prints its calls when it ends, so a notice
/// posted after it stays below them.
#[tokio::test]
async fn a_notice_posted_after_the_calls_were_printed_stays_below_them() {
    let fixture = Fixture::new();
    let path = fixture.path("note.lua");
    let lua = "return { setup = function()
        mote.ui.register_action('note', function()
            mote.ui.notify('PLUGINNOTE', { persist = true })
        end)
    end }";
    std::fs::write(&path, lua).unwrap();
    let entry = lua_entry(&path);
    let hl = fixture.open(Some(&entry)).await;
    fixture
        .model
        .reply("", vec![shell("s1", "echo OUT\"\"PUT_ONE")]);
    fixture.model.reply("", vec![]);
    let terminal = Terminal::start(&hl);
    within(turn(&hl, "run it")).await.unwrap().unwrap();
    terminal
        .wait("the printed call", |_| {
            let rows = committed(&terminal.typed.lock().unwrap());
            rows.iter().any(|row| row.plain_text().contains("PUT_ONE"))
        })
        .await;
    let host = hl.ui_host().expect("a loaded host");
    let action = host
        .action_registrations()
        .into_iter()
        .find(|action| action.action_name == "note")
        .expect("the note action");
    within(host.invoke_action(&action.owner, "note", Vec::new(), None))
        .await
        .unwrap();
    terminal.input.push(InputEvent::Char('x'));
    let live = terminal.shows("PLUGINNOTE").await;
    assert!(live.find("PUT_ONE") < live.find("PLUGINNOTE"), "{live}");
    terminal.input.push(InputEvent::Resize {
        width: 69,
        height: 30,
    });
    terminal
        .wait("the redraw", |_| {
            terminal.clock.advance(Duration::from_secs(1));
            let entries = terminal.typed.lock().unwrap();
            entries
                .iter()
                .any(|entry| entry.kind == WriteKind::Replaced)
        })
        .await;
    let redrawn = terminal.screen();
    assert_eq!(count(&redrawn, "PLUGINNOTE"), 1, "{redrawn}");
    assert!(
        redrawn.find("PUT_ONE") < redrawn.find("PLUGINNOTE"),
        "{redrawn}"
    );
    terminal.stop().await;
    hl.shutdown().await;
}

#[tokio::test]
async fn two_calls_in_one_reply_both_show_rows_and_run_in_order() {
    let fixture = Fixture::new();
    let hl = fixture.open(None).await;
    fixture.model.reply(
        "",
        vec![
            shell("a", &waits_for("ALPHA", "go_a")),
            shell("b", "echo OUT\"\"PUT_BRAVO"),
        ],
    );
    fixture.model.reply("AFTERTOOL", vec![]);
    let terminal = Terminal::start(&hl);
    let running = turn(&hl, "run both");
    let both = terminal
        .wait("both rows", |s| s.contains("ALPHA") && s.contains("BRAVO"))
        .await;
    // Both calls are named by the reply, so both rows show; the first is
    // running and the second waits behind it.
    assert_eq!(count(&both, "· $ "), 2, "{both}");
    assert!(both.find("ALPHA") < both.find("BRAVO"), "{both}");
    assert_eq!(count(&both, "OUTPUT_"), 0, "{both}");

    std::fs::write(fixture.path("work/go_a"), "").unwrap();
    within(running).await.unwrap().unwrap();
    let after = terminal.shows("AFTERTOOL").await;
    assert_eq!(count(&after, "OUTPUT_ALPHA"), 1, "{after}");
    assert_eq!(count(&after, "OUTPUT_BRAVO"), 1, "{after}");
    assert_eq!(count(&after, "· $ "), 0, "{after}");
    terminal.stop().await;
    hl.shutdown().await;
}

#[tokio::test]
async fn a_resize_mid_call_redraws_the_same_running_row() {
    let fixture = Fixture::new();
    let hl = fixture.open(None).await;
    fixture
        .model
        .reply("", vec![shell("s1", &waits_for("RESIZED", "go"))]);
    fixture.model.reply("AFTERTOOL", vec![]);
    let terminal = Terminal::start(&hl);
    let running = turn(&hl, "resize");
    terminal
        .wait("the running row", |s| s.contains("· $ "))
        .await;
    terminal.input.push(InputEvent::Resize {
        width: 40,
        height: 30,
    });
    let during = terminal
        .wait("the running row after resize", |s| s.contains("· $ "))
        .await;
    assert_eq!(count(&during, "· $ "), 1, "{during}");
    assert_eq!(count(&during, "RESIZED"), 1, "{during}");
    std::fs::write(fixture.path("work/go"), "").unwrap();
    within(running).await.unwrap().unwrap();
    let after = terminal.shows("AFTERTOOL").await;
    assert_eq!(count(&after, "OUTPUT_RESIZED"), 1, "{after}");
    assert_eq!(count(&after, "· $ "), 0, "{after}");
    terminal.stop().await;
    hl.shutdown().await;
}

#[tokio::test]
async fn a_look_switch_mid_call_keeps_one_row() {
    let fixture = Fixture::new();
    let hl = fixture
        .open(Some(
            "{ name = os.getenv('CARGO_MANIFEST_DIR') .. '/tests/fixtures/look.lua' }",
        ))
        .await;
    fixture
        .model
        .reply("", vec![shell("s1", &waits_for("SWITCHED", "go"))]);
    fixture.model.reply("AFTERTOOL", vec![]);
    let terminal = Terminal::start(&hl);
    let running = turn(&hl, "switch");
    terminal
        .wait("the look's running row", |s| {
            s.contains("look shell running")
        })
        .await;
    for character in "/look".chars() {
        terminal.input.push(InputEvent::Char(character));
    }
    terminal.input.push(InputEvent::Enter);
    terminal.input.push(InputEvent::Enter);
    let during = terminal
        .wait("the native look drawing the running call", |s| {
            s.contains("· $ ") && !s.contains("look shell")
        })
        .await;
    assert_eq!(count(&during, "SWITCHED"), 1, "{during}");
    std::fs::write(fixture.path("work/go"), "").unwrap();
    within(running).await.unwrap().unwrap();
    let after = terminal.shows("AFTERTOOL").await;
    assert_eq!(count(&after, "OUTPUT_SWITCHED"), 1, "{after}");
    terminal.stop().await;
    hl.shutdown().await;
}
