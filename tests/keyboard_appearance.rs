//! Phase 8G offline keyboard and `/help` interactions.
//!
//! Exercises generated help from the real extension host, input
//! precedence at the composer boundary (Escape, interrupt, focused
//! views, menus and ties), and CR/LF handling. No provider or network
//! is involved.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use mote::contracts::{
    ControlReply, Entry, Fault, LiveEvent, Page, Pending, Phase, Pos, Record, ResultOf, Snapshot,
    TurnId,
};

use mote::commands::{
    BuiltinHandlers, CommandDefinition, CommandRegistry, CommandTarget, FrontendInvokeOutcome,
    HelpFocus, builtin_definitions, help_report,
};
use mote::contracts::CharEstimator;
use mote::contracts::{ActionScope, InvokeOutcome};
use mote::extensions::host::{self, Loaded};
use mote::runtime::HostServices;
use mote::terminal::frontend::composer::{
    Composer, DefaultAction, KeyStroke, MenuAction, RouteContext, RouteOutcome, ShortcutResolution,
    ShortcutStage, ViewFocus,
};
use mote::terminal::frontend::input::{InputEvent, InputSource, NEWLINE_KEY, QueueInput};
use mote::terminal::frontend::ui::UiBridge;
use mote::terminal::{
    Attached, CaptureSink, DefaultPalette, Effect, LiveSource, LoopConfig, ManualClock,
    SessionPort, TerminalCore, TypedLine, WriteKind, layout_styled_lines, run_terminal,
};

const PLUGIN_OWNER: &str = "keyboard-fixture";
const PLUGIN_SOURCE: &str = r#"
return { setup = function()
    mote.register_command({
        name = "deploy",
        description = "Deploy the workspace",
        target = "frontend",
        required_args = 1,
        completions = { "staging", "prod" },
        handler = function(call) return nil end,
    })
    mote.register_view({
        id = "dock",
        area = "above-composer",
        focusable = true,
        render = function() return { type = "column", rows = {} } end,
    })
    mote.register_action("inspect", function() return "inspected" end, {
        view = "dock", scope = "local", shortcut = "ctrl+f", priority = 1,
    })
    mote.register_action("other", function() return "other" end, {
        view = "other_view", scope = "local", shortcut = "ctrl+f", priority = 1,
    })
    mote.register_action("search", function() return "searched" end, {
        scope = "global", shortcut = "ctrl+f", priority = 9,
    })
    mote.register_action("interrupt", function() return "interrupted" end, {
        scope = "global", shortcut = "Ctrl+C",
    })
    mote.register_action("global_escape", function() return "global escape" end, {
        scope = "global", shortcut = "esc",
    })
    mote.register_action("dup_a", function() return "a" end, {
        scope = "global", shortcut = "ctrl+g",
    })
    mote.register_action("dup_b", function() return "b" end, {
        scope = "global", shortcut = "ctrl+g",
    })
    mote.register_action("unbound", function() return "unbound" end, {
        scope = "global",
    })
end }
"#;

async fn fixture_host() -> Arc<host::Loaded> {
    host::load_with_home(
        None,
        vec![(PLUGIN_OWNER.to_string(), PLUGIN_SOURCE.to_string())],
        None,
    )
    .await
    .expect("keyboard fixture loads offline")
    .into()
}

async fn fixture_registry(loaded: &host::Loaded) -> CommandRegistry {
    CommandRegistry::new(
        BuiltinHandlers::default(),
        loaded.command_registrations(),
        &loaded.command_explicit_choices(),
    )
}

