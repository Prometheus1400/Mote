//! External editor handoff against scripted editors: the draft round-trips,
//! failures keep it, terminal modes are left before the editor starts and
//! re-entered after it exits, and a running turn loses nothing meanwhile.
#![cfg(unix)]

use mote::clients::port::{Attached, LiveSource, SessionPort};

use crate::quote::shell_word;
use mote::contracts::UserText;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mote::clients::tui::composer::KeyStroke;
use mote::clients::tui::event_loop::run_terminal_with_editor;
use mote::clients::tui::external_editor::ExternalEditor;
use mote::clients::tui::terminal_modes::{KeyboardProtocol, TerminalDevice, TerminalModes};
use mote::clients::tui::{
    ColorCapability, InputEvent, LoopConfig, OutputSink, QueueInput, RatatuiSink, SharedQueueInput,
    StyledLine, SystemClock,
};
use mote::contracts::{
    ControlReply, Fault, InvokeOutcome, LiveEvent, Page, Phase, Pos, Preview, ResultOf, SessionId,
    Snapshot, TurnId,
};
use mote::extensions::host::{self, Loaded};
use tokio::sync::mpsc;

type Pending<'a, T> = mote::contracts::Pending<'a, T>;

const DEADLINE: Duration = Duration::from_secs(20);

/// A temporary directory with one append-only log that the terminal writer,
/// the terminal device and the editor process all write to, so their order
/// is the real one.
struct Fixture {
    directory: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Fixture {
        let fixture = Fixture {
            directory: tempfile::tempdir().unwrap(),
        };
        fs::write(fixture.log(), "").unwrap();
        fixture
    }

    fn path(&self, name: &str) -> PathBuf {
        self.directory.path().join(name)
    }

    fn log(&self) -> PathBuf {
        self.path("log")
    }

    fn read(&self, name: &str) -> String {
        String::from_utf8_lossy(&fs::read(self.path(name)).unwrap()).into_owned()
    }

    /// An editor script. `$1` is the draft file and `$DIR` the fixture.
    fn editor(&self, body: &str) -> ExternalEditor {
        // The script finds the fixture from its own path, so no path is
        // spliced into its text.
        let script = self.path("fake editor.sh");
        let text = format!(
            "#!/bin/sh\nDIR=\"$(dirname \"$0\")\"\nprintf '<editor>' >>\"$DIR/log\"\nprintf %s \"$1\" >\"$DIR/draft-path\"\n{body}\n",
        );
        fs::write(&script, text).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        ExternalEditor::command(shell_word(&script.display().to_string()))
    }

    fn sink(&self, device: Device) -> RatatuiSink<Log> {
        RatatuiSink::new_with_size(Log(self.log()), 24, 80, 24)
            .unwrap()
            .with_terminal_modes(TerminalModes::new(
                Box::new(device),
                KeyboardProtocol::KITTY,
            ))
    }

    fn device(&self) -> Device {
        Device {
            log: Log(self.log()),
            size: (80, 24),
            fail_leave: false,
        }
    }

    /// The editor's temporary directory must be gone after every outcome.
    fn assert_draft_removed(&self) {
        let draft = PathBuf::from(self.read("draft-path"));
        assert!(draft.ends_with("draft.md"), "{draft:?}");
        assert!(!draft.parent().unwrap().exists());
    }
}

#[derive(Clone)]
struct Log(PathBuf);

impl Write for Log {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        fs::OpenOptions::new()
            .append(true)
            .open(&self.0)?
            .write_all(bytes)?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Device {
    log: Log,
    size: (u16, u16),
    fail_leave: bool,
}

impl TerminalDevice for Device {
    fn enter_raw(&mut self) -> io::Result<()> {
        self.log.write_all(b"<raw on>")
    }
    fn leave_raw(&mut self) -> io::Result<()> {
        self.log.write_all(b"<raw off>")?;
        match self.fail_leave {
            true => Err(io::Error::other("no tty")),
            false => Ok(()),
        }
    }
    fn size(&self) -> io::Result<(u16, u16)> {
        Ok(self.size)
    }
}

struct Source(mpsc::UnboundedReceiver<LiveEvent>);

impl LiveSource for Source {
    fn recv(&mut self) -> Pending<'_, Option<LiveEvent>> {
        Box::pin(self.0.recv())
    }
}

#[derive(Default)]
struct Port {
    prompts: Mutex<Vec<String>>,
    /// Receivers handed out by successive attaches.
    sources: Mutex<Vec<mpsc::UnboundedReceiver<LiveEvent>>>,
    attaches: Mutex<usize>,
    /// The reply streamed so far, when a turn is running.
    partial: Mutex<String>,
    host: Option<Arc<Loaded>>,
}

