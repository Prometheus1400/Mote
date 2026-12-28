//! Phase 8H offline appearance matrix, representative styled-cell goldens,
//! and repeatable ignored visual preview. Every scenario runs the real loop
//! over a fixture SessionPort with a fixed size, manual clock, bundled themes
//! and styling, and no provider, account, model, or shell side effects.

use std::{
    collections::{BTreeSet, VecDeque},
    io::{self, IsTerminal, Write},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use mote::contracts::{
    Call, ChildCallRecord, Entry, ExtensionEntry, LiveEvent, Outcome, Page, Phase, Pos, Preview,
    Record, Reply, ResultOf, SUMMARY_KIND, Snapshot, Status,
};
use mote::extensions::assets::BundledSources;
use mote::extensions::host::{self, Loaded};
use mote::providers::catalog::management::{ModelEntry, ModelKey};
use mote::terminal::frontend::composer::KeyStroke;
use mote::terminal::frontend::theme::{
    BUNDLED_THEME_NAMES, ColorCapability, DEFAULT_THEME, SEMANTIC_TOKENS, ThemeSession,
};
use mote::terminal::{
    Attached, CaptureSink, Color, InputEvent, LoopConfig, ManualClock, Palette, QueueInput,
    ResolvedStyle, SessionPort, StyledLine, TypedTraceEntry, WriteKind, run_terminal_with_theme,
    tokens,
};

#[allow(dead_code)]
#[path = "terminal_appearance/fixtures.rs"]
mod fixtures;
use fixtures::{SnapshotCell, snapshot_cells};

fn ctrl_o() -> InputEvent {
    InputEvent::Key(KeyStroke::named("ctrl+o", None))
}

const SCENARIO_COUNT: usize = 14;
const COMMITTED_SAMPLE_ROWS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FrameKind {
    Live,
    /// The Ctrl+O expanded replay of the committed transcript.
    Expanded,
}

struct Scenario {
    name: &'static str,
    note: &'static str,
    fresh: bool,
    records: Vec<Record>,
    events: Vec<LiveEvent>,
    inputs: Vec<InputEvent>,
    kind: FrameKind,
    expected: &'static [&'static str],
    absent: &'static [&'static str],
    expected_tokens: &'static [&'static str],
}

fn user(pos: Pos, text: &str) -> Record {
    Record {
        pos,
        entry: Entry::User(text.to_string()),
    }
}

fn assistant(pos: Pos, text: &str, calls: Vec<Call>) -> Record {
    Record {
        pos,
        entry: Entry::Assistant(Reply {
            thinking: String::new(),
            sources: Vec::new(),
            effort: None,
            replay: None,
            text: text.to_string(),
            calls,
            usage: None,
            metadata: None,
        }),
    }
}

fn tool(pos: Pos, outcome: Outcome) -> Record {
    Record {
        pos,
        entry: Entry::Tool(outcome),
    }
}

fn keys(text: &str) -> Vec<InputEvent> {
    text.chars().map(InputEvent::Char).collect()
}

fn overview() -> mote::terminal::frontend::picker::ProviderOverview {
    let local = ModelKey::new("local", None, "test-model");
    let other = ModelKey::new("remote", Some("work".to_string()), "other-model");
    mote::terminal::frontend::picker::ProviderOverview {
        typed: Vec::new(),
        entries: vec![
            ModelEntry {
                key: local.clone(),
                provider: "local".to_string(),
                account_label: None,
                available: true,
            },
            ModelEntry {
                key: other,
                provider: "remote".to_string(),
                account_label: Some("work".to_string()),
                available: false,
            },
        ],
        default_model: Some(local.clone()),
        preferred: vec![local.clone()],
        current_model: Some(local),
    }
}

fn base_history() -> Vec<Record> {
    vec![
        user(1, "hello appearance"),
        assistant(2, "fixture reply", Vec::new()),
    ]
}