#[tokio::test]
async fn help_is_generated_from_registered_commands_actions_and_focus() {
    let loaded = fixture_host().await;
    let registry = fixture_registry(&loaded).await;
    let actions = loaded.action_registrations();

    let composer = registry.help_report(&actions, HelpFocus::composer());
    assert_eq!(composer.focus.label(), "composer");
    let composer_lines = composer.lines().join("\n");
    assert!(composer_lines.contains("focus: composer"));
    assert!(composer_lines.contains("/help — Show commands, shortcuts and keyboard controls"));
    assert!(composer_lines.contains("/deploy — Deploy the workspace (needs 1 argument(s)) [ui]"));
    assert!(composer_lines.contains("/compact — Compact the session history"));
    assert!(composer_lines.contains("/theme — Preview and save the terminal color theme [ui]"));

    // Newline is discoverable by the actual control key, and Enter/CR
    // remains the submit key.
    let newline = composer
        .controls
        .iter()
        .find(|control| control.key == NEWLINE_KEY)
        .expect("newline control is listed");
    assert_eq!(NEWLINE_KEY, "ctrl+j");
    assert!(newline.description.contains("newline"));
    assert!(newline.description.contains("Enter or CR submits"));
    assert!(
        composer
            .controls
            .iter()
            .any(|control| control.key == "enter" && control.description.contains("submit"))
    );

    assert!(composer_lines.contains("home — move to the start of the line"));
    assert!(composer_lines.contains("end — move to the end of the line"));
    assert!(composer_lines.contains("up — move up one line, or previous item in an open menu"));
    assert!(composer_lines.contains("down — move down one line, or next item in an open menu"));

    // Global bindings are contextual on composer focus; view-local
    // bindings are listed but marked inactive here.
    assert!(composer_lines.contains("ctrl+c — keyboard-fixture.interrupt (global)"));
    assert!(composer_lines.contains("escape — keyboard-fixture.global_escape (global)"));
    assert!(
        composer_lines
            .contains("keyboard-fixture.inspect [view dock] — local, not active on this focus")
    );
    assert!(!composer_lines.contains("ctrl+f — keyboard-fixture.inspect"));

    // Global shortcut duplicate is reported as tied rather than chosen
    // by registration order.
    assert!(
        composer_lines
            .contains("ctrl+g — keyboard-fixture.dup_a (global, tied: no action invoked)")
    );
    assert!(
        composer_lines
            .contains("ctrl+g — keyboard-fixture.dup_b (global, tied: no action invoked)")
    );
    assert!(composer_lines.contains("keyboard-fixture.unbound — unbound"));

    // Focused view makes its local binding contextual before globals.
    let dock = registry.help_report(&actions, HelpFocus::view(PLUGIN_OWNER, "dock"));
    assert_eq!(dock.focus.label(), "view keyboard-fixture/dock");
    let dock_lines = dock.lines().join("\n");
    assert!(dock_lines.contains("ctrl+f — keyboard-fixture.inspect [view dock] (local)"));
    assert!(dock_lines.contains("ctrl+f — keyboard-fixture.search (global)"));
    assert!(
        dock_lines
            .contains("keyboard-fixture.other [view other_view] — local, not active on this focus")
    );

    // Viewer and picker help describes their own direct controls.
    let viewer = registry
        .help_report(&actions, HelpFocus::Viewer)
        .lines()
        .join("\n");
    assert!(viewer.contains("focus: viewer"));
    assert!(viewer.contains("escape — close the transcript viewer"));
    assert!(viewer.contains("j — scroll forward one row"));
    assert!(viewer.contains("r — reload the current page"));
    assert!(viewer.contains("keyboard-fixture.interrupt — global, not active on this focus"));
    let theme = registry
        .help_report(&actions, HelpFocus::ThemePicker)
        .lines()
        .join("\n");
    assert!(theme.contains("focus: theme picker"));
    assert!(theme.contains("enter — save the selected theme"));
    assert!(theme.contains("escape — cancel preview and restore the prior theme"));
    let model = registry
        .help_report(&actions, HelpFocus::ModelPicker)
        .lines()
        .join("\n");
    assert!(model.contains("focus: model picker"));
    assert!(model.contains("enter — save the selected model as default"));
    assert!(model.contains("ctrl+s — save the selected model as default"));
    assert!(model.contains("ctrl+p — close the picker, cycle provider, and save as default"));
    assert!(model.contains("escape — dismiss the picker and the submitted command"));
}

#[tokio::test]
async fn help_is_order_independent_for_definitions_and_actions() {
    let loaded = fixture_host().await;
    let registry = fixture_registry(&loaded).await;
    let actions = loaded.action_registrations();
    let defs = registry.definitions().to_vec();

    let forward = help_report(&defs, &actions, HelpFocus::composer());
    let mut reversed_defs = defs;
    reversed_defs.reverse();
    let mut reversed_actions = actions;
    reversed_actions.reverse();
    let reversed = help_report(&reversed_defs, &reversed_actions, HelpFocus::composer());

    assert_eq!(forward, reversed);
    assert_eq!(forward.lines(), reversed.lines());
}