impl Port {
    fn new(sources: Vec<mpsc::UnboundedReceiver<LiveEvent>>) -> Port {
        Port {
            sources: Mutex::new(sources),
            ..Port::default()
        }
    }
    fn prompts(&self) -> Vec<String> {
        self.prompts.lock().unwrap().clone()
    }
}

impl SessionPort for Port {
    fn attach(&self) -> Pending<'_, ResultOf<Attached>> {
        *self.attaches.lock().unwrap() += 1;
        let source = self.sources.lock().unwrap().remove(0);
        let partial = self.partial.lock().unwrap().clone();
        let running = !partial.is_empty();
        Box::pin(async move {
            Ok(Attached {
                snapshot: Snapshot {
                    ended_undelivered: None,
                    session: Some("s1".to_string()),
                    turn: running.then_some(7),
                    phase: if running {
                        Phase::Executing
                    } else {
                        Phase::Idle
                    },
                    step: running.into(),
                    attempt: running.into(),
                    through: 0,
                    confirmed_through: 0,
                    pending_input: Vec::new(),
                    partial_reply: partial,
                    partial_thinking: String::new(),
                    provisional_tool: None,
                    calls: Vec::new(),
                    effort: Default::default(),
                },
                source: Box::new(Source(source)),
            })
        })
    }
    fn page(
        &self,
        _session: Option<SessionId>,
        _through: Pos,
        _cursor: Pos,
        _limit: usize,
    ) -> Pending<'_, ResultOf<Page>> {
        Box::pin(async {
            Ok(Page {
                records: Vec::new(),
                next: None,
            })
        })
    }
    fn invoke(&self, _name: &str, _args: Vec<String>) -> Pending<'_, ResultOf<InvokeOutcome>> {
        Box::pin(async { Ok(InvokeOutcome::Handled) })
    }
    fn command_definitions(&self) -> Pending<'_, ResultOf<Vec<mote::commands::CommandDefinition>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn complete_argument(
        &self,
        _name: &str,
        _prefix: &str,
        _preceding: Vec<String>,
    ) -> Pending<'_, ResultOf<Vec<String>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn ui_command(
        &self,
        _name: &str,
        _args: Vec<String>,
        _draft: String,
    ) -> Pending<'_, ResultOf<Option<String>>> {
        Box::pin(async { Ok(None) })
    }
    fn prompt(&self, text: UserText) -> Pending<'_, ResultOf<ControlReply>> {
        self.prompts.lock().unwrap().push(text.text);
        Box::pin(async { Ok(ControlReply::Started(1)) })
    }
    fn steer(&self, turn: TurnId, text: UserText) -> Pending<'_, ResultOf<ControlReply>> {
        self.prompts.lock().unwrap().push(text.text);
        Box::pin(async move { Ok(ControlReply::Queued(turn)) })
    }
    fn followup(&self, _text: UserText) -> Pending<'_, ResultOf<ControlReply>> {
        Box::pin(async { Ok(ControlReply::QueuedForLater) })
    }
    fn interrupt(&self, turn: TurnId) -> Pending<'_, ResultOf<ControlReply>> {
        Box::pin(async move { Ok(ControlReply::Stopping(turn)) })
    }
    fn resume_followups(&self) -> Pending<'_, ResultOf<()>> {
        Box::pin(async { Ok(()) })
    }
    fn ui_host(&self) -> Option<Arc<Loaded>> {
        self.host.clone()
    }
}

fn typed(text: &str) -> Vec<InputEvent> {
    text.chars().map(InputEvent::Char).collect()
}

fn key(name: &str) -> InputEvent {
    InputEvent::Key(KeyStroke::new(name))
}

fn config() -> LoopConfig {
    LoopConfig {
        width: 80,
        height: 24,
        tick_interval: Duration::from_millis(20),
    }
}

/// Run the loop over scripted input until that input ends.
async fn run(
    fixture: &Fixture,
    port: Port,
    device: Device,
    editor: ExternalEditor,
    input: Vec<InputEvent>,
) -> Arc<Port> {
    let port = Arc::new(port);
    let result = run_terminal_with_editor(
        Arc::clone(&port),
        QueueInput::new(input),
        fixture.sink(device),
        Arc::new(SystemClock),
        config(),
        None,
        ColorCapability::NoColor,
        editor,
    );
    tokio::time::timeout(DEADLINE, result)
        .await
        .expect("the loop ended")
        .expect("the loop succeeded");
    port
}

