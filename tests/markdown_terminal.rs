//! Phase 8E terminal integration checks: style choices, styled streaming
//! commits, accepted suffix rendering, and viewer replay through the real
//! terminal core and loop. The run is fully scripted and offline.

use std::{collections::VecDeque, path::Path, sync::Arc, time::Duration};

use mote::contracts::{
    Call, Entry, LiveEvent, Page, Phase, Pos, Preview, Record, Reply, ResultOf, Snapshot,
};
use mote::extensions::assets::BundledSources;
use mote::extensions::host::{self, Loaded};
use mote::terminal::frontend::render::markdown::{MarkdownStyle, parse_style_choices};
use mote::terminal::frontend::render::{
    MessagePrefixes, render_record_styled_with_style, render_user_message,
};
use mote::terminal::frontend::styled::{
    Attributes, Color, Padding, Palette, ResolvedStyle, Span, StyledLine as FrontendStyledLine,
    Token,
};
use mote::terminal::{
    Attached, CaptureSink, InputEvent, LiveSource, LoopConfig, ManualClock, QueueInput,
    SessionPort, StyledLine, TerminalCore, TraceEntry, TypedTraceEntry, WriteKind, run_terminal,
    tokens,
};
use serde_json::json;

const UI_OWNERS: [&str; 5] = [
    "bundled.status",
    "bundled.theme.default-dark",
    "bundled.theme.default-light",
    "bundled.theme.terminal",
    "bundled.preset.default",
];

fn bundled_ui() -> Vec<(String, String)> {
    BundledSources::embedded_only().specs_for(&UI_OWNERS)
}

async fn load_probe_host(init: &Path) -> Arc<Loaded> {
    Arc::new(
        host::load_with_home(Some(init), bundled_ui(), None)
            .await
            .expect("appearance probe host loads offline"),
    )
}

fn idle_snapshot(through: Pos) -> Snapshot {
    Snapshot {
        session: Some("markdown-terminal".to_string()),
        turn: None,
        phase: Phase::Idle,
        step: 0,
        attempt: 0,
        through,
        confirmed_through: through,
        pending_input: Vec::new(),
        partial_reply: String::new(),
        provisional_tool: None,
        calls: Vec::new(),
        effort: Default::default(),
    }
}

struct ScriptSource {
    events: VecDeque<LiveEvent>,
}

impl LiveSource for ScriptSource {
    fn recv(&mut self) -> mote::contracts::Pending<'_, Option<LiveEvent>> {
        if let Some(event) = self.events.pop_front() {
            return Box::pin(async move { Some(event) });
        }
        Box::pin(async move { None })
    }
}

struct ScriptPort {
    host: Option<Arc<Loaded>>,
    events: Vec<LiveEvent>,
}

impl SessionPort for ScriptPort {
    fn attach(&self) -> mote::contracts::Pending<'_, ResultOf<Attached>> {
        let snapshot = idle_snapshot(0);
        let source = ScriptSource {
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
        _cursor: Pos,
        _limit: usize,
    ) -> mote::contracts::Pending<'_, ResultOf<Page>> {
        Box::pin(async move {
            Ok(Page {
                records: Vec::new(),
                next: None,
            })
        })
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
        _turn: mote::contracts::TurnId,
        _text: String,
    ) -> mote::contracts::Pending<'_, ResultOf<mote::contracts::ControlReply>> {
        Box::pin(async move { Ok(mote::contracts::ControlReply::Queued(timeout_turn())) })
    }

    fn followup(
        &self,
        _text: String,
    ) -> mote::contracts::Pending<'_, ResultOf<mote::contracts::ControlReply>> {
        Box::pin(async move { Ok(mote::contracts::ControlReply::QueuedForLater) })
    }

    fn interrupt(
        &self,
        _turn: mote::contracts::TurnId,
    ) -> mote::contracts::Pending<'_, ResultOf<mote::contracts::ControlReply>> {
        Box::pin(async move { Ok(mote::contracts::ControlReply::Stopping(1)) })
    }

    fn ui_host(&self) -> Option<Arc<Loaded>> {
        self.host.clone()
    }

    fn resume_followups(&self) -> mote::contracts::Pending<'_, ResultOf<()>> {
        Box::pin(async move { Ok(()) })
    }

    fn remove_followup(&self, _index: usize) -> mote::contracts::Pending<'_, ResultOf<String>> {
        Box::pin(async move { Ok(String::new()) })
    }
}