fn all_scenarios() -> Vec<Scenario> {
    let mut scenarios = vec![
        Scenario {
            name: "empty_startup",
            note: "fresh empty session shows the compact startup dashboard above the composer",
            fresh: true,
            records: Vec::new(),
            events: Vec::new(),
            inputs: Vec::new(),
            kind: FrameKind::Live,
            expected: &[
                "Mote ",
                "model  none connected",
                "/login connect a model   /help commands",
                "▏ Write a message…",
            ],
            absent: &["> ", "────"],
            expected_tokens: &[
                tokens::COMPOSER_PROMPT,
                tokens::COMPOSER_PLACEHOLDER,
                tokens::ACCENT,
            ],
        },
        Scenario {
            name: "idle",
            note: "committed fixture history, idle composer",
            fresh: false,
            records: base_history(),
            events: Vec::new(),
            inputs: Vec::new(),
            kind: FrameKind::Live,
            expected: &["▏ Write a message…"],
            absent: &["> ", "────"],
            expected_tokens: &[tokens::COMPOSER_PROMPT, tokens::COMPOSER_PLACEHOLDER],
        },
        Scenario {
            name: "multiline_draft",
            note: "Paste draft containing newlines and wide graphemes",
            fresh: false,
            records: Vec::new(),
            events: Vec::new(),
            inputs: vec![InputEvent::Paste(
                "first line\nsecond line\nwide 你好".to_string(),
            )],
            kind: FrameKind::Live,
            expected: &["first line", "second line", "wide 你好"],
            absent: &["first line second line"],
            expected_tokens: &[tokens::COMPOSER_PROMPT],
        },
        Scenario {
            name: "streaming",
            note: "Accepted user record plus live Preview text, then Tick",
            fresh: false,
            records: Vec::new(),
            events: vec![
                LiveEvent::Accepted {
                    turn: 1,
                    record: user(1, "stream this"),
                },
                LiveEvent::Preview {
                    turn: 1,
                    step: 1,
                    attempt: 1,
                    preview: Preview::Text("streaming reply still arriving".to_string()).into(),
                },
            ],
            inputs: vec![InputEvent::Tick],
            kind: FrameKind::Live,
            expected: &[
                "streaming reply still arriving",
                "working · step 1",
                "Write a message…",
            ],
            absent: &[],
            expected_tokens: &[tokens::MESSAGE_ASSISTANT],
        },
        Scenario {
            name: "markdown_document",
            note: "Ctrl+O expanded replay of Markdown assistant document",
            fresh: false,
            records: vec![
                user(1, "show markdown"),
                assistant(
                    2,
                    "# Appearance\n\nA **bold** line with `code`\n\n- item one\n- item two",
                    Vec::new(),
                ),
            ],
            events: Vec::new(),
            inputs: vec![ctrl_o()],
            kind: FrameKind::Expanded,
            expected: &["Appearance", "bold", "item two"],
            absent: &[],
            expected_tokens: &[tokens::MARKDOWN_HEADING],
        },
        Scenario {
            name: "successful_edits",
            note: "Ctrl+O expanded replay of assistant edit call and successful tool result",
            fresh: false,
            records: vec![
                user(1, "edit the file"),
                assistant(
                    2,
                    "Applying the edit.",
                    vec![Call {
                        id: "c1".to_string(),
                        name: "edit".to_string(),
                        args: r#"{"path":"src/lib.rs","old":"old","new":"new"}"#.to_string(),
                    }],
                ),
                tool(
                    3,
                    Outcome::new("c1", Status::Succeeded, "edited src/lib.rs"),
                ),
            ],
            events: Vec::new(),
            inputs: vec![ctrl_o()],
            kind: FrameKind::Expanded,
            expected: &["▸ edit src/lib.rs", "edited src/lib.rs"],
            absent: &[],
            expected_tokens: &[tokens::TEXT_MUTED, tokens::DIFF_ADDED, tokens::DIFF_REMOVED],
        },
        Scenario {
            name: "failed_shell",
            note: "Ctrl+O expanded replay of assistant shell call and failed tool result",
            fresh: false,
            records: vec![
                user(1, "run the tests"),
                assistant(
                    2,
                    "Running the shell command.",
                    vec![Call {
                        id: "c2".to_string(),
                        name: "shell".to_string(),
                        args: r#"{"command":"cargo test"}"#.to_string(),
                    }],
                ),
                tool(
                    3,
                    Outcome::new("c2", Status::Failed, "exit status 1: stderr line"),
                ),
            ],
            events: Vec::new(),
            inputs: vec![ctrl_o()],
            kind: FrameKind::Expanded,
            expected: &["✗ shell cargo test", "exit status 1: stderr line"],
            absent: &[],
            expected_tokens: &[tokens::TOOL_ERROR],
        },
        Scenario {
            name: "nested_execution",
            note: "Ctrl+O expanded replay of parent tool outcome with nested child records",
            fresh: false,
            records: vec![
                user(1, "nested calls"),
                assistant(
                    2,
                    "Delegating.",
                    vec![Call {
                        id: "c3".to_string(),
                        name: "shell".to_string(),
                        args: r#"{"command":"delegate"}"#.to_string(),
                    }],
                ),
                tool(
                    3,
                    Outcome {
                        images: Vec::new(),
                        id: "c3".to_string(),
                        status: Status::Succeeded,
                        content: "parent finished".to_string(),
                        children: vec![
                            ChildCallRecord::new("k1", "read", "c3", Status::Succeeded),
                            ChildCallRecord::new("k2", "grep", "c3", Status::Failed),
                        ],
                    },
                ),
            ],
            events: Vec::new(),
            inputs: vec![ctrl_o()],
            kind: FrameKind::Expanded,
            expected: &["parent finished", "• read", "• grep · failed"],
            absent: &[],
            expected_tokens: &[tokens::TOOL_NAME],
        },
    ];

    let mut history = Vec::new();
    for index in 1..=40u64 {
        history.push(user(index * 2 - 1, &format!("history message {index}")));
        history.push(assistant(
            index * 2,
            &format!("history reply {index} with a few words"),
            Vec::new(),
        ));
    }
    scenarios.push(Scenario {
        name: "long_history",
        note: "Ctrl+O expanded replay of over 80 committed history records",
        fresh: false,
        records: history,
        events: Vec::new(),
        inputs: vec![ctrl_o()],
        kind: FrameKind::Expanded,
        expected: &["history message"],
        absent: &[],
        expected_tokens: &[tokens::MESSAGE_USER],
    });

    let mut theme_inputs = keys("/theme");
    theme_inputs.push(InputEvent::Enter);
    scenarios.push(Scenario {
        name: "theme_picker",
        note: "/theme Enter opens the 14-name picker at default-dark",
        fresh: false,
        records: base_history(),
        events: Vec::new(),
        inputs: theme_inputs,
        kind: FrameKind::Live,
        expected: &[
            "theme>",
            "↑↓ preview",
            "default-dark",
            "terminal",
            "rose-pine-dawn",
        ],
        absent: &[],
        expected_tokens: &[tokens::ACCENT, tokens::COMPOSER_PROMPT],
    });

    let mut filter_inputs = keys("/theme");
    filter_inputs.push(InputEvent::Enter);
    filter_inputs.extend(keys("tokyo"));
    scenarios.push(Scenario {
        name: "theme_picker_filtered",
        note: "/theme Enter then navigate-filter query tokyo",
        fresh: false,
        records: base_history(),
        events: Vec::new(),
        inputs: filter_inputs,
        kind: FrameKind::Live,
        expected: &[
            "theme> tokyo",
            "tokyo-night",
            "tokyo-night-storm",
            "Esc cancel",
        ],
        absent: &["rose-pine", "default-dark", "catppuccin"],
        expected_tokens: &[tokens::ACCENT, tokens::TEXT_SECONDARY],
    });

    let mut model_inputs = keys("/models");
    model_inputs.push(InputEvent::Enter);
    scenarios.push(Scenario {
        name: "model_picker",
        note: "/models Enter opens picker from fixture ProviderOverview",
        fresh: false,
        records: Vec::new(),
        events: Vec::new(),
        inputs: model_inputs,
        kind: FrameKind::Live,
        expected: &[
            "Select model",
            "models>",
            "test-model",
            "other-model",
            "⊘ unavailable",
            "[available]",
        ],
        absent: &["[unavailable]", "local · local", "remote · work · remote"],
        expected_tokens: &[tokens::COMPOSER_PROMPT, tokens::COMPOSER_PLACEHOLDER],
    });

    scenarios.push(Scenario {
        name: "compaction",
        note: "Ctrl+O expanded replay around a committed context summary extension entry",
        fresh: false,
        records: vec![
            user(1, "before compaction"),
            assistant(2, "older reply", Vec::new()),
            Record {
                pos: 3,
                entry: Entry::Extension(ExtensionEntry {
                    owner: "context".to_string(),
                    kind: SUMMARY_KIND.to_string(),
                    payload: serde_json::json!({"summary": "earlier work condensed"}),
                }),
            },
            user(4, "after compaction"),
        ],
        events: Vec::new(),
        inputs: vec![ctrl_o()],
        kind: FrameKind::Expanded,
        // The summary record leaves no row, not even the old `owner:kind` label.
        expected: &["after compaction"],
        absent: &["context:summary"],
        expected_tokens: &[tokens::MESSAGE_USER],
    });

    scenarios.push(Scenario {
        name: "interruption",
        note: "Accepted record, live Preview, then Interrupted event",
        fresh: false,
        records: Vec::new(),
        events: vec![
            LiveEvent::Accepted {
                turn: 1,
                record: user(1, "interrupt this"),
            },
            LiveEvent::Preview {
                turn: 1,
                step: 1,
                attempt: 1,
                preview: Preview::Text("partial output".to_string()).into(),
            },
            LiveEvent::Interrupted {
                turn: 1,
                through: 1,
                undelivered: None,
            },
        ],
        inputs: vec![InputEvent::Tick],
        kind: FrameKind::Live,
        // The interrupt is a committed notice; the trace check below sees it.
        expected: &["Write a message…"],
        absent: &["partial output"],
        expected_tokens: &[],
    });

    scenarios
}