#[tokio::test]
async fn help_builtin_uses_registry_dispatch_without_duplicate_execution() {
    let loaded = fixture_host().await;
    let registry = fixture_registry(&loaded).await;
    let definition = registry.definition("/help").expect("help is registered");
    assert_eq!(definition.name, "help");
    assert_eq!(definition.target, CommandTarget::Frontend);
    assert!(definition.builtin);
    assert_eq!(definition.owner, "builtin");

    assert_eq!(
        registry
            .invoke_frontend("help", &[], None)
            .await
            .expect("frontend dispatch succeeds"),
        FrontendInvokeOutcome::Handled {
            replacement_draft: None
        }
    );
    assert_eq!(
        registry
            .invoke("help", &[])
            .await
            .expect("session dispatch is unavailable, not an error"),
        InvokeOutcome::Unavailable
    );
    assert!(
        builtin_definitions()
            .iter()
            .any(|definition| definition.name == "help")
    );
}

#[tokio::test]
async fn composer_precedence_covers_escape_interrupt_view_menu_and_ties() {
    let loaded = fixture_host().await;
    let mut composer = Composer::new();
    let composer_ctx = RouteContext::composer();

    // A literal LF is inserted by default editing, while Enter submits.
    let newline = KeyStroke::character('\n');
    assert_eq!(composer.apply_default_key(&newline), DefaultAction::Edited);
    assert_eq!(composer.draft(), "\n");
    composer.load_draft("alpha", 5);
    let enter = KeyStroke::from_input_event(&InputEvent::Enter).expect("enter is a key");
    assert_eq!(
        composer.route_key(&loaded, &enter, &composer_ctx).await,
        RouteOutcome::Submit
    );
    assert_eq!(composer.draft(), "alpha");

    // Menu Escape is handled by the focused component and stops before
    // the global shortcut stage (so global_escape cannot run).
    composer.set_suggestions(
        vec![mote::terminal::frontend::composer::Suggestion::new(
            "alpha", "test",
        )],
        true,
    );
    let escape = KeyStroke::from_input_event(&InputEvent::Escape).expect("escape is a key");
    assert_eq!(
        composer.route_key(&loaded, &escape, &composer_ctx).await,
        RouteOutcome::MenuHandled(MenuAction::Dismiss)
    );
    assert!(!composer.menu().open);
    assert_eq!(composer.draft(), "alpha");

    // Interrupt reaches the global action through its key translation.
    let interrupt =
        KeyStroke::from_input_event(&InputEvent::InterruptKey).expect("interrupt is a key");
    assert_eq!(interrupt.key, "ctrl+c");
    match composer.route_key(&loaded, &interrupt, &composer_ctx).await {
        RouteOutcome::ViewAction(action) => {
            assert_eq!(action.action_name, "interrupt");
            assert_eq!(action.scope, ActionScope::Global);
        }
        other => panic!("expected global interrupt action, got {other:?}"),
    }

    // Focused view local binding wins over the higher-priority global
    // binding for the same key.
    let dock_ctx = RouteContext::view(ViewFocus::new(PLUGIN_OWNER, "dock"));
    match composer
        .route_key(&loaded, &KeyStroke::new("ctrl+f"), &dock_ctx)
        .await
    {
        RouteOutcome::ViewAction(action) => {
            assert_eq!(action.action_name, "inspect");
            assert_eq!(action.scope, ActionScope::Local);
        }
        other => panic!("expected local view action, got {other:?}"),
    }

    // A duplicate global shortcut warns and invokes neither action.
    match composer
        .route_key(&loaded, &KeyStroke::new("ctrl+g"), &composer_ctx)
        .await
    {
        RouteOutcome::ShortcutTie {
            stage: ShortcutStage::Global,
            resolution:
                ShortcutResolution::Tie {
                    key,
                    candidates,
                    warning,
                },
        } => {
            assert_eq!(key, "ctrl+g");
            assert_eq!(candidates.len(), 2);
            assert!(warning.contains("tied"), "warning: {warning}");
            assert!(warning.contains("dup_a"), "warning: {warning}");
            assert!(warning.contains("dup_b"), "warning: {warning}");
            assert!(warning.contains("no action invoked"), "warning: {warning}");
        }
        other => panic!("expected global shortcut tie, got {other:?}"),
    }

    // The real UI bridge surfaces the same tie warning and invokes no
    // action.
    let mut core = TerminalCore::new(80, 24);
    let mut bridge = UiBridge::new();
    bridge.sync_host(Some(Arc::clone(&loaded)), &mut core);
    let tie_event = InputEvent::Key(KeyStroke::new("ctrl+g"));
    let effects = bridge
        .route_input(&mut core, &tie_event)
        .await
        .expect("the bridge handles the tied key");
    assert!(!effects.is_empty(), "tie warning redraws live");
    let frame = bridge
        .compose_live_frame(&core)
        .iter()
        .map(|line| line.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    let flat = frame.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        flat.contains(
            "shortcut 'ctrl+g' is tied between keyboard-fixture.dup_a, keyboard-fixture.dup_b; no action invoked"
        ),
        "{frame}"
    );
}