fn timeout_turn() -> mote::contracts::TurnId {
    1
}

struct CaptureRun {
    plain: Vec<TraceEntry>,
    typed: Vec<TypedTraceEntry>,
}

async fn run_capture(port: ScriptPort) -> CaptureRun {
    let clock = Arc::new(ManualClock::new());
    let sink = CaptureSink::new(clock.clone());
    let plain = sink.trace_handle();
    let typed = sink.typed_trace_handle();
    run_terminal(
        Arc::new(port),
        QueueInput::new(Vec::new()),
        sink,
        clock,
        LoopConfig {
            width: 48,
            height: 16,
            tick_interval: Duration::from_millis(5),
        },
    )
    .await
    .expect("terminal loop completes");
    CaptureRun {
        plain: plain.lock().unwrap().clone(),
        typed: typed.lock().unwrap().clone(),
    }
}

fn has_token(lines: &[StyledLine], token: &str, needle: &str) -> bool {
    lines.iter().any(|line| {
        line.spans
            .iter()
            .any(|span| span.text.contains(needle) && span.token.as_str() == token)
    })
}

#[test]
fn style_choices_accept_canonical_markers_and_reject_bad_shapes() {
    let empty = parse_style_choices(&json!({})).expect("empty choices use defaults");
    assert_eq!(empty, MarkdownStyle::default());

    let parsed = parse_style_choices(&json!({
        "heading_marker": "##",
        "quote_marker": ">",
        "list_bullet": "*",
        "code_indent": 4,
        "heading": { "token": "accent", "attributes": { "bold": true } },
        "syntax": { "keyword": { "token": "syntax.keyword", "attributes": { "italic": true } } }
    }))
    .expect("canonical choices parse");
    assert_eq!(parsed.heading_marker, "##");
    assert_eq!(parsed.quote_marker, ">");
    assert_eq!(parsed.list_bullet, "*");
    assert_eq!(parsed.code_indent, 4);
    assert_eq!(parsed.heading.token.as_str(), "accent");
    assert!(parsed.heading.attributes.bold);
    assert!(parsed.syntax_keyword.attributes.italic);

    assert!(parse_style_choices(&json!([])).is_err());
    assert!(parse_style_choices(&json!({ "heading_marker": "" })).is_err());
    assert!(parse_style_choices(&json!({ "quote_marker": ">\n" })).is_err());
    assert!(parse_style_choices(&json!({ "list_bullet": "-" })).is_ok());
    assert!(parse_style_choices(&json!({ "code_indent": 33 })).is_err());
}