struct PreviewSource {
    events: VecDeque<LiveEvent>,
}

impl mote::terminal::LiveSource for PreviewSource {
    fn recv(&mut self) -> mote::contracts::Pending<'_, Option<LiveEvent>> {
        if let Some(event) = self.events.pop_front() {
            return Box::pin(async move { Some(event) });
        }
        Box::pin(async move { None })
    }
}

struct PreviewScriptPort {
    host: Arc<Loaded>,
    records: Vec<Record>,
    events: Vec<LiveEvent>,
    fresh: bool,
}

impl SessionPort for PreviewScriptPort {
    fn attach(&self) -> mote::contracts::Pending<'_, ResultOf<Attached>> {
        let through = self.records.len() as Pos;
        let snapshot = Snapshot {
            ended_undelivered: None,
            session: Some("appearance-preview".to_string()),
            turn: None,
            phase: Phase::Idle,
            step: 0,
            attempt: 0,
            through,
            confirmed_through: through,
            pending_input: Vec::new(),
            partial_reply: String::new(),
            partial_thinking: String::new(),
            provisional_tool: None,
            calls: Vec::new(),
            effort: Default::default(),
        };
        let source = PreviewSource {
            events: self.events.iter().cloned().collect(),
        };
        Box::pin(async move {
            Ok(Attached {
                snapshot,
                source: Box::new(source),
            })
        })
    }

    fn page(
        &self,
        _session: Option<mote::contracts::SessionId>,
        _through: Pos,
        cursor: Pos,
        limit: usize,
    ) -> mote::contracts::Pending<'_, ResultOf<Page>> {
        let records: Vec<Record> = self
            .records
            .iter()
            .filter(|record| record.pos >= cursor)
            .take(limit)
            .cloned()
            .collect();
        let next = (records.len() == limit)
            .then(|| records.last().map(|record| record.pos + 1))
            .flatten();
        Box::pin(async move { Ok(Page { records, next }) })
    }

    fn invoke(
        &self,
        _name: &str,
        _arguments: Vec<String>,
    ) -> mote::contracts::Pending<'_, ResultOf<mote::contracts::InvokeOutcome>> {
        Box::pin(async move { Ok(mote::contracts::InvokeOutcome::Handled) })
    }

    fn command_definitions(
        &self,
    ) -> mote::contracts::Pending<'_, ResultOf<Vec<mote::commands::CommandDefinition>>> {
        Box::pin(async move { Ok(Vec::new()) })
    }

    fn complete_argument(
        &self,
        _name: &str,
        _prefix: &str,
        _preceding: Vec<String>,
    ) -> mote::contracts::Pending<'_, ResultOf<Vec<String>>> {
        Box::pin(async move { Ok(Vec::new()) })
    }

    fn ui_command(
        &self,
        _name: &str,
        _arguments: Vec<String>,
        _draft: String,
    ) -> mote::contracts::Pending<'_, ResultOf<Option<String>>> {
        Box::pin(async move { Ok(None) })
    }

    fn prompt(
        &self,
        _text: String,
    ) -> mote::contracts::Pending<'_, ResultOf<mote::contracts::ControlReply>> {
        Box::pin(async move { Ok(mote::contracts::ControlReply::Started(1)) })
    }

    fn steer(
        &self,
        turn: mote::contracts::TurnId,
        _text: String,
    ) -> mote::contracts::Pending<'_, ResultOf<mote::contracts::ControlReply>> {
        Box::pin(async move { Ok(mote::contracts::ControlReply::Queued(turn)) })
    }

    fn followup(
        &self,
        _text: String,
    ) -> mote::contracts::Pending<'_, ResultOf<mote::contracts::ControlReply>> {
        Box::pin(async move { Ok(mote::contracts::ControlReply::QueuedForLater) })
    }

    fn interrupt(
        &self,
        turn: mote::contracts::TurnId,
    ) -> mote::contracts::Pending<'_, ResultOf<mote::contracts::ControlReply>> {
        Box::pin(async move { Ok(mote::contracts::ControlReply::Stopping(turn)) })
    }

    fn provider_overview(
        &self,
        _refresh: bool,
    ) -> mote::contracts::Pending<'_, ResultOf<mote::terminal::frontend::picker::ProviderOverview>>
    {
        let overview = overview();
        Box::pin(async move { Ok(overview) })
    }

    fn ui_host(&self) -> Option<Arc<Loaded>> {
        Some(Arc::clone(&self.host))
    }

    fn session_fresh(&self) -> bool {
        self.fresh
    }

    fn resume_followups(&self) -> mote::contracts::Pending<'_, ResultOf<()>> {
        Box::pin(async move { Ok(()) })
    }
}