#[test]
fn escape_never_interrupts_and_picker_cancel_is_not_quit() {
    let mut core = TerminalCore::new(40, 10);
    for ch in "draft".chars() {
        let _ = core.on_input(InputEvent::Char(ch));
    }
    let _ = core.on_input(InputEvent::Char('\n'));
    for ch in "next".chars() {
        let _ = core.on_input(InputEvent::Char(ch));
    }
    assert_eq!(
        core.draft(),
        "draft\nnext",
        "an LF inserts a newline in the draft"
    );
    let effects = core.on_input(InputEvent::Escape);
    assert!(core.draft().is_empty());
    assert!(!effects.contains(&Effect::Quit));
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, Effect::Interrupt(_)))
    );

    core.open_theme_picker(
        vec!["default-dark".to_string(), "default-light".to_string()],
        "default-dark",
    );
    let effects = core.on_input(InputEvent::Escape);
    assert!(core.theme_picker().is_none());
    assert!(!effects.contains(&Effect::Quit));
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, Effect::Interrupt(_)))
    );

    core.open_theme_picker(
        vec!["default-dark".to_string(), "default-light".to_string()],
        "default-dark",
    );
    let effects = core.on_input(InputEvent::InterruptKey);
    assert!(core.theme_picker().is_none());
    assert!(!effects.contains(&Effect::Quit));
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, Effect::Interrupt(_)))
    );
}

#[test]
fn help_report_without_actions_states_no_shortcuts() {
    let defs: Vec<CommandDefinition> = builtin_definitions();
    let report = help_report(&defs, &[], HelpFocus::composer());
    let lines = report.lines();
    let shortcuts_index = lines
        .iter()
        .position(|line| line == "shortcuts here:")
        .expect("shortcut section");
    assert_eq!(lines[shortcuts_index + 1], "  (none)");
    let empty: BTreeMap<String, String> = BTreeMap::new();
    let registry = CommandRegistry::new(BuiltinHandlers::default(), Vec::new(), &empty);
    assert_eq!(registry.help_lines(&[], HelpFocus::composer()), lines);
}

const REPLACEMENT_SOURCE: &str = r#"
return { setup = function()
    mote.register_command({
        name = "help",
        description = "Plugin help replacement",
        target = "frontend",
        handler = function(_call) return "plugin help draft" end,
    })
end }
"#;

fn user_record(pos: Pos, text: &str) -> Record {
    Record {
        pos,
        entry: Entry::User(text.to_string()),
    }
}

fn command_registry(loaded: &Arc<Loaded>) -> Arc<CommandRegistry> {
    let host = loaded.host.clone();
    let services = Arc::new(move || {
        HostServices::new(
            host.generation(),
            host.cancel_token(),
            Arc::new(CharEstimator),
        )
    });
    Arc::new(loaded.command_registry(BuiltinHandlers::default(), services))
}

struct EmptyLive;

impl LiveSource for EmptyLive {
    fn recv(&mut self) -> Pending<'_, Option<LiveEvent>> {
        Box::pin(async { None })
    }
}

struct LoopPort {
    host: Arc<Loaded>,
    registry: Arc<CommandRegistry>,
    definitions: Vec<CommandDefinition>,
    turn: Option<TurnId>,
    snapshot_through: Pos,
    records: Vec<Record>,
    page_size: usize,
    first_page_gate: Option<Arc<tokio::sync::Notify>>,
    page_requests: Arc<Mutex<Vec<Pos>>>,
    interrupts: Arc<Mutex<Vec<TurnId>>>,
    ui_calls: Arc<Mutex<Vec<String>>>,
}