/// A port whose session stays connected, and the sender that keeps it so.
fn idle_port() -> (mpsc::UnboundedSender<LiveEvent>, Port) {
    let (sender, receiver) = mpsc::unbounded_channel();
    (sender, Port::new(vec![receiver]))
}

/// Edit `draft` with a scripted editor, then submit; returns the prompt.
async fn edited(fixture: &Fixture, draft: &str, editor: ExternalEditor) -> Vec<String> {
    let (_live, port) = idle_port();
    let mut input = vec![InputEvent::Paste(draft.to_string()), key("ctrl+g")];
    input.push(InputEvent::Enter);
    run(fixture, port, fixture.device(), editor, input)
        .await
        .prompts()
}

fn assert_in_order(text: &str, parts: &[&str]) {
    let mut rest = text;
    for part in parts {
        let at = rest
            .find(part)
            .unwrap_or_else(|| panic!("{part:?} missing or out of order in {text:?}"));
        rest = &rest[at + part.len()..];
    }
}

#[tokio::test]
async fn draft_round_trips_and_modes_change_in_order() {
    let fixture = Fixture::new();
    let editor = fixture.editor(
        r#"cp "$1" "$DIR/seen"
stat -f %Lp "$1" >"$DIR/mode" 2>/dev/null || stat -c %a "$1" >"$DIR/mode"
printf 'edited:\n\n' >"$1.new"; cat "$1" >>"$1.new"; mv "$1.new" "$1""#,
    );
    let prompts = edited(&fixture, "héllo\nworld", editor).await;
    assert_eq!(prompts, ["edited:\n\nhéllo\nworld"]);
    assert_eq!(fixture.read("seen"), "héllo\nworld\n");
    assert_eq!(fixture.read("mode").trim(), "600");
    fixture.assert_draft_removed();

    let log = fixture.read("log");
    // Everything between leaving and re-entering raw mode is the editor's.
    assert!(
        log.contains("\x1b[?25h\x1b[<1u\x1b[?2004l<raw off><editor><raw on>\x1b[?2004h\x1b[>5u")
    );
    assert_eq!(log.matches("<raw").count(), 2);
    let after = log.split("<raw on>").nth(1).unwrap();
    assert_in_order(after, &["\x1b[?25l", "edited:", "world"]);
}

#[tokio::test]
async fn failures_keep_the_draft_and_say_why() {
    for (body, notice) in [
        ("echo changed >\"$1\"; exit 3", "exited with status 3"),
        ("rm \"$1\"", "cannot read the edited draft"),
        ("printf 'a\\377b' >\"$1\"", "cannot read the edited draft"),
        ("kill -9 $$", "was stopped by a signal"),
    ] {
        let fixture = Fixture::new();
        let editor = fixture.editor(body);
        assert_eq!(edited(&fixture, "keep me", editor).await, ["keep me"]);
        let log = fixture.read("log");
        assert!(log.contains(notice), "{body}: {log:?}");
        assert_in_order(&log, &["<raw on>", "draft", "kept", "keep me"]);
        fixture.assert_draft_removed();
    }
    for (command, notice) in [
        ("/nonexistent/editor", "cannot run /nonexistent/editor"),
        ("ed 'x", "unbalanced quotes"),
    ] {
        let fixture = Fixture::new();
        let editor = ExternalEditor::command(command);
        assert_eq!(edited(&fixture, "keep me", editor).await, ["keep me"]);
        let log = fixture.read("log");
        assert!(log.contains(notice), "{command}: {log:?}");
        assert_in_order(&log, &["<raw off>", "<raw on>", "keep me"]);
    }
}

#[tokio::test]
async fn failed_handoff_never_starts_the_editor() {
    let fixture = Fixture::new();
    let (_live, port) = idle_port();
    let mut device = fixture.device();
    device.fail_leave = true;
    let mut input = typed("keep me");
    input.extend([key("ctrl+g"), InputEvent::Enter]);
    let port = run(&fixture, port, device, fixture.editor(""), input).await;
    assert_eq!(port.prompts(), ["keep me"]);
    let log = fixture.read("log");
    assert!(!log.contains("<editor>"));
    assert_in_order(&log, &["<raw off>", "<raw on>", "editor: no tty"]);
}