async fn load_appearance_host() -> Arc<Loaded> {
    let specs: Vec<(String, String)> = BundledSources::embedded_only()
        .specs()
        .into_iter()
        .filter(|(owner, _)| owner.starts_with("bundled.theme."))
        .collect();
    let dir = tempfile::tempdir().unwrap();
    let init = dir.path().join("init.lua");
    std::fs::write(
        &init,
        "return { { dir = os.getenv('CARGO_MANIFEST_DIR'), plugins = { 'mote.dashboard', 'mote.tools', { 'mote.ui.presets', opts = { preset = 'quiet' } } } }, { name = os.getenv('CARGO_MANIFEST_DIR') .. '/tests/fixtures/activity_views.lua' } }",
    )
    .unwrap();
    host::load_with_home(Some(&init), specs, None)
        .await
        .expect("bundled appearance host loads offline")
        .into()
}

struct ScenarioRun {
    typed: Vec<TypedTraceEntry>,
    frame: Vec<StyledLine>,
    committed_sample: Vec<StyledLine>,
}

fn sample_committed_rows(lines: &[StyledLine]) -> Vec<StyledLine> {
    if lines.len() <= COMMITTED_SAMPLE_ROWS {
        return lines.to_vec();
    }
    let head = COMMITTED_SAMPLE_ROWS / 2;
    let tail = COMMITTED_SAMPLE_ROWS - head;
    let mut sample = lines[..head].to_vec();
    sample.extend_from_slice(&lines[lines.len() - tail..]);
    sample
}

fn fixed_config(width: u16, height: u16) -> LoopConfig {
    LoopConfig {
        width,
        height,
        tick_interval: Duration::from_secs(3600),
    }
}

async fn run_scenario(
    loaded: &Arc<Loaded>,
    scenario: &Scenario,
    width: u16,
    height: u16,
) -> ScenarioRun {
    let clock = Arc::new(ManualClock::new());
    let sink = CaptureSink::new(clock.clone());
    let typed_handle = sink.typed_trace_handle();
    let port = PreviewScriptPort {
        host: Arc::clone(loaded),
        records: scenario.records.clone(),
        events: scenario.events.clone(),
        fresh: scenario.fresh,
    };
    run_terminal_with_theme(
        Arc::new(port),
        QueueInput::new(scenario.inputs.clone()),
        sink,
        clock,
        fixed_config(width, height),
        None,
        ColorCapability::TrueColor,
    )
    .await
    .unwrap_or_else(|error| panic!("scenario {} failed: {error:?}", scenario.name));
    let typed = typed_handle.lock().unwrap().clone();
    let kind = match scenario.kind {
        FrameKind::Live => WriteKind::Live,
        FrameKind::Expanded => WriteKind::Replaced,
    };
    // A toggle that lands before the initial history commit is folded into
    // that commit, so the expanded view arrives as a committed frame.
    let frame = typed
        .iter()
        .rev()
        .find(|entry| entry.kind == kind)
        .or_else(|| {
            (scenario.kind == FrameKind::Expanded)
                .then(|| {
                    typed
                        .iter()
                        .rev()
                        .find(|entry| entry.kind == WriteKind::Committed)
                })
                .flatten()
        })
        .map(|entry| entry.lines.clone())
        .unwrap_or_else(|| panic!("scenario {} produced no {kind:?} frame", scenario.name));
    let committed: Vec<StyledLine> = typed
        .iter()
        .filter(|entry| entry.kind == WriteKind::Committed)
        .flat_map(|entry| entry.lines.iter().cloned())
        .collect();
    let committed_sample = sample_committed_rows(&committed);
    ScenarioRun {
        typed,
        frame,
        committed_sample,
    }
}