impl LoopPort {
    fn new(loaded: Arc<Loaded>, registry: Arc<CommandRegistry>) -> LoopPort {
        let definitions = registry.definitions().to_vec();
        LoopPort {
            host: loaded,
            registry,
            definitions,
            turn: None,
            snapshot_through: 0,
            records: Vec::new(),
            page_size: 64,
            first_page_gate: None,
            page_requests: Arc::new(Mutex::new(Vec::new())),
            interrupts: Arc::new(Mutex::new(Vec::new())),
            ui_calls: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

impl SessionPort for LoopPort {
    fn attach(&self) -> Pending<'_, ResultOf<Attached>> {
        let snapshot = Snapshot {
            session: Some("keyboard-loop".to_string()),
            turn: self.turn,
            phase: if self.turn.is_some() {
                Phase::Running
            } else {
                Phase::Idle
            },
            step: u64::from(self.turn.is_some()),
            attempt: u64::from(self.turn.is_some()),
            through: self.snapshot_through,
            confirmed_through: self.snapshot_through,
            pending_input: Vec::new(),
            partial_reply: String::new(),
            provisional_tool: None,
            calls: Vec::new(),
            effort: Default::default(),
        };
        Box::pin(async move {
            Ok(Attached {
                snapshot,
                source: Box::new(EmptyLive),
            })
        })
    }

    fn page(
        &self,
        _session: Option<String>,
        _through: Pos,
        cursor: Pos,
        _limit: usize,
    ) -> Pending<'_, ResultOf<Page>> {
        self.page_requests.lock().unwrap().push(cursor);
        let gate = (cursor == 1)
            .then(|| self.first_page_gate.clone())
            .flatten();
        let records: Vec<Record> = self
            .records
            .iter()
            .filter(|record| record.pos >= cursor)
            .take(self.page_size)
            .cloned()
            .collect();
        let next = records.last().and_then(|last| {
            self.records
                .iter()
                .any(|record| record.pos > last.pos)
                .then_some(last.pos + 1)
        });
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.notified().await;
            }
            Ok(Page { records, next })
        })
    }

    fn invoke(&self, _name: &str, _arguments: Vec<String>) -> Pending<'_, ResultOf<InvokeOutcome>> {
        Box::pin(async { Ok(InvokeOutcome::Handled) })
    }

    fn command_definitions(&self) -> Pending<'_, ResultOf<Vec<CommandDefinition>>> {
        let definitions = self.definitions.clone();
        Box::pin(async move { Ok(definitions) })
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
        name: &str,
        arguments: Vec<String>,
        draft: String,
    ) -> Pending<'_, ResultOf<Option<String>>> {
        self.ui_calls.lock().unwrap().push(name.to_string());
        let registry = Arc::clone(&self.registry);
        let name = name.to_string();
        Box::pin(async move {
            match registry
                .invoke_frontend(&name, &arguments, Some(&draft))
                .await?
            {
                FrontendInvokeOutcome::Handled { replacement_draft } => Ok(replacement_draft),
                FrontendInvokeOutcome::MissingArgs => {
                    Err(Fault::Invalid(format!("/{name} needs arguments")))
                }
                FrontendInvokeOutcome::Unavailable => {
                    Err(Fault::Invalid(format!("/{name} unavailable")))
                }
            }
        })
    }

    fn prompt(&self, _text: String) -> Pending<'_, ResultOf<ControlReply>> {
        Box::pin(async { Ok(ControlReply::Started(1)) })
    }

    fn steer(&self, turn: TurnId, _text: String) -> Pending<'_, ResultOf<ControlReply>> {
        Box::pin(async move { Ok(ControlReply::Queued(turn)) })
    }

    fn followup(&self, _text: String) -> Pending<'_, ResultOf<ControlReply>> {
        Box::pin(async { Ok(ControlReply::QueuedForLater) })
    }

    fn interrupt(&self, turn: TurnId) -> Pending<'_, ResultOf<ControlReply>> {
        self.interrupts.lock().unwrap().push(turn);
        Box::pin(async move { Ok(ControlReply::Stopping(turn)) })
    }

    fn resume_followups(&self) -> Pending<'_, ResultOf<()>> {
        Box::pin(async { Ok(()) })
    }

    fn remove_followup(&self, _index: usize) -> Pending<'_, ResultOf<String>> {
        Box::pin(async { Ok(String::new()) })
    }

    fn ui_host(&self) -> Option<Arc<Loaded>> {
        Some(Arc::clone(&self.host))
    }
}