#[tokio::test]
async fn result_replaces_the_draft_in_one_undo_step_at_the_end() {
    let fixture = Fixture::new();
    let (_live, port) = idle_port();
    let editor = fixture.editor("echo new >\"$1\"");
    let mut input = typed("old");
    input.extend([key("ctrl+g"), InputEvent::Char('!'), InputEvent::Enter]);
    // The first prompt starts a turn, so the second one steers it.
    input.extend(typed("old"));
    input.extend([key("ctrl+g"), key("ctrl+-"), InputEvent::Enter]);
    let port = run(&fixture, port, fixture.device(), editor, input).await;
    assert_eq!(port.prompts(), ["new!", "old"]);
}

#[tokio::test]
async fn editor_command_opens_on_the_text_after_it() {
    let fixture = Fixture::new();
    let editor = fixture.editor("cp \"$1\" \"$DIR/seen\"");
    let (_live, port) = idle_port();
    let input = vec![
        InputEvent::Paste("/editor two  spaces\nand a line".to_string()),
        InputEvent::Enter,
        InputEvent::Enter,
    ];
    let port = run(&fixture, port, fixture.device(), editor, input).await;
    assert_eq!(port.prompts(), ["two  spaces\nand a line"]);
    assert_eq!(fixture.read("seen"), "two  spaces\nand a line\n");
}

fn preview(text: &str) -> LiveEvent {
    LiveEvent::Preview {
        turn: 7,
        step: 1,
        attempt: 1,
        preview: Preview::Text(text.to_string()).into(),
    }
}

/// An editor that waits until the test creates `go`.
const WAITING: &str = "while [ ! -e \"$DIR/go\" ]; do sleep 0.02; done; echo done >\"$1\"";