#[tokio::test]
async fn custom_style_streams_semantic_blocks_and_accepts_only_suffix() {
    let dir = tempfile::tempdir().unwrap();
    let init = dir.path().join("init.lua");
    std::fs::write(
        &init,
        r###"
mote.register_ui_markdown(function(_ctx)
    return {
        heading_marker = "##",
        quote_marker = ">",
        list_bullet = "*",
        code_indent = 1,
        heading = { token = "accent", attributes = { bold = true } },
    }
end)
"###,
    )
    .unwrap();
    let host = load_probe_host(&init).await;
    assert_eq!(
        host.ui_component("markdown")
            .and_then(|component| component.owner().map(str::to_string))
            .as_deref(),
        Some("init")
    );

    let first = "# Heading\n\n> quote\n\n- item\n\nText **bold** and `inline` and [link](https://example.com).\n\n```rust\nfn main() {\n    println!(\"hi\");\n}\n```\n\nOpen tail".to_string();
    let second = format!("{first} still open");
    let accepted = format!("{first} still open.\n");
    let port = ScriptPort {
        host: Some(host),
        events: vec![
            LiveEvent::Preview {
                turn: 1,
                step: 1,
                attempt: 1,
                preview: Preview::Text(first),
            },
            LiveEvent::Preview {
                turn: 1,
                step: 1,
                attempt: 1,
                preview: Preview::Text(second.clone()),
            },
            LiveEvent::Accepted {
                turn: 1,
                record: Record {
                    pos: 1,
                    entry: Entry::Assistant(Reply {
                        effort: None,
                        replay: None,
                        usage: None,
                        metadata: None,
                        text: accepted,
                        calls: vec![Call {
                            id: "call-1".to_string(),
                            name: "read".to_string(),
                            args: "{}".to_string(),
                        }],
                    }),
                },
            },
            LiveEvent::Completed {
                turn: 1,
                through: 1,
            },
        ],
    };
    let run = run_capture(port).await;
    assert_eq!(run.plain.len(), run.typed.len());

    let commits: Vec<&StyledLine> = run
        .typed
        .iter()
        .filter(|entry| entry.kind == WriteKind::Committed)
        .flat_map(|entry| entry.lines.iter())
        .collect();
    let commit_text: Vec<String> = commits.iter().map(|line| line.plain_text()).collect();
    let joined = commit_text.join("\n");
    assert_eq!(joined.matches("Heading").count(), 1, "{joined}");
    assert_eq!(joined.matches("quote").count(), 1, "{joined}");
    assert_eq!(joined.matches("item").count(), 1, "{joined}");
    assert_eq!(joined.matches("still open").count(), 1, "{joined}");
    assert!(
        commit_text.iter().any(|line| line.contains("## Heading")),
        "{commit_text:?}"
    );
    assert!(
        commit_text
            .iter()
            .any(|line| line.trim_start().starts_with("> quote")),
        "{commit_text:?}"
    );
    assert!(
        commit_text
            .iter()
            .any(|line| line.trim_start().starts_with("* item")),
        "{commit_text:?}"
    );
    assert!(
        commit_text.iter().any(|line| line.contains("fn main")),
        "{commit_text:?}"
    );
    assert!(has_token(
        &commits
            .iter()
            .map(|line| (*line).clone())
            .collect::<Vec<_>>(),
        tokens::ACCENT,
        "Heading"
    ));
    assert!(has_token(
        &commits
            .iter()
            .map(|line| (*line).clone())
            .collect::<Vec<_>>(),
        tokens::SYNTAX_KEYWORD,
        "fn"
    ));
    assert!(has_token(
        &commits
            .iter()
            .map(|line| (*line).clone())
            .collect::<Vec<_>>(),
        tokens::MARKDOWN_LINK,
        "link"
    ));

    let live_tail: Vec<String> = run
        .typed
        .iter()
        .filter(|entry| entry.kind == WriteKind::Live)
        .flat_map(|entry| entry.lines.iter())
        .map(StyledLine::plain_text)
        .collect();
    assert!(
        live_tail
            .iter()
            .any(|line| line.contains("Open tail still open")),
        "{live_tail:?}"
    );
    assert!(
        !live_tail.iter().any(|line| line.contains("## Heading")),
        "{live_tail:?}"
    );
}