#[derive(Clone)]
struct ControlledInput {
    events: Arc<Mutex<VecDeque<InputEvent>>>,
    notify: Arc<tokio::sync::Notify>,
    closed: Arc<AtomicBool>,
}

impl ControlledInput {
    fn new() -> ControlledInput {
        ControlledInput {
            events: Arc::new(Mutex::new(VecDeque::new())),
            notify: Arc::new(tokio::sync::Notify::new()),
            closed: Arc::new(AtomicBool::new(false)),
        }
    }

    fn push(&self, event: InputEvent) {
        self.events.lock().unwrap().push_back(event);
        self.notify.notify_one();
    }

    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }
}

impl InputSource for ControlledInput {
    fn next(&mut self) -> Pending<'_, Option<InputEvent>> {
        let events = Arc::clone(&self.events);
        let notify = Arc::clone(&self.notify);
        let closed = Arc::clone(&self.closed);
        Box::pin(async move {
            loop {
                let notified = notify.notified();
                tokio::pin!(notified);
                let _ = notified.as_mut().enable();
                let event = events.lock().unwrap().pop_front();
                if let Some(event) = event {
                    return Some(event);
                }
                if closed.load(Ordering::SeqCst) {
                    return None;
                }
                notified.await;
            }
        })
    }
}

fn loop_config(width: u16, height: u16) -> LoopConfig {
    LoopConfig {
        width,
        height,
        tick_interval: Duration::from_secs(3600),
    }
}

fn typed_plain(typed: &[mote::terminal::TypedTraceEntry]) -> String {
    typed
        .iter()
        .flat_map(|entry| entry.lines.iter())
        .map(|line| line.plain_text())
        .collect::<Vec<_>>()
        .join("\n")
}