async fn wait_for(path: &Path) {
    tokio::time::timeout(DEADLINE, async {
        while !path.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the editor started");
}

#[tokio::test]
async fn running_turn_continues_behind_the_editor() {
    let fixture = Fixture::new();
    let (first, first_source) = mpsc::unbounded_channel();
    let (second, second_source) = mpsc::unbounded_channel();
    let port = Arc::new(Port::new(vec![first_source, second_source]));
    let input = SharedQueueInput::new();
    let mut device = fixture.device();
    // The window was resized while the editor had the terminal.
    device.size = (60, 20);
    let running = tokio::spawn(run_terminal_with_editor(
        Arc::clone(&port),
        input.clone(),
        fixture.sink(device),
        Arc::new(SystemClock),
        config(),
        None,
        ColorCapability::NoColor,
        fixture.editor(WAITING),
    ));
    let mut reply = "before the edit\n\n".to_string();
    first.send(preview(&reply)).unwrap();
    input.push(key("ctrl+g"));
    wait_for(&fixture.path("draft-path")).await;
    let length = fixture.read("log").len();

    // The turn keeps streaming, then the receiver overflows, which makes
    // the frontend attach again and continue on the new one.
    for index in 0..300 {
        reply.push_str(&format!("row {index:04}\n\n"));
        first.send(preview(&reply)).unwrap();
    }
    reply.push_str("during the overflow\n\n");
    *port.partial.lock().unwrap() = reply.clone();
    first.send(LiveEvent::Overflow).unwrap();
    tokio::time::timeout(DEADLINE, async {
        while *port.attaches.lock().unwrap() < 2 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("overflow recovery ran while the editor was open");
    reply.push_str("after the overflow\n\nlive tail");
    second.send(preview(&reply)).unwrap();
    // Several ticks pass, and none of it reaches the editor's screen.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(fixture.read("log").len(), length);

    fs::write(fixture.path("go"), "").unwrap();
    tokio::time::timeout(DEADLINE, async {
        while !fixture.read("log").contains("after the overflow") {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("output resumed");
    input.push(InputEvent::Enter);
    tokio::time::timeout(DEADLINE, async {
        while port.prompts().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("input resumed");
    assert_eq!(port.prompts(), ["done"]);
    running.abort();

    let log = fixture.read("log");
    // The first screen after the editor holds the whole reply once, below
    // what was already printed.
    let (before, after) = log.split_once("<raw off>").unwrap();
    let resumed = after.split("\x1b[3J").next().unwrap();
    assert_eq!(before.matches("before the edit").count(), 1);
    assert_eq!(resumed.matches("before the edit").count(), 0);
    let rows: Vec<String> = (0..300).map(|index| format!("row {index:04}")).collect();
    let mut expected: Vec<&str> = rows.iter().map(String::as_str).collect();
    expected.extend(["during the overflow", "after the overflow", "live tail"]);
    assert_in_order(resumed, &expected);
    for row in &expected[..302] {
        assert_eq!(resumed.matches(row).count(), 1, "{row}");
    }
}

#[tokio::test]
async fn fatal_session_failure_waits_for_the_editor() {
    let fixture = Fixture::new();
    let (live, port) = idle_port();
    let input = SharedQueueInput::new();
    let running = tokio::spawn(run_terminal_with_editor(
        Arc::new(port),
        input.clone(),
        fixture.sink(fixture.device()),
        Arc::new(SystemClock),
        config(),
        None,
        ColorCapability::NoColor,
        fixture.editor(WAITING),
    ));
    input.push(key("ctrl+g"));
    wait_for(&fixture.path("draft-path")).await;
    live.send(LiveEvent::Failed {
        turn: 1,
        fault: Fault::Save("disk full".to_string()),
        undelivered: None,
    })
    .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!running.is_finished(), "left while the editor was running");
    fs::write(fixture.path("go"), "").unwrap();
    let result = tokio::time::timeout(DEADLINE, running)
        .await
        .expect("the loop ended")
        .unwrap();
    assert!(matches!(result, Err(Fault::Save(_))), "{result:?}");
    assert!(fixture.read("log").contains("<editor><raw on>"));
}

async fn port_with(source: &str) -> (mpsc::UnboundedSender<LiveEvent>, Port) {
    let loaded = host::load_with_home(None, vec![("fixture".into(), source.into())], None)
        .await
        .expect("fixture loads");
    let (live, mut port) = idle_port();
    port.host = Some(Arc::new(loaded));
    (live, port)
}

#[tokio::test]
async fn lua_rebinds_or_overrides_the_default_key() {
    // Registering the action moves it: the new key opens the editor and
    // the default key no longer does.
    let rebind = r#"return { setup = function()
        mote.ui.register_action("external-editor", function() end,
            { scope = "global", shortcut = "ctrl+x" })
    end }"#;
    for (pressed, prompt) in [("ctrl+x", "new"), ("ctrl+g", "old")] {
        let fixture = Fixture::new();
        let (_live, port) = port_with(rebind).await;
        let editor = fixture.editor("echo new >\"$1\"");
        let mut input = typed("old");
        input.extend([key(pressed), InputEvent::Enter]);
        let port = run(&fixture, port, fixture.device(), editor, input).await;
        assert_eq!(port.prompts(), [prompt], "{pressed}");
    }
    // An unrelated global action, and a selected editor, win over the
    // default. Without either, the default works with a host loaded.
    let global = r#"return { setup = function()
        mote.ui.register_action("find", function() end, { scope = "global", shortcut = "ctrl+g" })
    end }"#;
    let selected = r#"return { setup = function()
        mote.ui.register_editor(function(ctx) return { handled = ctx.key == "ctrl+g" } end)
    end }"#;
    let plain = "return { setup = function() end }";
    for (source, prompt) in [(global, "old"), (selected, "old"), (plain, "new")] {
        let fixture = Fixture::new();
        let (_live, port) = port_with(source).await;
        let editor = fixture.editor("echo new >\"$1\"");
        let mut input = typed("old");
        input.extend([key("ctrl+g"), InputEvent::Enter]);
        let port = run(&fixture, port, fixture.device(), editor, input).await;
        assert_eq!(port.prompts(), [prompt], "{source}");
    }
}

#[test]
fn suspended_sink_keeps_output_and_capture_until_resume() {
    let fixture = Fixture::new();
    let mut sink = fixture.sink(fixture.device());
    let line = |text: &str| vec![StyledLine::plain(text.to_string())];
    sink.set_pointer_capture(true).unwrap();
    sink.commit_styled(&line("history")).unwrap();
    sink.live_styled(&line("live one")).unwrap();
    sink.suspend().unwrap();
    let length = fixture.read("log").len();
    sink.commit_styled(&line("meanwhile")).unwrap();
    sink.live_styled(&line("live two")).unwrap();
    assert_eq!(fixture.read("log").len(), length, "wrote while suspended");
    assert_eq!(sink.resume().unwrap(), Some((80, 24)));
    sink.live_styled(&line("live three")).unwrap();
    let log = fixture.read("log");
    // History is not repeated; what was kept is written once, in order.
    assert_in_order(
        &log,
        &[
            "\x1b[?1000l",
            "<raw off>",
            "<raw on>",
            "\x1b[?1000h",
            "meanwhile",
            "live three",
        ],
    );
    assert_eq!(log.matches("history").count(), 1);
    assert_eq!(log.matches("live two").count(), 0);
    sink.finish().unwrap();
}