#[tokio::test]
async fn every_look_shows_thinking_and_tool_detail_independently() {
    let specs = BundledSources::embedded_only().specs_for(&["bundled.theme.default-dark"]);
    let mut plan = assistant(
        2,
        "",
        vec![Call {
            id: "call1".into(),
            name: "shell".into(),
            args: r#"{"command":"seq 100"}"#.into(),
        }],
    );
    let Entry::Assistant(reply) = &mut plan.entry else {
        unreachable!()
    };
    reply.thinking = "**provider plan**".into();
    let output: String = (1..=100).map(|n| format!("result row {n:03}\n")).collect();
    let records = vec![
        user(1, "run it"),
        plan,
        tool(3, Outcome::new("call1", Status::Succeeded, output)),
        assistant(4, "final answer", Vec::new()),
    ];
    for preset in [None, Some("quiet"), Some("codex"), Some("claude-code")] {
        let loaded = match preset {
            Some(name) => crate::presets::load(specs.clone(), Some(name))
                .await
                .unwrap(),
            None => host::load_with_home(None, specs.clone(), None)
                .await
                .unwrap(),
        };
        let loaded = Arc::new(loaded);
        for expanded in [false, true] {
            for thinking in [false, true] {
                let mut inputs = Vec::new();
                if expanded {
                    inputs.push(ctrl_o());
                }
                if thinking {
                    inputs.push(InputEvent::Key(KeyStroke::named("ctrl+t", None)));
                }
                let scenario = Scenario {
                    name: "think and expand",
                    note: "",
                    fresh: false,
                    records: records.clone(),
                    events: Vec::new(),
                    inputs,
                    kind: FrameKind::Expanded,
                    expected: &[],
                    absent: &[],
                    expected_tokens: &[],
                };
                let run = run_scenario(&loaded, &scenario, 100, 28).await;
                let frame = plain_frame(&run.frame);
                let description =
                    format!("{preset:?} thinking={thinking} expanded={expanded}:\n{frame}");
                assert!(frame.contains("final answer"), "{description}");
                assert_eq!(frame.contains("provider plan"), thinking, "{description}");
                assert_eq!(
                    frame.contains("Thinking"),
                    thinking && preset != Some("quiet"),
                    "{description}"
                );
                assert!(!frame.contains("**provider plan**"), "{description}");
                assert_eq!(frame.contains("result row 050"), expanded, "{description}");
                if thinking {
                    let styled_plan = match preset {
                        None => "  Thinking\n  provider plan",
                        Some("quiet") => " provider plan",
                        Some("codex") => "• Thinking\n  provider plan",
                        Some("claude-code") => "⏺ Thinking\n  ⎿  provider plan",
                        _ => unreachable!(),
                    };
                    assert!(frame.contains(styled_plan), "{description}");
                    let next = if expanded {
                        "result row 050"
                    } else {
                        "final answer"
                    };
                    assert!(
                        frame.find("provider plan").unwrap() < frame.find(next).unwrap(),
                        "{description}"
                    );
                    assert!(
                        run.frame
                            .iter()
                            .any(|line| line.spans.iter().any(|span| span
                                .text
                                .contains("provider plan")
                                && span.token.as_str() == tokens::MESSAGE_THINKING
                                && span.attributes.bold)),
                        "{description}"
                    );
                }
            }
        }
        assert!(
            loaded.live_diagnostics().is_empty(),
            "{:?}",
            loaded.live_diagnostics()
        );
    }
}

fn trace_has_token(typed: &[TypedTraceEntry], expected: &str) -> bool {
    typed.iter().any(|entry| {
        entry.lines.iter().any(|line| {
            line.spans
                .iter()
                .any(|span| span.token.as_str() == expected)
        })
    })
}

fn expected_backgrounds(_name: &str) -> &'static [&'static str] {
    &["message.userBackground"]
}

fn trace_has_background(typed: &[TypedTraceEntry], expected: &str) -> bool {
    typed.iter().any(|entry| {
        entry.lines.iter().any(|line| {
            line.background
                .as_ref()
                .is_some_and(|token| token.as_str() == expected)
                || line.spans.iter().any(|span| {
                    span.background
                        .as_ref()
                        .is_some_and(|token| token.as_str() == expected)
                })
        })
    })
}

fn plain_frame(frame: &[StyledLine]) -> String {
    frame
        .iter()
        .map(StyledLine::plain_text)
        .collect::<Vec<_>>()
        .join("\n")
}

