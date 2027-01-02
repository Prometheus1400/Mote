//! Phase 8G offline keyboard and `/help` interactions.
//!
//! Exercises generated help from the real extension host, input
//! precedence at the composer boundary (Escape, interrupt, focused
//! views, menus and ties), and CR/LF handling. No provider or network
//! is involved.

use mote::clients::port::{Attached, LiveSource, SessionPort};

use mote::contracts::UserText;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mote::contracts::{
    ControlReply, Fault, LiveEvent, Page, Pending, Phase, Pos, Record, ResultOf, Snapshot, TurnId,
};

use mote::clients::tui::composer::{
    Composer, DefaultAction, KeyStroke, MenuAction, RouteContext, RouteOutcome, ShortcutResolution,
    ShortcutStage, ViewFocus,
};
use mote::clients::tui::help::{HelpFocus, help_report};
use mote::clients::tui::input::{InputEvent, NEWLINE_KEY, QueueInput};
use mote::clients::tui::ui::UiBridge;
use mote::clients::tui::{
    CaptureSink, Effect, LoopConfig, ManualClock, TerminalCore, WriteKind, run_terminal,
};
use mote::commands::{
    BuiltinHandlers, CommandDefinition, CommandRegistry, CommandTarget, FrontendInvokeOutcome,
    builtin_definitions,
};
use mote::contracts::CharEstimator;
use mote::contracts::{ActionScope, InvokeOutcome};
use mote::extensions::host::{self, Loaded};
use mote::extensions::runtime::HostServices;

const PLUGIN_OWNER: &str = "keyboard-fixture";
const PLUGIN_SOURCE: &str = r#"
return { setup = function()
    mote.commands.register({
        name = "deploy",
        description = "Deploy the workspace",
        target = "frontend",
        required_args = 1,
        completions = { "staging", "prod" },
        handler = function(call) return nil end,
    })
    mote.ui.register_view({
        id = "dock",
        area = "above-composer",
        focusable = true,
        render = function() return { lines = {} } end,
    })
    mote.ui.register_action("inspect", function() return "inspected" end, {
        view = "dock", scope = "local", shortcut = "ctrl+f", priority = 1,
    })
    mote.ui.register_action("other", function() return "other" end, {
        view = "other_view", scope = "local", shortcut = "ctrl+f", priority = 1,
    })
    mote.ui.register_action("search", function() return "searched" end, {
        scope = "global", shortcut = "ctrl+f", priority = 9,
    })
    mote.ui.register_action("interrupt", function() return "interrupted" end, {
        scope = "global", shortcut = "Ctrl+C",
    })
    mote.ui.register_action("global_escape", function() return "global escape" end, {
        scope = "global", shortcut = "esc",
    })
    mote.ui.register_action("dup_a", function() return "a" end, {
        scope = "global", shortcut = "ctrl+g",
    })
    mote.ui.register_action("dup_b", function() return "b" end, {
        scope = "global", shortcut = "ctrl+g",
    })
    mote.ui.register_action("unbound", function() return "unbound" end, {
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

fn fixture_registry(loaded: &host::Loaded) -> CommandRegistry {
    CommandRegistry::new(
        BuiltinHandlers::default(),
        loaded.command_registrations(),
        &loaded.command_explicit_choices(),
    )
}

#[tokio::test]
async fn help_is_generated_from_registered_commands_actions_and_focus() {
    let loaded = fixture_host().await;
    let registry = fixture_registry(&loaded);
    let actions = loaded.action_registrations();

    let composer = help_report(registry.definitions(), &actions, HelpFocus::composer());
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
    let dock = help_report(
        registry.definitions(),
        &actions,
        HelpFocus::view(PLUGIN_OWNER, "dock"),
    );
    assert_eq!(dock.focus.label(), "view keyboard-fixture/dock");
    let dock_lines = dock.lines().join("\n");
    assert!(dock_lines.contains("ctrl+f — keyboard-fixture.inspect [view dock] (local)"));
    assert!(dock_lines.contains("ctrl+f — keyboard-fixture.search (global)"));
    assert!(
        dock_lines
            .contains("keyboard-fixture.other [view other_view] — local, not active on this focus")
    );

    // Picker help describes its own direct controls.
    let theme = help_report(registry.definitions(), &actions, HelpFocus::ThemePicker)
        .lines()
        .join("\n");
    assert!(theme.contains("focus: theme picker"));
    assert!(theme.contains("keyboard-fixture.interrupt — global, not active on this focus"));
    assert!(theme.contains("enter — save the selected theme"));
    assert!(theme.contains("escape — cancel preview and restore the prior theme"));
    let model = help_report(registry.definitions(), &actions, HelpFocus::ModelPicker)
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
    let registry = fixture_registry(&loaded);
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
    let registry = fixture_registry(&loaded);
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
        vec![mote::clients::tui::composer::Suggestion::new(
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
    assert!(!effects.is_empty(), "tie warning is committed as a notice");
    // The warning is a notice: it commits to the transcript rather than
    // staying in the live frame.
    let frame = effects
        .iter()
        .flat_map(|effect| match effect {
            mote::clients::tui::core::Effect::Commit(lines) => lines.clone(),
            _ => Vec::new(),
        })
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
fn a_line_feed_adds_a_row_and_leaving_a_picker_never_quits() {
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
    assert_eq!(
        help_report(registry.definitions(), &[], HelpFocus::composer()).lines(),
        lines
    );
}

const REPLACEMENT_SOURCE: &str = r#"
return { setup = function()
    mote.commands.register({
        name = "help",
        description = "Plugin help replacement",
        target = "frontend",
        handler = function(_call) return "plugin help draft" end,
    })
end }
"#;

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
            ended_undelivered: None,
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
            partial_thinking: String::new(),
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

    fn prompt(&self, _text: UserText) -> Pending<'_, ResultOf<ControlReply>> {
        Box::pin(async { Ok(ControlReply::Started(1)) })
    }

    fn steer(&self, turn: TurnId, _text: UserText) -> Pending<'_, ResultOf<ControlReply>> {
        Box::pin(async move { Ok(ControlReply::Queued(turn)) })
    }

    fn followup(&self, _text: UserText) -> Pending<'_, ResultOf<ControlReply>> {
        Box::pin(async { Ok(ControlReply::QueuedForLater) })
    }

    fn interrupt(&self, turn: TurnId) -> Pending<'_, ResultOf<ControlReply>> {
        self.interrupts.lock().unwrap().push(turn);
        Box::pin(async move { Ok(ControlReply::Stopping(turn)) })
    }

    fn resume_followups(&self) -> Pending<'_, ResultOf<()>> {
        Box::pin(async { Ok(()) })
    }

    fn ui_host(&self) -> Option<Arc<Loaded>> {
        Some(Arc::clone(&self.host))
    }
}