#[test]
fn viewer_renders_accepted_markdown_independently_with_active_style() {
    let mut core = TerminalCore::new(40, 12);
    let mut style = MarkdownStyle::default();
    style.heading_marker = "@@".to_string();
    style.heading.token = tokens::ACCENT.into();
    assert!(core.set_markdown_style(style));
    let _ = core.on_attached(idle_snapshot(0));

    let accepted = Reply {
        effort: None,
        replay: None,
        usage: None,
        metadata: None,
        text: "# Viewer heading\n\nParagraph **bold**.".to_string(),
        calls: Vec::new(),
    };
    let _ = core.on_live(LiveEvent::Accepted {
        turn: 1,
        record: Record {
            pos: 1,
            entry: Entry::Assistant(accepted),
        },
    });
    let committed = core.take_styled_commit().expect("accepted reply committed");
    assert!(
        committed
            .iter()
            .any(|line| line.plain_text().starts_with("@@ Viewer heading"))
    );
    assert!(has_token(&committed, tokens::ACCENT, "Viewer heading"));
    assert!(has_token(&committed, tokens::MESSAGE_ASSISTANT, "bold"));
    assert!(committed.iter().any(|line| {
        line.spans
            .iter()
            .any(|span| span.text.contains("bold") && span.attributes.bold)
    }));

    let effects = core.on_input(InputEvent::OpenViewer);
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, mote::terminal::Effect::EnterViewer))
    );
    let viewer_token = effects
        .iter()
        .find_map(|effect| match effect {
            mote::terminal::Effect::Page(token) => Some(token.clone()),
            _ => None,
        })
        .expect("viewer requests persisted records");
    let page = Page {
        records: vec![Record {
            pos: 1,
            entry: Entry::Assistant(Reply {
                effort: None,
                replay: None,
                usage: None,
                metadata: None,
                text: "# Viewer heading\n\nParagraph **bold**.".to_string(),
                calls: Vec::new(),
            }),
        }],
        next: None,
    };
    let _ = core.on_page(viewer_token, Ok(page));
    let mut viewer = core
        .take_styled_viewer()
        .expect("styled viewer frame emitted");
    while let Some(next) = core.take_styled_viewer() {
        viewer = next;
    }
    assert!(
        viewer
            .iter()
            .any(|line| line.plain_text().starts_with("@@ Viewer heading"))
    );
    assert!(has_token(&viewer, tokens::ACCENT, "Viewer heading"));
}

#[test]
fn retry_discards_unprinted_live_markdown_and_starts_fresh() {
    let mut core = TerminalCore::new(40, 12);
    let mut style = MarkdownStyle::default();
    style.heading_marker = "@".to_string();
    core.set_markdown_style(style);
    let _ = core.on_attached(idle_snapshot(0));

    let _ = core.on_live(LiveEvent::Preview {
        turn: 1,
        step: 1,
        attempt: 1,
        preview: Preview::Text("# Stable\n\nUnprinted tail".to_string()),
    });
    let committed = core.take_styled_commit().expect("stable heading committed");
    assert!(
        committed
            .iter()
            .any(|line| line.plain_text().starts_with("@ Stable"))
    );

    let _ = core.on_live(LiveEvent::Retrying {
        turn: 1,
        step: 1,
        attempt: 2,
    });
    let warning = core.take_styled_commit().expect("retry marker committed");
    assert!(
        warning
            .iter()
            .any(|line| line.plain_text().contains("discarded below this line"))
    );

    let _ = core.on_live(LiveEvent::Preview {
        turn: 1,
        step: 1,
        attempt: 2,
        preview: Preview::Text("# Fresh\n\nNew tail".to_string()),
    });
    let fresh_commit = core
        .take_styled_commit()
        .expect("fresh stable heading committed");
    assert!(
        fresh_commit
            .iter()
            .any(|line| line.plain_text().starts_with("@ Fresh"))
    );
    assert!(
        !fresh_commit
            .iter()
            .any(|line| line.plain_text().contains("Unprinted"))
    );
    let live = core.take_styled_live().unwrap_or_default();
    assert!(
        live.iter()
            .any(|line| line.plain_text().contains("New tail"))
    );
    assert!(
        !live
            .iter()
            .any(|line| line.plain_text().contains("Unprinted"))
    );
}