fn leading_unpainted_blank_rows(frame: &[StyledLine]) -> usize {
    frame
        .iter()
        .take_while(|line| {
            line.spans.is_empty()
                && line.background.is_none()
                && line.alignment == Default::default()
                && line.padding == Default::default()
        })
        .count()
}

fn typed_text(typed: &[TypedTraceEntry]) -> String {
    typed
        .iter()
        .flat_map(|entry| entry.lines.iter())
        .map(StyledLine::plain_text)
        .collect::<Vec<_>>()
        .join("\n")
}

fn format_color(color: Color) -> String {
    match color {
        Color::Default => "default".to_string(),
        Color::Indexed(index) => format!("ansi{index}"),
        Color::Rgb(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
    }
}

fn format_style(style: ResolvedStyle) -> String {
    let mut attributes = Vec::new();
    if style.attributes.bold {
        attributes.push("bold");
    }
    if style.attributes.dim {
        attributes.push("dim");
    }
    if style.attributes.italic {
        attributes.push("italic");
    }
    if style.attributes.underline {
        attributes.push("underline");
    }
    let attrs = if attributes.is_empty() {
        "-".to_string()
    } else {
        attributes.join("+")
    };
    format!(
        "fg={} bg={} attrs={attrs}",
        format_color(style.foreground),
        format_color(style.background)
    )
}

fn snapshot_text(cells: &[Vec<SnapshotCell>]) -> String {
    let mut out = String::new();
    for (row, cells) in cells.iter().enumerate() {
        let mut end = cells.len();
        while end > 0
            && cells[end - 1].symbol == " "
            && cells[end - 1].style == ResolvedStyle::default()
        {
            end -= 1;
        }
        if end == 0 {
            out.push_str(&format!("row {row:02}: (blank)\n"));
            continue;
        }
        out.push_str(&format!("row {row:02}:\n"));
        let mut index = 0;
        while index < end {
            let style = cells[index].style;
            let mut text = String::new();
            while index < end && cells[index].style == style {
                text.push_str(&cells[index].symbol);
                index += 1;
            }
            out.push_str(&format!("  [{}] {text:?}\n", format_style(style)));
        }
    }
    out
}

fn golden_cases() -> [(&'static str, &'static str, u16, u16); 3] {
    [
        ("idle", "idle_80x24_default_dark.snap", 80, 24),
        (
            "markdown_document",
            "markdown_120x30_default_dark.snap",
            120,
            30,
        ),
        (
            "failed_shell",
            "failed_shell_120x30_default_dark.snap",
            120,
            30,
        ),
    ]
}

fn assert_capability_color(color: Color, capability: ColorCapability, label: &str, channel: &str) {
    match capability {
        ColorCapability::NoColor => assert_eq!(
            color,
            Color::Default,
            "{label}: {channel} uses default with NoColor"
        ),
        ColorCapability::Ansi16 => assert!(
            matches!(color, Color::Default | Color::Indexed(0..=15)),
            "{label}: {channel} {color:?} fits ANSI16"
        ),
        ColorCapability::Ansi256 => assert!(
            matches!(color, Color::Default | Color::Indexed(_)),
            "{label}: {channel} {color:?} fits ANSI256"
        ),
        ColorCapability::TrueColor => {}
    }
}

fn assert_snapshot_cells(
    cells: &[Vec<SnapshotCell>],
    expected_rows: usize,
    width: u16,
    capability: ColorCapability,
    label: &str,
) {
    assert_eq!(cells.len(), expected_rows, "{label}: row count");
    for row in cells {
        assert_eq!(row.len(), width as usize, "{label}: exact cell columns");
        for cell in row {
            assert!(
                !cell.symbol.chars().any(char::is_control),
                "{label}: cell control {:?}",
                cell.symbol
            );
            assert_capability_color(cell.style.foreground, capability, label, "foreground");
            assert_capability_color(cell.style.background, capability, label, "background");
        }
    }
}

#[tokio::test]
async fn appearance_matrix_invariants_across_sizes_all_bundled_themes_and_no_color() {
    let loaded = load_appearance_host().await;
    let definitions = loaded.theme_definitions();
    assert_eq!(
        BUNDLED_THEME_NAMES.len(),
        14,
        "all bundled theme names participate in the matrix"
    );
    let mut palettes = Vec::new();
    for theme in BUNDLED_THEME_NAMES {
        assert!(definitions.contains_key(theme), "{theme} loads");
        for capability in [
            ColorCapability::TrueColor,
            ColorCapability::Ansi256,
            ColorCapability::Ansi16,
            ColorCapability::NoColor,
        ] {
            let session = ThemeSession::load(
                definitions.clone(),
                Some(theme.to_string()),
                None,
                capability,
            );
            assert_eq!(session.active(), theme);
            for token in SEMANTIC_TOKENS {
                let style = session
                    .palette()
                    .resolve(&mote::terminal::Token::new(token));
                let label = format!("{theme}/{capability:?}/token {token}");
                assert_capability_color(style.foreground, capability, &label, "foreground");
                assert_capability_color(style.background, capability, &label, "background");
            }
            palettes.push((theme, capability, session));
        }
    }

    // Different themes resolve the same semantic token to different
    // concrete colors; palette resolution is applied at the sink seam.
    let accent_colors: BTreeSet<String> = BUNDLED_THEME_NAMES
        .iter()
        .map(|theme| {
            let session = ThemeSession::load(
                definitions.clone(),
                Some((*theme).to_string()),
                None,
                ColorCapability::TrueColor,
            );
            format_color(
                session
                    .palette()
                    .resolve(&mote::terminal::Token::new(tokens::ACCENT))
                    .foreground,
            )
        })
        .collect();
    assert!(
        accent_colors.len() > 1,
        "bundled themes yield distinct resolved accents: {accent_colors:?}"
    );

    let scenarios = all_scenarios();
    assert_eq!(
        scenarios.len(),
        SCENARIO_COUNT,
        "matrix covers every scripted appearance scenario"
    );
    let sizes = [(44u16, 18u16), (80, 24), (120, 30)];
    let mut captured = 0usize;
    let mut committed_rows_checked = 0usize;
    for (width, height) in sizes {
        for scenario in &scenarios {
            let run = run_scenario(&loaded, scenario, width, height).await;
            captured += 1;
            if !scenario.records.is_empty() {
                assert!(
                    !run.committed_sample.is_empty(),
                    "{}/{}x{}: committed rows sampled",
                    scenario.name,
                    width,
                    height
                );
            }
            assert!(
                run.committed_sample.len() <= COMMITTED_SAMPLE_ROWS,
                "{}/{}x{}: committed sample is bounded",
                scenario.name,
                width,
                height
            );
            for line in &run.committed_sample {
                for span in &line.spans {
                    assert!(
                        !span.text.chars().any(char::is_control),
                        "{}/{}x{}: raw control in committed span {:?}",
                        scenario.name,
                        width,
                        height,
                        span.text
                    );
                }
            }
            committed_rows_checked += run.committed_sample.len();

            assert!(
                !run.frame.is_empty(),
                "{}/{}x{}: frame is non-empty",
                scenario.name,
                width,
                height
            );
            // An expanded replay is scrollback: the whole transcript is
            // redrawn, so only live frames are bounded by the screen height.
            assert!(
                scenario.kind == FrameKind::Expanded || run.frame.len() <= height as usize,
                "{}/{}x{}: frame rows {} fit height {}",
                scenario.name,
                width,
                height,
                run.frame.len(),
                height
            );
            let leading_blanks = leading_unpainted_blank_rows(&run.frame);
            match scenario.name {
                "empty_startup" => assert_eq!(
                    leading_blanks, 0,
                    "{}/{}x{}: empty transcript has no leading gap",
                    scenario.name, width, height
                ),
                "idle" => assert_eq!(
                    leading_blanks, 1,
                    "{}/{}x{}: committed history keeps exactly one gap before the composer",
                    scenario.name, width, height
                ),
                _ => {}
            }
            for line in &run.frame {
                for span in &line.spans {
                    assert!(
                        !span.text.chars().any(char::is_control),
                        "{}/{}x{}: raw control in span {:?}",
                        scenario.name,
                        width,
                        height,
                        span.text
                    );
                }
            }
            let frame_text = plain_frame(&run.frame);
            for expected in scenario.expected {
                assert!(
                    frame_text.contains(expected),
                    "{}/{}x{}: final frame missing {expected:?}: {frame_text:?}",
                    scenario.name,
                    width,
                    height
                );
            }
            for absent in scenario.absent {
                assert!(
                    !frame_text.contains(absent),
                    "{}/{}x{}: final frame unexpectedly contains {absent:?}: {frame_text:?}",
                    scenario.name,
                    width,
                    height
                );
            }
            let all_text = typed_text(&run.typed);
            for token in scenario.expected_tokens {
                assert!(
                    trace_has_token(&run.typed, token),
                    "{}/{}x{}: typed trace missing semantic token {token:?}",
                    scenario.name,
                    width,
                    height
                );
            }
            for background in expected_backgrounds(scenario.name) {
                assert!(
                    trace_has_background(&run.typed, background),
                    "{}/{}x{}: typed trace missing semantic background {background:?}",
                    scenario.name,
                    width,
                    height
                );
            }
            if scenario.name == "theme_picker" {
                let listed: Vec<&str> = run
                    .frame
                    .iter()
                    .map(|line| line.plain_text())
                    .filter_map(|line| {
                        let row = line
                            .strip_prefix("› ")
                            .or_else(|| line.strip_prefix("  "))?
                            .trim();
                        BUNDLED_THEME_NAMES
                            .iter()
                            .copied()
                            .find(|name| *name == row)
                    })
                    .collect();
                let mut expected_order = BUNDLED_THEME_NAMES.to_vec();
                expected_order.sort_unstable();
                assert_eq!(
                    listed, expected_order,
                    "all bundled themes appear once in sorted picker order"
                );
            }
            if scenario.name == "interruption" {
                assert!(
                    all_text.contains("interrupted"),
                    "interrupted state is visible in trace: {all_text:?}"
                );
            }

            for (theme, capability, session) in &palettes {
                let capability = *capability;
                let cells = snapshot_cells(&run.frame, width as usize, session.palette());
                let label = format!(
                    "{}/{}x{}/{theme}/{capability:?}/frame",
                    scenario.name, width, height
                );
                assert_snapshot_cells(&cells, run.frame.len(), width, capability, &label);
                if !run.committed_sample.is_empty() {
                    let committed_cells =
                        snapshot_cells(&run.committed_sample, width as usize, session.palette());
                    let label = format!(
                        "{}/{}x{}/{theme}/{capability:?}/committed sample",
                        scenario.name, width, height
                    );
                    assert_snapshot_cells(
                        &committed_cells,
                        run.committed_sample.len(),
                        width,
                        capability,
                        &label,
                    );
                }
            }
        }
    }
    assert_eq!(captured, scenarios.len() * sizes.len());
    assert!(
        committed_rows_checked > 0,
        "matrix validated actual committed rows"
    );
}

#[tokio::test]
async fn representative_styled_cell_goldens() {
    let loaded = load_appearance_host().await;
    let definitions = loaded.theme_definitions();
    let scenarios = all_scenarios();
    let update = std::env::var("UPDATE_APPEARANCE_GOLDEN").is_ok_and(|value| value == "1");
    let golden_dir =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/terminal_appearance/golden");

    for (scenario_name, file_name, width, height) in golden_cases() {
        let scenario = scenarios
            .iter()
            .find(|scenario| scenario.name == scenario_name)
            .unwrap_or_else(|| panic!("golden scenario {scenario_name} exists"));
        let run = run_scenario(&loaded, scenario, width, height).await;
        let session = ThemeSession::load(
            definitions.clone(),
            Some(DEFAULT_THEME.to_string()),
            None,
            ColorCapability::TrueColor,
        );
        let cells = snapshot_cells(&run.frame, width as usize, session.palette());
        let rendered = snapshot_text(&cells);
        let path = golden_dir.join(file_name);
        if update {
            std::fs::create_dir_all(&golden_dir).expect("golden directory");
            std::fs::write(&path, &rendered).expect("write golden snapshot");
        } else {
            let expected = std::fs::read_to_string(&path).unwrap_or_else(|error| {
                panic!(
                    "missing golden {}: {error}; refresh with UPDATE_APPEARANCE_GOLDEN=1 cargo test --locked --test plugins representative_styled_cell_goldens",
                    path.display()
                )
            });
            assert_eq!(
                rendered,
                expected,
                "golden {} drifted; review and refresh explicitly with UPDATE_APPEARANCE_GOLDEN=1",
                path.display()
            );
        }
    }
}

fn print_styled_frame(title: &str, cells: &[Vec<SnapshotCell>], color: bool) {
    println!("\n=== {title} ===");
    for row in cells {
        let mut line = String::new();
        let mut current: Option<ResolvedStyle> = None;
        for cell in row {
            if color && cell.symbol.is_empty() {
                continue;
            }
            if color && current != Some(cell.style) {
                line.push_str("\x1b[0m");
                let style = cell.style;
                let mut codes = Vec::new();
                match style.foreground {
                    Color::Default => {}
                    Color::Indexed(index) => codes.push(format!("38;5;{index}")),
                    Color::Rgb(r, g, b) => codes.push(format!("38;2;{r};{g};{b}")),
                }
                match style.background {
                    Color::Default => {}
                    Color::Indexed(index) => codes.push(format!("48;5;{index}")),
                    Color::Rgb(r, g, b) => codes.push(format!("48;2;{r};{g};{b}")),
                }
                if style.attributes.bold {
                    codes.push("1".to_string());
                }
                if style.attributes.dim {
                    codes.push("2".to_string());
                }
                if style.attributes.italic {
                    codes.push("3".to_string());
                }
                if style.attributes.underline {
                    codes.push("4".to_string());
                }
                if !codes.is_empty() {
                    line.push_str(&format!("\x1b[{}m", codes.join(";")));
                }
                current = Some(cell.style);
            }
            line.push_str(&cell.symbol);
        }
        if color {
            line.push_str("\x1b[0m");
            println!("{line}");
        } else {
            println!("{}", line.trim_end());
        }
    }
    let _ = io::stdout().flush();
}

/// Repeatable scripted preview for visual review. Run with:
/// `cargo test --locked --test plugins -- --ignored --exact
/// terminal_appearance::preview::interactive_appearance_preview --nocapture`
///
/// It never waits for input unless `MOTE_APPEARANCE_PAUSE=1` is set while
/// running in a real terminal, so automated `--ignored` runs exit promptly
/// without a TTY.
#[tokio::test]
#[ignore = "repeatable visual preview; run explicitly with --ignored --nocapture"]
async fn interactive_appearance_preview() {
    let loaded = load_appearance_host().await;
    let definitions = loaded.theme_definitions();
    let session = ThemeSession::load(
        definitions,
        Some(DEFAULT_THEME.to_string()),
        None,
        ColorCapability::TrueColor,
    );
    let stdout_is_tty = io::stdout().is_terminal();
    let interactive = stdout_is_tty
        && io::stdin().is_terminal()
        && std::env::var("MOTE_APPEARANCE_PAUSE").is_ok_and(|value| value == "1");
    let (width, height) = (80u16, 24u16);
    let scenarios = all_scenarios();
    assert_eq!(
        scenarios.len(),
        SCENARIO_COUNT,
        "interactive preview covers every scripted appearance scenario"
    );
    println!(
        "appearance preview: {} scenarios, {width}x{height}, theme {DEFAULT_THEME}, bundled UI hooks, manual clock, fixture port",
        scenarios.len()
    );
    for scenario in &scenarios {
        let run = run_scenario(&loaded, scenario, width, height).await;
        let cells = snapshot_cells(&run.frame, width as usize, session.palette());
        print_styled_frame(
            &format!("{} — {}", scenario.name, scenario.note),
            &cells,
            stdout_is_tty,
        );
        if interactive {
            println!("press Enter for the next scripted state…");
            let mut line = String::new();
            let _ = io::stdin().read_line(&mut line);
        }
    }
}