fn viewer_plain(typed: &[mote::terminal::TypedTraceEntry]) -> String {
    typed
        .iter()
        .rev()
        .find(|entry| entry.kind == WriteKind::Viewer)
        .map(|entry| {
            entry
                .lines
                .iter()
                .map(|line| line.plain_text())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

fn viewer_frame_count(typed: &Arc<Mutex<Vec<mote::terminal::TypedTraceEntry>>>) -> usize {
    typed
        .lock()
        .unwrap()
        .iter()
        .filter(|entry| entry.kind == WriteKind::Viewer)
        .count()
}

async fn wait_for_condition(mut condition: impl FnMut() -> bool, label: &str) -> bool {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if condition() {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .is_ok()
        || {
            panic!("timed out waiting for {label}");
        }
}

async fn run_port(
    port: LoopPort,
    inputs: Vec<InputEvent>,
    width: u16,
    height: u16,
) -> Vec<mote::terminal::TypedTraceEntry> {
    let clock = Arc::new(ManualClock::new());
    let sink = CaptureSink::new(clock.clone());
    let typed = sink.typed_trace_handle();
    run_terminal(
        Arc::new(port),
        QueueInput::new(inputs),
        sink,
        clock,
        loop_config(width, height),
    )
    .await
    .expect("fixture loop completes");
    typed.lock().unwrap().clone()
}

#[tokio::test]
async fn actual_loop_help_renders_registered_commands_and_actions() {
    let loaded = fixture_host().await;
    let registry = command_registry(&loaded);
    let expected = registry
        .help_report(&loaded.action_registrations(), HelpFocus::composer())
        .lines()
        .join("\n");
    assert!(expected.contains("focus: composer"));
    let port = LoopPort::new(Arc::clone(&loaded), registry);

    let mut inputs: Vec<InputEvent> = "/help".chars().map(InputEvent::Char).collect();
    // First Enter accepts the open slash-command suggestion; the second
    // submits the completed command.
    inputs.push(InputEvent::Enter);
    inputs.push(InputEvent::Enter);
    let typed = run_port(port, inputs, 120, 24).await;
    let text = typed_plain(&typed);
    assert!(text.contains("focus: composer"), "{text}");
    assert!(text.contains("/deploy — Deploy the workspace"), "{text}");
    assert!(text.contains("keyboard-fixture.search"), "{text}");
    assert!(text.contains("ctrl+j — insert a newline"), "{text}");
}

#[tokio::test]
async fn actual_loop_plugin_command_replacement_applies_draft_when_builtin_not_selected() {
    let loaded = host::load_with_home(
        None,
        vec![(
            "keyboard-replacement".to_string(),
            REPLACEMENT_SOURCE.to_string(),
        )],
        None,
    )
    .await
    .expect("replacement plugin loads offline")
    .into();
    let registry = command_registry(&loaded);
    let definition = registry.definition("help").expect("help registered");
    assert!(!definition.builtin);
    let port = LoopPort::new(Arc::clone(&loaded), registry);
    let ui_calls = Arc::clone(&port.ui_calls);

    let mut inputs: Vec<InputEvent> = "/help".chars().map(InputEvent::Char).collect();
    // First Enter accepts the open slash-command suggestion; the second
    // submits the completed command.
    inputs.push(InputEvent::Enter);
    inputs.push(InputEvent::Enter);
    let typed = run_port(port, inputs, 100, 20).await;
    assert_eq!(*ui_calls.lock().unwrap(), ["help"]);
    let text = typed_plain(&typed);
    assert!(text.contains("plugin help draft"), "{text}");
    assert!(!text.contains("focus: composer"), "{text}");
}

#[tokio::test]
async fn actual_loop_explicit_builtin_command_does_not_invoke_plugin_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let init = dir.path().join("init.lua");
    std::fs::write(
        &init,
        r#"mote.extensions.use("command.help", "builtin") return {}"#,
    )
    .unwrap();
    let loaded = host::load_with_home(
        Some(&init),
        vec![(
            "keyboard-replacement".to_string(),
            REPLACEMENT_SOURCE.to_string(),
        )],
        None,
    )
    .await
    .expect("builtin selection loads offline")
    .into();
    let registry = command_registry(&loaded);
    let definition = registry.definition("help").expect("help registered");
    assert!(definition.builtin);
    let port = LoopPort::new(Arc::clone(&loaded), registry);
    let ui_calls = Arc::clone(&port.ui_calls);

    let mut inputs: Vec<InputEvent> = "/help".chars().map(InputEvent::Char).collect();
    // First Enter accepts the open slash-command suggestion; the second
    // submits the completed command.
    inputs.push(InputEvent::Enter);
    inputs.push(InputEvent::Enter);
    let typed = run_port(port, inputs, 100, 20).await;
    assert_eq!(*ui_calls.lock().unwrap(), ["help"]);
    let text = typed_plain(&typed);
    assert!(!text.contains("plugin help draft"), "{text}");
    assert!(text.contains("/help done"), "{text}");
}

#[tokio::test]
async fn actual_loop_escape_and_interrupt_route_through_host_actions() {
    let loaded = fixture_host().await;
    let registry = command_registry(&loaded);
    let mut port = LoopPort::new(loaded, registry);
    port.turn = Some(7);
    let interrupts = Arc::clone(&port.interrupts);

    let mut inputs: Vec<InputEvent> = "draft".chars().map(InputEvent::Char).collect();
    inputs.push(InputEvent::Escape);
    inputs.push(InputEvent::InterruptKey);
    let typed = run_port(port, inputs, 100, 20).await;
    assert_eq!(*interrupts.lock().unwrap(), [7]);
    let live = typed
        .iter()
        .filter(|entry| entry.kind == WriteKind::Live)
        .map(|entry| {
            entry
                .lines
                .iter()
                .map(|line| line.plain_text())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .collect::<Vec<_>>();
    assert!(
        live.iter().any(|frame| frame.contains("draft")),
        "Escape preserves the draft; frames: {live:?}"
    );
    assert!(
        live.iter().all(|frame| !frame.contains("focus: composer")),
        "global_escape does not run hidden help"
    );
}

fn viewer_port(loaded: Arc<Loaded>, registry: Arc<CommandRegistry>) -> LoopPort {
    let mut port = LoopPort::new(loaded, registry);
    port.snapshot_through = 0;
    port.page_size = 2;
    port.records = vec![
        user_record(1, "reply one"),
        user_record(2, "reply two"),
        user_record(3, "reply three"),
        user_record(4, "reply four"),
    ];
    port
}

#[tokio::test]
async fn actual_loop_viewer_pages_after_reply_and_page_up_returns() {
    let loaded = fixture_host().await;
    let registry = command_registry(&loaded);
    let port = viewer_port(loaded, registry);
    let requests = Arc::clone(&port.page_requests);
    let clock = Arc::new(ManualClock::new());
    let sink = CaptureSink::new(clock.clone());
    let typed = sink.typed_trace_handle();
    let input = ControlledInput::new();
    let task = tokio::spawn(run_terminal(
        Arc::new(port),
        input.clone(),
        sink,
        clock,
        loop_config(80, 12),
    ));

    input.push(InputEvent::OpenViewer);
    assert!(
        wait_for_condition(
            || requests.lock().unwrap().as_slice() == [1] && viewer_frame_count(&typed) >= 2,
            "first viewer page"
        )
        .await
    );
    assert!(
        viewer_plain(&typed.lock().unwrap()).contains("reply one"),
        "{}",
        viewer_plain(&typed.lock().unwrap())
    );

    input.push(InputEvent::PageDown);
    assert!(
        wait_for_condition(
            || requests.lock().unwrap().contains(&3)
                && viewer_plain(&typed.lock().unwrap()).contains("reply three"),
            "second viewer page"
        )
        .await
    );
    assert_eq!(*requests.lock().unwrap(), [1, 3]);

    input.push(InputEvent::PageUp);
    assert!(
        wait_for_condition(
            || viewer_plain(&typed.lock().unwrap()).contains("reply one")
                && viewer_frame_count(&typed) >= 5,
            "page up returns to first page"
        )
        .await
    );
    assert_eq!(*requests.lock().unwrap(), [1, 3, 1]);
    input.close();
    task.await
        .expect("loop task joins")
        .expect("loop exits cleanly");
}

#[tokio::test]
async fn actual_loop_viewer_pagedown_before_reply_is_preserved() {
    let loaded = fixture_host().await;
    let registry = command_registry(&loaded);
    let mut port = viewer_port(loaded, registry);
    let gate = Arc::new(tokio::sync::Notify::new());
    port.first_page_gate = Some(Arc::clone(&gate));
    let requests = Arc::clone(&port.page_requests);
    let clock = Arc::new(ManualClock::new());
    let sink = CaptureSink::new(clock.clone());
    let typed = sink.typed_trace_handle();
    let input = ControlledInput::new();
    let task = tokio::spawn(run_terminal(
        Arc::new(port),
        input.clone(),
        sink,
        clock,
        loop_config(80, 12),
    ));

    input.push(InputEvent::OpenViewer);
    input.push(InputEvent::PageDown);
    assert!(
        wait_for_condition(
            || requests.lock().unwrap().as_slice() == [1] && viewer_frame_count(&typed) >= 2,
            "page request while delayed and PageDown handled"
        )
        .await
    );
    gate.notify_one();
    let next_requested = tokio::time::timeout(Duration::from_millis(500), async {
        loop {
            if requests.lock().unwrap().contains(&3) {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .is_ok();
    input.close();
    task.await
        .expect("loop task joins")
        .expect("loop exits cleanly");
    assert!(
        next_requested,
        "PageDown pressed before page one arrived was lost; requests: {:?}",
        requests.lock().unwrap()
    );
}

#[tokio::test]
async fn actual_loop_narrow_viewer_header_keeps_control_hints() {
    let loaded = fixture_host().await;
    let registry = command_registry(&loaded);
    for width in [28, 44, 80] {
        let mut port = LoopPort::new(Arc::clone(&loaded), registry.clone());
        port.snapshot_through = 0;
        let typed = run_port(port, vec![InputEvent::OpenViewer], width, 10).await;
        let viewer = typed
            .iter()
            .rev()
            .find(|entry| entry.kind == WriteKind::Viewer)
            .expect("viewer frame emitted")
            .lines
            .clone();
        let laid_out: Vec<TypedLine> =
            layout_styled_lines(&viewer, usize::from(width), &DefaultPalette);
        let text = laid_out
            .iter()
            .map(|line| line.text().trim_end().to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("[viewer #1]"), "{width}: {text}");
        assert!(
            text.contains("PgUp"),
            "{width} control hint clipped: {text}"
        );
        assert!(
            text.contains("PgDn"),
            "{width} control hint clipped: {text}"
        );
        assert!(
            text.contains("pages"),
            "{width} control hint clipped: {text}"
        );
    }
}