#[test]
fn accepted_corrected_tail_consumes_its_preview_by_identity_once() {
    let mut core = TerminalCore::new(40, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let _ = core.on_live(LiveEvent::Preview {
        turn: 1,
        step: 1,
        attempt: 1,
        preview: Preview::Text("Stable\n\nUnfinished".to_string()),
    });
    let stable = core.take_styled_commit().expect("stable block committed");
    assert!(
        stable
            .iter()
            .any(|line| line.plain_text().contains("Stable"))
    );
    assert!(
        !stable
            .iter()
            .any(|line| line.plain_text().contains("Unfinished"))
    );

    let _ = core.on_live(LiveEvent::Accepted {
        turn: 1,
        record: Record {
            pos: 1,
            entry: Entry::Assistant(Reply {
                effort: None,
                replay: None,
                usage: None,
                metadata: None,
                text: "Stable\n\nCorrected".to_string(),
                calls: Vec::new(),
            }),
        },
    });
    let corrected = core
        .take_styled_commit()
        .expect("accepted corrected suffix committed");
    let text = corrected
        .iter()
        .map(StyledLine::plain_text)
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(text.matches("Stable").count(), 0, "{text}");
    assert_eq!(text.matches("Corrected").count(), 1, "{text}");
    assert!(!text.contains("Unfinished"), "{text}");
    let live = core.take_styled_live().unwrap_or_default();
    assert!(
        !live
            .iter()
            .any(|line| line.plain_text().contains("Unfinished"))
    );
}

#[test]
fn role_prefixes_are_applied_once_to_commits_live_and_suffix() {
    let mut core = TerminalCore::new(40, 12);
    assert!(core.set_message_prefixes(MessagePrefixes {
        user: vec![FrontendStyledLine::new(vec![Span::new(
            "U> ",
            Token::new(tokens::MESSAGE_USER),
        )])],
        assistant: vec![FrontendStyledLine::new(vec![Span::new(
            "A> ",
            Token::new(tokens::ACCENT),
        )])],
    }));
    let _ = core.on_attached(idle_snapshot(0));
    let _ = core.on_live(LiveEvent::Accepted {
        turn: 0,
        record: Record {
            pos: 1,
            entry: Entry::User("hello".to_string()),
        },
    });
    let user = core.take_styled_commit().expect("user committed");
    assert_eq!(user[0].plain_text(), "U> hello");

    let _ = core.on_live(LiveEvent::Preview {
        turn: 1,
        step: 1,
        attempt: 1,
        preview: Preview::Text("Stable\n\nTail".to_string()),
    });
    let first = core
        .take_styled_commit()
        .expect("assistant stable committed");
    assert_eq!(first[0].plain_text(), "A> Stable");
    let live = core.take_styled_live().unwrap_or_default();
    assert!(
        live.iter().any(|line| line.plain_text() == "   Tail"),
        "{:?}",
        live.iter().map(StyledLine::plain_text).collect::<Vec<_>>()
    );

    let _ = core.on_live(LiveEvent::Accepted {
        turn: 1,
        record: Record {
            pos: 2,
            entry: Entry::Assistant(Reply {
                effort: None,
                replay: None,
                usage: None,
                metadata: None,
                text: "Stable\n\nTail final".to_string(),
                calls: Vec::new(),
            }),
        },
    });
    let suffix = core
        .take_styled_commit()
        .expect("assistant suffix committed");
    assert!(
        suffix
            .iter()
            .any(|line| line.plain_text() == "   Tail final"),
        "{:?}",
        suffix
            .iter()
            .map(StyledLine::plain_text)
            .collect::<Vec<_>>()
    );
    assert!(!suffix.iter().any(|line| line.plain_text().contains("A>")));
}

#[tokio::test]
async fn custom_messages_prefixes_receive_only_role_and_render_once() {
    let dir = tempfile::tempdir().unwrap();
    let init = dir.path().join("init.lua");
    std::fs::write(
        &init,
        r###"
mote.register_ui_messages(function(ctx)
    if ctx.text ~= nil then
        error("messages must not receive message text")
    end
    if ctx.role == "assistant" then
        return { spans = { { text = "A> ", token = "accent" } } }
    end
    return { spans = { { text = "U> ", token = "message.user" } } }
end)
"###,
    )
    .unwrap();
    let host = load_probe_host(&init).await;
    let port = ScriptPort {
        host: Some(host),
        events: vec![
            LiveEvent::Accepted {
                turn: 0,
                record: Record {
                    pos: 1,
                    entry: Entry::User("hello".to_string()),
                },
            },
            LiveEvent::Preview {
                turn: 1,
                step: 1,
                attempt: 1,
                preview: Preview::Text("Stable\n\nUnfinished".to_string()),
            },
            LiveEvent::Accepted {
                turn: 1,
                record: Record {
                    pos: 2,
                    entry: Entry::Assistant(Reply {
                        effort: None,
                        replay: None,
                        usage: None,
                        metadata: None,
                        text: "Stable\n\nCorrected".to_string(),
                        calls: Vec::new(),
                    }),
                },
            },
            LiveEvent::Completed {
                turn: 1,
                through: 2,
            },
        ],
    };
    let run = run_capture(port).await;
    let committed: Vec<String> = run
        .typed
        .iter()
        .filter(|entry| entry.kind == WriteKind::Committed)
        .flat_map(|entry| entry.lines.iter())
        .map(StyledLine::plain_text)
        .collect();
    let text = committed.join("\n");
    assert!(committed.iter().any(|line| line == "U> hello"), "{text}");
    assert_eq!(text.matches("A> Stable").count(), 1, "{text}");
    assert!(!text.contains("A> Corrected"), "{text}");
    assert!(
        committed.iter().any(|line| line == "   Corrected"),
        "{text}"
    );
    assert!(!text.contains("Unfinished"), "{text}");
}

struct UserBackgroundPalette;

impl Palette for UserBackgroundPalette {
    fn resolve(&self, token: &Token) -> ResolvedStyle {
        if token.as_str() == "message.userBackground" {
            ResolvedStyle {
                foreground: Color::Default,
                background: Color::Rgb(20, 40, 70),
                attributes: Attributes::NONE,
            }
        } else {
            ResolvedStyle::default()
        }
    }
}

fn tinted_user_prefix() -> Vec<FrontendStyledLine> {
    vec![
        FrontendStyledLine::new(vec![Span::new("› ", Token::new(tokens::MESSAGE_USER))])
            .with_background(Token::new("message.userBackground"))
            .with_padding(Padding::new(1, 1, 1, 0)),
    ]
}

#[test]
fn styled_user_message_tints_padded_wrapped_rows_without_truncating() {
    let prefix = tinted_user_prefix();
    let width = 12;
    let text = "alpha beta gamma delta";
    let lines = render_user_message(text, width, &prefix);
    let plain: Vec<String> = lines.iter().map(StyledLine::plain_text).collect();
    assert_eq!(plain.len(), 6, "{plain:?}");
    assert_eq!(plain[0], "", "top padding row");
    assert_eq!(plain[1], "› alpha");
    assert_eq!(plain[2], "  beta");
    assert_eq!(plain[3], "  gamma");
    assert_eq!(plain[4], "  delta");
    assert_eq!(plain[5], "", "bottom padding row");
    for line in &lines {
        assert_eq!(
            line.background.as_ref().map(Token::as_str),
            Some("message.userBackground")
        );
        assert_eq!(line.padding, Padding::horizontal(0, 1));
    }

    let cells = mote::terminal::layout_styled_lines(&lines, width, &UserBackgroundPalette);
    for row in &cells {
        assert_eq!(row.cells.len(), width);
        for cell in &row.cells {
            assert_eq!(cell.style.background, Color::Rgb(20, 40, 70));
        }
    }
    let content: String = cells[1..=4]
        .iter()
        .map(|row| {
            row.cells
                .iter()
                .map(|cell| cell.symbol.as_str())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join(" ");
    for word in ["alpha", "beta", "gamma", "delta"] {
        assert!(content.contains(word), "truncated content: {content:?}");
    }
}

#[test]
fn styled_user_tint_does_not_box_assistant_and_clamps_hostile_metadata() {
    let prefixes = MessagePrefixes {
        user: tinted_user_prefix(),
        assistant: Vec::new(),
    };
    let assistant = Record {
        pos: 1,
        entry: Entry::Assistant(Reply {
            effort: None,
            replay: None,
            usage: None,
            metadata: None,
            text: "hello".to_string(),
            calls: Vec::new(),
        }),
    };
    let lines =
        render_record_styled_with_style(&assistant, 20, &MarkdownStyle::default(), &prefixes);
    let cells = mote::terminal::layout_styled_lines(&lines, 20, &UserBackgroundPalette);
    for cell in cells.iter().flat_map(|row| row.cells.iter()) {
        assert_eq!(cell.style.background, Color::Default);
    }

    let hostile = vec![
        FrontendStyledLine::new(vec![Span::new("› ", Token::new(tokens::MESSAGE_USER))])
            .with_background(Token::new("message.userBackground"))
            .with_padding(Padding::new(usize::MAX, usize::MAX, usize::MAX, usize::MAX)),
    ];
    for width in [0, 1, 2] {
        let lines = render_user_message("wide 👩‍💻 text", width, &hostile);
        assert!(lines.len() <= 24, "unbounded rows: {}", lines.len());
        let laid =
            mote::terminal::layout_styled_lines(&lines, width.max(1), &UserBackgroundPalette);
        assert!(laid.iter().all(|row| row.cells.len() == width.max(1)));
    }

    let default_lines = render_user_message("hello world", 8, &MessagePrefixes::default().user);
    let default_plain: Vec<String> = default_lines.iter().map(StyledLine::plain_text).collect();
    assert_eq!(default_plain, vec!["› hello", "  world"]);
    assert!(default_lines.iter().all(|line| line.background.is_none()));
    assert!(
        default_lines
            .iter()
            .all(|line| line.padding == Padding::default())
    );
}

#[test]
fn narrow_user_messages_keep_content_visible_by_collapsing_padding_and_marker() {
    let hostile = vec![
        FrontendStyledLine::new(vec![Span::new("› ", Token::new(tokens::MESSAGE_USER))])
            .with_background(Token::new("message.userBackground"))
            .with_padding(Padding::new(usize::MAX, usize::MAX, 1, 1)),
    ];
    for prefix in [tinted_user_prefix(), hostile] {
        for width in 1..=4 {
            let lines = render_user_message("abc", width, &prefix);
            let laid = mote::terminal::layout_styled_lines(&lines, width, &UserBackgroundPalette);
            assert!(laid.iter().all(|row| row.cells.len() == width));
            let visible: String = laid
                .iter()
                .flat_map(|row| row.cells.iter())
                .map(|cell| cell.symbol.as_str())
                .collect::<String>()
                .chars()
                .filter(|ch| !ch.is_whitespace())
                .collect();
            if width == 4 {
                assert_eq!(visible, "›abc");
            } else {
                assert_eq!(visible, "abc");
            }
        }
        for width in 2..=4 {
            let lines = render_user_message("👩", width, &prefix);
            let laid = mote::terminal::layout_styled_lines(&lines, width, &UserBackgroundPalette);
            let visible: String = laid
                .iter()
                .flat_map(|row| row.cells.iter())
                .map(|cell| cell.symbol.as_str())
                .collect();
            if width == 4 {
                assert_eq!(visible.trim(), "› 👩");
            } else {
                assert_eq!(visible.trim(), "👩");
            }
        }
        let lines = render_user_message("👩", 1, &prefix);
        let laid = mote::terminal::layout_styled_lines(&lines, 1, &UserBackgroundPalette);
        assert!(laid.iter().all(|row| row.cells.len() == 1));
    }
}