fn loop_config(width: u16, height: u16) -> LoopConfig {
    LoopConfig {
        width,
        height,
        tick_interval: Duration::from_secs(3600),
    }
}

fn typed_plain(typed: &[mote::clients::tui::TypedTraceEntry]) -> String {
    typed
        .iter()
        .flat_map(|entry| entry.lines.iter())
        .map(|line| line.plain_text())
        .collect::<Vec<_>>()
        .join("\n")
}

async fn run_port(
    port: LoopPort,
    inputs: Vec<InputEvent>,
    width: u16,
    height: u16,
) -> Vec<mote::clients::tui::TypedTraceEntry> {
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
    let expected = help_report(
        registry.definitions(),
        &loaded.action_registrations(),
        HelpFocus::composer(),
    )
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
    assert!(!text.contains("/help done"), "{text}");
    assert!(
        text.contains("commands"),
        "the help report is the feedback: {text}"
    );
}

#[tokio::test]
async fn rebound_toggle_key_moves_expansion_and_the_default_keys_stop() {
    // The global binding replaces Ctrl+O and F2. Ctrl+T is independent.
    let rebind = r#"return { setup = function()
        mote.ui.register_action("toggle-expanded", function() end, { scope = "global", shortcut = "ctrl+y" })
    end }"#;
    for (pressed, replays) in [
        ("ctrl+y", true),
        ("ctrl+o", false),
        ("ctrl+t", true),
        ("f2", false),
    ] {
        let loaded: Arc<Loaded> = host::load_with_home(
            None,
            vec![("keyboard-toggle".to_string(), rebind.to_string())],
            None,
        )
        .await
        .expect("rebind fixture loads offline")
        .into();
        let registry = command_registry(&loaded);
        let mut port = LoopPort::new(loaded, registry);
        port.snapshot_through = 1;
        port.records = vec![Record {
            pos: 1,
            entry: mote::contracts::Entry::User("hello".into()),
        }];
        let typed = run_port(
            port,
            vec![InputEvent::Key(KeyStroke::named(pressed, None))],
            80,
            24,
        )
        .await;
        let replaced = typed
            .iter()
            .filter(|entry| entry.kind == WriteKind::Replaced)
            .count();
        assert_eq!(
            replaced > 0,
            replays,
            "{pressed}: {replaced} replacement(s)"
        );
    }
}

#[tokio::test]
async fn rebound_thinking_uses_its_condition_and_exposes_visibility_to_the_look() {
    let source = r#"return { setup = function()
        local asked = 0
        mote.ui.register_messages(function(ctx)
            if ctx.role ~= 'thinking' then return '' end
            asked = asked + 1
            return { { spans = { { text = 'Reasoning: ', token = 'message.thinking' } } } }
        end)
        mote.ui.register_status(function(ctx)
            return { 'visibility=' .. tostring(ctx.thinking_visible) .. '; prefix calls=' .. asked }
        end)
        mote.ui.register_action('toggle-thinking', function() end,
            { scope = 'global', shortcut = 'ctrl+y', when = { 'idle' } })
    end }"#;
    for (key, turn, visible) in [
        ("ctrl+t", None, false),
        ("ctrl+y", Some(7), false),
        ("ctrl+y", None, true),
    ] {
        let host: Arc<Loaded> =
            host::load_with_home(None, vec![("thinking-fixture".into(), source.into())], None)
                .await
                .unwrap()
                .into();
        let registry = command_registry(&host);
        let mut port = LoopPort::new(host, registry);
        port.turn = turn;
        port.snapshot_through = 2;
        port.records = vec![
            Record {
                pos: 1,
                entry: mote::contracts::Entry::User("question".into()),
            },
            Record {
                pos: 2,
                entry: mote::contracts::Entry::Assistant(mote::contracts::Reply {
                    text: "plain answer".into(),
                    thinking: "thinking body".into(),
                    calls: vec![],
                    sources: vec![],
                    replay: None,
                    effort: None,
                    metadata: None,
                    usage: None,
                }),
            },
        ];
        let trace = run_port(
            port,
            vec![InputEvent::Key(KeyStroke::named(key, None))],
            80,
            24,
        )
        .await;
        let text = typed_plain(&trace);
        assert!(text.contains("plain answer"), "{key}: {text}");
        assert!(
            text.contains("visibility=false; prefix calls=0"),
            "{key}: {text}"
        );
        assert_eq!(
            text.contains("Reasoning: thinking body"),
            visible,
            "{key}: {text}"
        );
        assert_eq!(
            text.contains("visibility=true; prefix calls=1"),
            visible,
            "{key}: {text}"
        );
    }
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
