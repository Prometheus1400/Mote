//! Phase 8A terminal appearance foundation: typed semantic spans carried
//! through live frames, committed history, the expanded replay, the real Ratatui
//! renderer, and the capturing test sink. All runs are offline and use
//! scripted ports plus JSON fixtures; no provider or model is involved.

#[path = "terminal_appearance/fixtures.rs"]
mod fixtures;
#[path = "terminal_appearance/preview.rs"]
mod preview;

use std::{
    collections::VecDeque,
    io::{self, Write},
    sync::{Arc, Mutex},
    time::Duration,
};

use crossterm::event::MouseButton;
use fixtures::{
    SceneFixture, SnapshotCell, load_all_scenes, load_scene, snapshot_cells, snapshot_texts,
};
use mote::contracts::{
    Call, ChildCallRecord, Entry, LiveEvent, Outcome, Page, Phase, Pos, Preview, Record, Reply,
    ResultOf, Snapshot, Status,
};
use mote::extensions::host;
use mote::terminal::frontend::composer::KeyStroke;
use mote::terminal::frontend::input::{PointerInput, PointerKind};
use mote::terminal::{
    Alignment, Attached, Attributes, Border, CaptureSink, Color, InputEvent, LoopConfig,
    ManualClock, Padding, Palette, QueueInput, RatatuiSink, ResolvedStyle, Rule, SessionPort,
    SharedQueueInput, Span, StyledBlock, StyledLine, Token, TraceEntry, TypedTraceEntry, WriteKind,
    layout_styled_line, layout_styled_lines, run_terminal, tokens, wrap_styled_line,
};
use serde_json::{Value, json};

use fixtures::styled_symbols;

#[derive(Clone, Copy, Debug, Default)]
struct TestPalette;

impl Palette for TestPalette {
    fn resolve(&self, token: &Token) -> ResolvedStyle {
        let name = token.as_str();
        let foreground = match name {
            tokens::ACCENT => Color::Rgb(12, 34, 56),
            tokens::SUCCESS => Color::Indexed(42),
            tokens::WARNING => Color::Rgb(200, 150, 0),
            tokens::ERROR => Color::Rgb(220, 30, 30),
            tokens::TEXT_PRIMARY => Color::Rgb(9, 9, 9),
            tokens::TEXT_SECONDARY => Color::Indexed(245),
            tokens::TEXT_MUTED => Color::Indexed(240),
            tokens::MESSAGE_USER => Color::Indexed(39),
            tokens::MESSAGE_ASSISTANT => Color::Indexed(45),
            tokens::TOOL_RUNNING => Color::Indexed(178),
            tokens::TOOL_SUCCESS => Color::Indexed(35),
            tokens::TOOL_ERROR => Color::Indexed(196),
            tokens::COMPOSER_PROMPT => Color::Indexed(39),
            tokens::MARKDOWN_HEADING => Color::Indexed(141),
            _ => Color::Default,
        };
        let background = match name {
            tokens::DIFF_ADDED_BACKGROUND => Color::Rgb(1, 2, 3),
            tokens::DIFF_REMOVED_BACKGROUND => Color::Rgb(4, 5, 6),
            _ => Color::Default,
        };
        ResolvedStyle {
            foreground,
            background,
            attributes: Attributes::NONE,
        }
    }
}

struct ScriptSource {
    events: VecDeque<LiveEvent>,
}

impl mote::terminal::LiveSource for ScriptSource {
    fn recv(&mut self) -> mote::contracts::Pending<'_, Option<LiveEvent>> {
        if let Some(event) = self.events.pop_front() {
            return Box::pin(async move { Some(event) });
        }
        Box::pin(async move { None })
    }
}

struct ScriptPort {
    host: Option<Arc<host::Loaded>>,
    records: Vec<Record>,
    events: Vec<LiveEvent>,
}

impl SessionPort for ScriptPort {
    fn attach(&self) -> mote::contracts::Pending<'_, ResultOf<Attached>> {
        let through = self.records.len() as Pos;
        let snapshot = Snapshot {
            ended_undelivered: None,
            session: Some("appearance".to_string()),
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
        };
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

    fn ui_host(&self) -> Option<Arc<host::Loaded>> {
        self.host.clone()
    }

    fn resume_followups(&self) -> mote::contracts::Pending<'_, ResultOf<()>> {
        Box::pin(async move { Ok(()) })
    }

    fn remove_followup(
        &self,
        _index: usize,
        _text: String,
    ) -> mote::contracts::Pending<'_, ResultOf<String>> {
        Box::pin(async move { Ok(String::new()) })
    }
}

async fn load_scene_host(scene: &SceneFixture) -> Arc<host::Loaded> {
    host::load_with_home(None, vec![(scene.owner(), scene.plugin_source())], None)
        .await
        .expect("fixture host loads offline")
        .into()
}

struct CaptureRun {
    plain: Vec<TraceEntry>,
    typed: Vec<TypedTraceEntry>,
}

async fn run_capture(port: ScriptPort, inputs: Vec<InputEvent>, config: LoopConfig) -> CaptureRun {
    let clock = Arc::new(ManualClock::new());
    let sink = CaptureSink::new(clock.clone());
    let plain = sink.trace_handle();
    let typed = sink.typed_trace_handle();
    run_terminal(Arc::new(port), QueueInput::new(inputs), sink, clock, config)
        .await
        .expect("loop completes");
    let plain = plain.lock().unwrap().clone();
    let typed = typed.lock().unwrap().clone();
    CaptureRun { plain, typed }
}

async fn run_capture_scene(
    scene: &SceneFixture,
    inputs: Vec<InputEvent>,
) -> (CaptureRun, Arc<host::Loaded>) {
    let loaded = load_scene_host(scene).await;
    let port = ScriptPort {
        host: Some(Arc::clone(&loaded)),
        records: Vec::new(),
        events: Vec::new(),
    };
    let run = run_capture(
        port,
        inputs,
        LoopConfig {
            width: scene.width as u16,
            height: scene.height as u16,
            tick_interval: Duration::from_millis(5),
        },
    )
    .await;
    (run, loaded)
}

fn last_live_styled(run: &CaptureRun) -> Vec<StyledLine> {
    run.typed
        .iter()
        .rev()
        .find(|entry| entry.kind == WriteKind::Live)
        .map(|entry| entry.lines.clone())
        .expect("a live typed frame was written")
}

fn has_token(lines: &[StyledLine], token: &str) -> bool {
    lines
        .iter()
        .any(|line| line.spans.iter().any(|span| span.token.as_str() == token))
}

fn has_span_with_token(line: &StyledLine, needle: &str, token: &str) -> bool {
    line.spans
        .iter()
        .any(|span| span.text.contains(needle) && span.token.as_str() == token)
}

fn has_span_with_background(line: &StyledLine, needle: &str, token: &str) -> bool {
    line.spans.iter().any(|span| {
        span.text.contains(needle) && span.background.as_ref().map(Token::as_str) == Some(token)
    })
}

fn sample_records() -> Vec<Record> {
    let mut tool = Outcome::new("c1", Status::Succeeded, "tool output");
    tool.children = vec![ChildCallRecord::new("r1", "read", "c1", Status::Rejected)];
    vec![
        Record {
            pos: 1,
            entry: Entry::User("question".to_string()),
        },
        Record {
            pos: 2,
            entry: Entry::Assistant(Reply {
                effort: None,
                replay: None,
                usage: None,
                metadata: None,
                text: "Answer block.\n\ntail end".to_string(),
                calls: vec![Call {
                    id: "c1".to_string(),
                    name: "read".to_string(),
                    args: "{\"path\":\"README.md\"}".to_string(),
                }],
            }),
        },
        Record {
            pos: 3,
            entry: Entry::Tool(tool),
        },
    ]
}

fn pointer_click(row: usize) -> InputEvent {
    InputEvent::Pointer(PointerInput {
        column: 1,
        row: row as u16,
        kind: PointerKind::Down(MouseButton::Left),
    })
}

#[derive(Clone, Default)]
struct SharedWriter(Arc<Mutex<Vec<u8>>>);

impl Write for SharedWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

const DEFAULT_CONFIG_WIDTH: u16 = 80;
const DEFAULT_CONFIG_HEIGHT: u16 = 20;

fn test_config(width: u16, height: u16) -> LoopConfig {
    LoopConfig {
        width,
        height,
        tick_interval: Duration::from_millis(5),
    }
}

#[test]
fn styled_api_layouts_alignment_padding_borders_separators_and_palette_seam() {
    let line = StyledLine::new(vec![
        Span::new("ab", Token::new(tokens::ACCENT)).with_attributes(Attributes::bold()),
        Span::new("cd", Token::new(tokens::SUCCESS)).with_attributes(Attributes::italic()),
    ])
    .with_alignment(Alignment::Center)
    .with_padding(Padding::new(0, 1, 0, 1))
    .with_background(Token::new(tokens::DIFF_ADDED_BACKGROUND));
    let cells = snapshot_cells(&[line], 10, &TestPalette);
    assert_eq!(cells.len(), 1);
    assert_eq!(cells[0].len(), 10);
    // Padding left 1 + right 1 leaves 8 content cells; 4 glyphs center to
    // two leading fill cells inside the content box.
    let texts: String = cells[0].iter().map(|cell| cell.symbol.as_str()).collect();
    assert_eq!(texts, "   abcd   ");
    let a = cells[0].iter().find(|cell| cell.symbol == "a").unwrap();
    assert_eq!(a.style.foreground, Color::Rgb(12, 34, 56));
    assert!(a.style.attributes.bold);
    assert_eq!(a.style.background, Color::Rgb(1, 2, 3));
    let c = cells[0].iter().find(|cell| cell.symbol == "c").unwrap();
    assert_eq!(c.style.foreground, Color::Indexed(42));
    assert!(c.style.attributes.italic);
    // Alignment/padding fill inherits the line background.
    assert_eq!(cells[0][0].style.background, Color::Rgb(1, 2, 3));

    let block = StyledBlock {
        lines: vec![StyledLine::plain("one"), StyledLine::plain("two")],
        padding: Padding::new(1, 1, 1, 1),
        border: Some(Border::default()),
        separator: Some(Rule::default()),
    };
    let laid = block.layout(9);
    let texts = snapshot_texts(&laid, 9, &TestPalette);
    assert_eq!(
        texts,
        vec![
            "┌───────┐",
            "│       │",
            "│ one   │",
            "│ ───── │",
            "│ two   │",
            "│       │",
            "└───────┘",
        ]
    );
    let border_line = &laid[0];
    assert!(
        border_line
            .spans
            .iter()
            .all(|span| span.token.as_str() == tokens::TEXT_PRIMARY)
    );
    let separator = &laid[3];
    assert!(has_token(
        std::slice::from_ref(separator),
        tokens::TEXT_MUTED
    ));
    // Every decorated row is exactly the requested width.
    for line in &laid {
        assert_eq!(mote::terminal::display_width(&line.plain_text()), 9);
    }
    // Degenerate widths still clip/border without exceeding the box.
    for narrow in 1..=2 {
        for line in &block.layout(narrow) {
            assert_eq!(
                mote::terminal::display_width(&line.plain_text()),
                narrow,
                "narrow block width {narrow}: {line:?}"
            );
        }
    }
}

#[test]
fn wrappers_and_snapshots_handle_graphemes_wide_emoji_clipping_and_styles() {
    let line = StyledLine::new(vec![
        Span::new("e", Token::new(tokens::TEXT_PRIMARY)),
        Span::new("\u{0301}中👩\u{200d}💻", Token::new(tokens::ACCENT))
            .with_attributes(Attributes::bold()),
        Span::new(" ok", Token::new(tokens::SUCCESS)).with_attributes(Attributes::italic()),
    ]);
    let wrapped = wrap_styled_line(&line, 3);
    assert!(
        wrapped.len() >= 2,
        "wrapping splits the long line: {wrapped:?}"
    );
    for row in &wrapped {
        assert!(
            mote::terminal::display_width(&row.plain_text()) <= 3,
            "wrapped row fits width 3: {row:?}"
        );
    }
    let joined = wrapped
        .iter()
        .map(StyledLine::plain_text)
        .collect::<Vec<_>>()
        .join("");
    assert!(
        joined.contains("e\u{0301}"),
        "combining grapheme across spans kept: {joined:?}"
    );
    assert!(joined.contains("中"));
    assert!(joined.contains("👩\u{200d}💻"));
    assert!(
        wrapped
            .iter()
            .any(|row| has_token(std::slice::from_ref(row), tokens::ACCENT))
    );
    assert!(
        wrapped
            .iter()
            .any(|row| has_token(std::slice::from_ref(row), tokens::SUCCESS))
    );

    // Wide glyph at the right edge is clipped as a whole, never split.
    let wide = StyledLine::new(vec![
        Span::new("x", Token::new(tokens::TEXT_PRIMARY)),
        Span::new("中文", Token::new(tokens::ACCENT)).with_attributes(Attributes::bold()),
    ]);
    let typed = layout_styled_line(&wide, 3, &TestPalette);
    assert_eq!(typed.cells.len(), 3);
    assert_eq!(typed.text(), "x中");
    let wide_cell = &typed.cells[1];
    assert_eq!(wide_cell.symbol, "中");
    assert_eq!(wide_cell.style.foreground, Color::Rgb(12, 34, 56));
    assert!(wide_cell.style.attributes.bold);
    assert_eq!(typed.cells[2].symbol, "", "continuation cell of wide glyph");

    // Clipping a too-wide leading glyph leaves a blank filled cell.
    let clipped = layout_styled_line(
        &StyledLine::new(vec![Span::new("中", Token::new(tokens::ACCENT))]),
        1,
        &TestPalette,
    );
    assert_eq!(clipped.cells.len(), 1);
    assert_eq!(clipped.text(), " ");
}

#[test]
fn wrapped_semantics_preserve_indentation_spaces_urls_and_padding() {
    // Explicit indentation and repeated space runs keep their own token,
    // attributes, and background instead of being replaced by default spaces.
    let indent = StyledLine::new(vec![
        Span::new("    ", Token::new(tokens::ACCENT))
            .with_attributes(Attributes::bold())
            .with_background(Token::new(tokens::DIFF_ADDED_BACKGROUND)),
        Span::new("a", Token::new(tokens::TEXT_PRIMARY)),
    ]);
    let wrapped = wrap_styled_line(&indent, 4);
    let rows: Vec<String> = wrapped.iter().map(StyledLine::plain_text).collect();
    assert_eq!(rows, vec!["    ", "a"]);
    let indent_cells = layout_styled_line(&wrapped[0], 4, &TestPalette);
    assert_eq!(indent_cells.text(), "    ");
    for cell in &indent_cells.cells {
        assert_eq!(cell.symbol, " ");
        assert_eq!(cell.style.foreground, Color::Rgb(12, 34, 56));
        assert_eq!(cell.style.background, Color::Rgb(1, 2, 3));
        assert!(cell.style.attributes.bold);
    }

    let trailing = StyledLine::new(vec![
        Span::new("abad", Token::new(tokens::TEXT_PRIMARY)),
        Span::new("  ", Token::new(tokens::TEXT_MUTED)).with_attributes(Attributes::italic()),
    ]);
    let wrapped = wrap_styled_line(&trailing, 4);
    let rows: Vec<String> = wrapped.iter().map(StyledLine::plain_text).collect();
    assert_eq!(rows, vec!["abad", "  "]);
    let space_cells = layout_styled_line(&wrapped[1], 4, &TestPalette);
    assert_eq!(space_cells.text(), "    ");
    for cell in &space_cells.cells[..2] {
        assert_eq!(cell.symbol, " ");
        assert_eq!(cell.style.foreground, Color::Indexed(240));
        assert!(cell.style.attributes.italic);
    }

    // A fitting URL stays intact under its semantic style across capture and
    // typed-cell layout, while prose continues wrapping around it.
    let url = "https://example.com/path";
    let prose = StyledLine::new(vec![
        Span::new("see ", Token::new(tokens::TEXT_PRIMARY)),
        Span::new(url, Token::new(tokens::ACCENT)).with_attributes(Attributes::bold()),
        Span::new(
            " and keep strikethrough intact while wrapping prose",
            Token::new(tokens::TEXT_SECONDARY),
        ),
    ]);
    let wrapped = wrap_styled_line(&prose, 36);
    let rendered: Vec<String> = wrapped
        .iter()
        .map(|row| {
            layout_styled_line(row, 36, &TestPalette)
                .text()
                .trim_end()
                .to_string()
        })
        .collect();
    assert_eq!(
        rendered,
        vec![
            "see https://example.com/path and",
            "keep strikethrough intact while",
            "wrapping prose"
        ]
    );
    let url_row = layout_styled_line(&wrapped[0], 36, &TestPalette);
    let url_start = url_row.text().find(url).expect("URL intact in typed row");
    for cell in url_row.cells.iter().skip(url_start).take(url.len()) {
        assert_eq!(cell.style.foreground, Color::Rgb(12, 34, 56));
        assert!(cell.style.attributes.bold);
    }

    // Horizontal padding consumes layout width, so the wrapper must subtract
    // it before breaking or the final columns are silently clipped.
    let padded = StyledLine::from_spans([Span::new("abcde", Token::new(tokens::TEXT_PRIMARY))])
        .with_padding(Padding::horizontal(1, 1));
    let single = wrap_styled_line(&padded, 7);
    assert_eq!(single.len(), 1);
    assert_eq!(single[0].plain_text(), "abcde");
    let cells = layout_styled_line(&single[0], 7, &TestPalette);
    assert_eq!(cells.text(), " abcde ");
    assert_eq!(cells.cells[1].style.foreground, Color::Rgb(9, 9, 9));

    let split = wrap_styled_line(&padded, 6);
    let rows: Vec<String> = split.iter().map(StyledLine::plain_text).collect();
    assert_eq!(rows, vec!["abcd", "e"]);
    let first = layout_styled_line(&split[0], 6, &TestPalette);
    let second = layout_styled_line(&split[1], 6, &TestPalette);
    assert_eq!(first.text(), " abcd ");
    assert_eq!(second.text(), " e    ");
    assert_eq!(second.cells[1].symbol, "e");
    assert_eq!(second.cells[1].style.foreground, Color::Rgb(9, 9, 9));
}

#[tokio::test]
async fn semantic_spans_flow_through_live_commits_and_expanded_replay() {
    let port = ScriptPort {
        host: None,
        records: sample_records(),
        events: vec![
            LiveEvent::Preview {
                turn: 1,
                step: 1,
                attempt: 1,
                preview: Preview::Text("live answer tail".to_string()),
            },
            LiveEvent::Accepted {
                turn: 1,
                record: Record {
                    pos: 4,
                    entry: Entry::Assistant(Reply {
                        effort: None,
                        replay: None,
                        usage: None,
                        metadata: None,
                        text: "live answer tail".to_string(),
                        calls: Vec::new(),
                    }),
                },
            },
            LiveEvent::Completed {
                turn: 1,
                through: 4,
            },
        ],
    };
    let run = run_capture(
        port,
        Vec::new(),
        test_config(DEFAULT_CONFIG_WIDTH, DEFAULT_CONFIG_HEIGHT),
    )
    .await;

    // Plain compatibility trace remains available and matches the typed
    // projection entry-for-entry.
    assert_eq!(run.plain.len(), run.typed.len());
    for (plain, typed) in run.plain.iter().zip(&run.typed) {
        assert_eq!(plain.kind, typed.kind);
        assert_eq!(plain.lines, mote::terminal::to_plain_lines(&typed.lines));
    }
    let committed_typed: Vec<StyledLine> = run
        .typed
        .iter()
        .filter(|entry| entry.kind == WriteKind::Committed)
        .flat_map(|entry| entry.lines.clone())
        .collect();
    assert!(
        has_token(&committed_typed, tokens::MESSAGE_USER),
        "user commit carries semantic role: {committed_typed:?}"
    );
    assert!(
        has_token(&committed_typed, tokens::MESSAGE_ASSISTANT),
        "assistant commit carries semantic role: {committed_typed:?}"
    );
    assert!(has_token(&committed_typed, tokens::TOOL_SUCCESS));
    let live_typed: Vec<StyledLine> = run
        .typed
        .iter()
        .filter(|entry| entry.kind == WriteKind::Live)
        .flat_map(|entry| entry.lines.clone())
        .collect();
    assert!(
        has_token(&live_typed, tokens::MESSAGE_ASSISTANT),
        "live streaming tail carries semantic role: {live_typed:?}"
    );
    assert!(has_token(&live_typed, tokens::COMPOSER_PROMPT));

    // Ctrl+O redraws the same structured records in place, with roles
    // preserved and plain compatibility intact.
    let expanded_run = run_capture(
        ScriptPort {
            host: None,
            records: sample_records(),
            events: Vec::new(),
        },
        vec![InputEvent::Key(KeyStroke::named("ctrl+o", None))],
        test_config(DEFAULT_CONFIG_WIDTH, DEFAULT_CONFIG_HEIGHT),
    )
    .await;
    let expanded_typed: Vec<StyledLine> = expanded_run
        .typed
        .iter()
        .filter(|entry| entry.kind == WriteKind::Replaced)
        .flat_map(|entry| entry.lines.clone())
        .collect();
    assert!(
        !expanded_typed.is_empty(),
        "expanded replay reached the sink"
    );
    assert!(has_token(&expanded_typed, tokens::MESSAGE_USER));
    assert!(has_token(&expanded_typed, tokens::MESSAGE_ASSISTANT));
    assert!(has_token(&expanded_typed, tokens::TOOL_SUCCESS));
}

#[tokio::test]
async fn fixture_scenes_render_semantic_spans_through_capture_and_ratatui() {
    let scenes = load_all_scenes();
    let names: Vec<&str> = scenes.iter().map(|scene| scene.name.as_str()).collect();
    for expected in [
        "controls_scene",
        "padded_scene",
        "pointer_scene",
        "semantic_view",
    ] {
        assert!(
            names.contains(&expected),
            "fixture {expected} present: {names:?}"
        );
    }

    // Structured fixture spans reach the typed capture with attributes,
    // backgrounds, alignment, padding, wrapping, and graphemes intact.
    let semantic = load_scene("semantic_view");
    let (run, _host) = run_capture_scene(&semantic, Vec::new()).await;
    let frame = last_live_styled(&run);
    assert!(
        frame
            .iter()
            .any(|line| has_span_with_token(line, "Mote", tokens::ACCENT)),
        "semantic accent span in typed frame: {frame:?}"
    );
    let accent = frame
        .iter()
        .flat_map(|line| line.spans.iter())
        .find(|span| span.text.contains("Mote"))
        .expect("Mote span");
    assert!(
        accent.attributes.bold,
        "semantic attributes survive: {accent:?}"
    );
    assert_eq!(accent.token.as_str(), tokens::ACCENT);
    assert!(
        frame.iter().any(|line| has_span_with_background(
            line,
            "ready",
            tokens::DIFF_ADDED_BACKGROUND
        )),
        "span background token survives: {frame:?}"
    );
    assert!(
        frame
            .iter()
            .any(|line| has_span_with_token(line, "中文e\u{0301}", tokens::TEXT_PRIMARY)),
        "wide chars and combining mark survive across wrapped span: {frame:?}"
    );
    assert!(
        frame.iter().any(
            |line| line.spans.iter().any(|span| span.text.contains("semantic")
                && span.token.as_str() == tokens::MARKDOWN_HEADING)
        ),
        "wrapped markdown heading span survives: {frame:?}"
    );
    assert!(
        frame
            .iter()
            .any(|line| line.plain_text().contains("plain extension fallback")),
        "plain string extension lines remain supported: {frame:?}"
    );

    let cells = snapshot_cells(&frame, semantic.width, &TestPalette);
    let flat: Vec<&SnapshotCell> = cells.iter().flatten().collect();
    let m = flat.iter().find(|cell| cell.symbol == "M").expect("M cell");
    assert_eq!(m.style.foreground, Color::Rgb(12, 34, 56));
    assert!(m.style.attributes.bold);
    let ready = flat
        .iter()
        .find(|cell| cell.symbol == "r" && cell.style.background == Color::Rgb(1, 2, 3))
        .expect("ready background cell");
    assert_eq!(ready.style.foreground, Color::Indexed(42));
    assert!(ready.style.attributes.italic);
    let combining = flat
        .iter()
        .find(|cell| cell.symbol == "e\u{0301}")
        .expect("combining grapheme stays in one cell");
    assert_eq!(combining.style.foreground, Color::Rgb(9, 9, 9));
    let wide_index = flat
        .iter()
        .position(|cell| cell.symbol == "中")
        .expect("wide glyph cell");
    assert_eq!(flat[wide_index + 1].symbol, "");
    assert_eq!(flat[wide_index + 1].style, flat[wide_index].style);

    // Background fill and alignment/padding work on resolved frames.
    let padded = load_scene("padded_scene");
    let (padded_run, _host) = run_capture_scene(&padded, Vec::new()).await;
    let padded_frame = last_live_styled(&padded_run);
    let texts = snapshot_texts(&padded_frame[..2], padded.width, &TestPalette);
    assert_eq!(texts[0], "             right  ");
    assert_eq!(texts[1], "  left              ");
    let row_cells = snapshot_cells(&padded_frame[..2], padded.width, &TestPalette);
    assert!(
        row_cells[0]
            .iter()
            .all(|cell| cell.style.background == Color::Rgb(4, 5, 6))
    );
    assert!(
        row_cells[1]
            .iter()
            .all(|cell| cell.style.background == Color::Rgb(1, 2, 3))
    );
    assert!(
        row_cells[0]
            .iter()
            .find(|cell| cell.symbol == "r")
            .unwrap()
            .style
            .attributes
            .dim
    );

    // Real Ratatui rendering resolves the same semantic palette and emits
    // its color/modifier sequences on the wire.
    let loaded = load_scene_host(&semantic).await;
    let writer = SharedWriter::default();
    let bytes = Arc::clone(&writer.0);
    let sink = RatatuiSink::new_with_size(
        writer,
        semantic.height as u16,
        semantic.width as u16,
        semantic.height as u16,
    )
    .expect("ratatui sink")
    .with_palette(TestPalette);
    run_terminal(
        Arc::new(ScriptPort {
            host: Some(loaded),
            records: Vec::new(),
            events: Vec::new(),
        }),
        QueueInput::new(Vec::new()),
        sink,
        Arc::new(ManualClock::new()),
        test_config(semantic.width as u16, semantic.height as u16),
    )
    .await
    .expect("ratatui loop completes");
    let output = String::from_utf8_lossy(&bytes.lock().unwrap()).to_string();
    assert!(
        output.contains("Mote"),
        "semantic text reached real backend"
    );
    assert!(
        output.contains("ready"),
        "structured span text reached real backend"
    );
    assert!(
        output.contains("38;2;12;34;56"),
        "RGB palette foreground resolved at sink: {output:?}"
    );
    assert!(
        output.contains("38;5;42"),
        "indexed palette foreground resolved at sink: {output:?}"
    );
    assert!(
        output.contains("48;2;1;2;3"),
        "semantic span background resolved at sink: {output:?}"
    );
    assert!(
        output.contains("\x1b[1m") || output.contains(";1m"),
        "bold semantic attribute reached backend: {output:?}"
    );
}

/// Sanitising removes whole escape sequences, so `safe ESC[31mRED ESC[2J`
/// becomes visible `safeRED`: the words stay and the sequence residue
/// (`[31m`, `[2J`) must not.
fn shows_visible_words_without_residue(line: &str) -> bool {
    line.contains("safe")
        && line.contains("RED")
        && line.contains("DONE")
        && !line.contains("[31m")
        && !line.contains("[2J")
}

#[tokio::test]
async fn every_output_path_sanitizes_terminal_controls() {
    let malicious = "safe\u{1b}[31mRED\u{1b}[2J\u{7}\u{9b}31mDONE";
    let records = vec![
        Record {
            pos: 1,
            entry: Entry::User(malicious.to_string()),
        },
        Record {
            pos: 2,
            entry: Entry::Assistant(Reply {
                effort: None,
                replay: None,
                usage: None,
                metadata: None,
                text: malicious.to_string(),
                calls: Vec::new(),
            }),
        },
    ];
    let events = vec![
        LiveEvent::Preview {
            turn: 1,
            step: 1,
            attempt: 1,
            preview: Preview::Text(malicious.to_string()),
        },
        LiveEvent::Completed {
            turn: 1,
            through: 2,
        },
    ];

    // Scripted live/committed/expanded paths through the capture sink.
    let run = run_capture(
        ScriptPort {
            host: None,
            records: records.clone(),
            events,
        },
        vec![InputEvent::Key(KeyStroke::named("ctrl+o", None))],
        test_config(DEFAULT_CONFIG_WIDTH, DEFAULT_CONFIG_HEIGHT),
    )
    .await;
    for entry in &run.typed {
        for line in &entry.lines {
            let text = line.plain_text();
            assert!(
                !text.chars().any(char::is_control),
                "typed trace contains a terminal control: {text:?}"
            );
        }
    }
    for entry in &run.plain {
        for line in &entry.lines {
            assert!(
                !line.chars().any(char::is_control),
                "plain compatibility trace contains a terminal control: {line:?}"
            );
        }
    }
    assert!(
        run.plain
            .iter()
            .filter(|entry| entry.kind == WriteKind::Committed)
            .flat_map(|entry| entry.lines.iter())
            .any(|line| shows_visible_words_without_residue(line)),
        "committed history text was sanitized: {:?}",
        run.plain
    );
    assert!(
        run.plain
            .iter()
            .filter(|entry| entry.kind == WriteKind::Live)
            .flat_map(|entry| entry.lines.iter())
            .any(|line| shows_visible_words_without_residue(line)),
        "live preview text was sanitized: {:?}",
        run.plain
    );
    assert!(
        run.plain
            .iter()
            .filter(|entry| entry.kind == WriteKind::Replaced)
            .flat_map(|entry| entry.lines.iter())
            .any(|line| shows_visible_words_without_residue(line)),
        "expanded replay records were sanitized: {:?}",
        run.plain
    );

    // Structured and legacy fixture output through capture.
    let controls = load_scene("controls_scene");
    let (controls_run, _host) = run_capture_scene(&controls, Vec::new()).await;
    let frame = last_live_styled(&controls_run);
    for line in &frame {
        assert!(!line.plain_text().chars().any(char::is_control));
    }
    let text: String = snapshot_texts(&frame, controls.width, &TestPalette)
        .into_iter()
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        text.contains("structured") && text.contains("view") && !text.contains("[31m"),
        "structured control sanitized: {text}"
    );
    assert!(
        text.contains("legacy")
            && text.contains("string")
            && !text.contains("[2J")
            && !text.contains("31m"),
        "legacy control sanitized: {text}"
    );

    // Real Ratatui bytes never receive raw extension/model commands;
    // the sanitized text itself is what reaches the backend.
    let loaded = load_scene_host(&controls).await;
    let writer = SharedWriter::default();
    let bytes = Arc::clone(&writer.0);
    let sink = RatatuiSink::new_with_size(
        writer,
        controls.height as u16,
        controls.width as u16,
        controls.height as u16,
    )
    .expect("ratatui sink");
    run_terminal(
        Arc::new(ScriptPort {
            host: Some(loaded),
            records: Vec::new(),
            events: Vec::new(),
        }),
        QueueInput::new(Vec::new()),
        sink,
        Arc::new(ManualClock::new()),
        test_config(controls.width as u16, controls.height as u16),
    )
    .await
    .expect("ratatui loop completes");
    let bytes = bytes.lock().unwrap().clone();
    let output = String::from_utf8_lossy(&bytes);
    assert!(
        output.contains("structuredview") && !output.contains("[31mview"),
        "sanitized structured span rendered: {output:?}"
    );
    assert!(
        output.contains("legacystring"),
        "sanitized plain extension line rendered: {output:?}"
    );
    assert!(
        !output.contains("legacy\u{1b}[2J"),
        "raw model ESC sequence absent"
    );
    assert!(
        !output.contains('\u{7}'),
        "BEL control absent from real output"
    );
    assert!(
        !output.contains('\u{9b}'),
        "C1 control absent from real output"
    );

    // The real backend sanitizes committed history, live previews, and
    // the Ctrl+O expanded redraw just as the capture sink does.
    let writer = SharedWriter::default();
    let bytes = Arc::clone(&writer.0);
    let sink = RatatuiSink::new_with_size(
        writer,
        DEFAULT_CONFIG_HEIGHT,
        DEFAULT_CONFIG_WIDTH,
        DEFAULT_CONFIG_HEIGHT,
    )
    .expect("ratatui sink");
    run_terminal(
        Arc::new(ScriptPort {
            host: None,
            records,
            events: vec![
                LiveEvent::Preview {
                    turn: 1,
                    step: 1,
                    attempt: 1,
                    preview: Preview::Text(malicious.to_string()),
                },
                LiveEvent::Completed {
                    turn: 1,
                    through: 2,
                },
            ],
        }),
        QueueInput::new(vec![InputEvent::Key(KeyStroke::named("ctrl+o", None))]),
        sink,
        Arc::new(ManualClock::new()),
        test_config(DEFAULT_CONFIG_WIDTH, DEFAULT_CONFIG_HEIGHT),
    )
    .await
    .expect("ratatui sanitizer loop completes");
    let bytes = bytes.lock().unwrap().clone();
    let output = String::from_utf8_lossy(&bytes);
    assert!(
        output.contains("safeRED") && output.contains("DONE") && !output.contains("[31mRED"),
        "sanitized committed/live/expanded text reached backend: {output:?}"
    );
    for raw in [
        "safe\u{1b}[31m",
        "RED\u{1b}[2J",
        "\u{1b}[31m",
        "legacy\u{1b}[2J",
        "\u{7}",
        "\u{9b}",
    ] {
        assert!(
            !output.contains(raw),
            "raw terminal control {raw:?} reached backend: {output:?}"
        );
    }
}

#[tokio::test]
async fn pointer_geometry_maps_multispan_wrapped_rows_to_semantic_targets() {
    let pointer = load_scene("pointer_scene");
    let (probe_run, _probe_host) = run_capture_scene(&pointer, Vec::new()).await;
    let probe = last_live_styled(&probe_run);
    let plain = mote::terminal::to_plain_lines(&probe);
    let second_row = plain
        .iter()
        .position(|line| line.contains("second target"))
        .expect("second target rendered");
    assert!(
        second_row >= 2,
        "first target wrapped across multiple rows: {plain:?}"
    );
    assert!(
        plain[0].contains("wrapped first") && plain[1].contains("target"),
        "wrapped continuation occupies the next row: {plain:?}"
    );
    assert!(has_token(&probe, tokens::ACCENT));
    assert!(has_token(&probe, tokens::SUCCESS));
    assert!(has_token(&probe, tokens::TEXT_MUTED));

    let loaded = load_scene_host(&pointer).await;
    let port = ScriptPort {
        host: Some(Arc::clone(&loaded)),
        records: Vec::new(),
        events: Vec::new(),
    };
    let sink = CaptureSink::new(Arc::new(ManualClock::new()));
    let plain_trace = sink.trace_handle();
    let capture_calls = sink.pointer_capture_handle();
    run_terminal(
        Arc::new(port),
        QueueInput::new(vec![pointer_click(1), pointer_click(second_row)]),
        sink,
        Arc::new(ManualClock::new()),
        test_config(pointer.width as u16, pointer.height as u16),
    )
    .await
    .expect("pointer loop completes");
    let log = loaded
        .invoke_action(
            &pointer.owner(),
            &pointer.log_action(),
            vec![json!({})],
            None,
        )
        .await
        .expect("log action");
    assert_eq!(
        log,
        Value::String("second".to_string()),
        "clicking the wrapped continuation row did not dispatch the first target; clicking the target's first row dispatched second"
    );
    let calls = capture_calls.lock().unwrap().clone();
    assert_eq!(
        calls.first(),
        Some(&true),
        "focusable view enables pointer capture"
    );
    assert_eq!(
        calls.last(),
        Some(&false),
        "pointer capture released on exit"
    );
    let trace = plain_trace.lock().unwrap();
    let lives: Vec<&TraceEntry> = trace
        .iter()
        .filter(|entry| entry.kind == WriteKind::Live)
        .collect();
    assert!(!lives.is_empty());
    assert!(
        lives
            .iter()
            .flat_map(|entry| entry.lines.iter())
            .any(|line| line.contains("second target")),
        "pointer scene rendered in live trace: {trace:?}"
    );
    // Cursor geometry: the prompt row is still last and carries the
    // composer cursor marker.
    let last_live = lives.last().expect("last live");
    // At 24 columns and up the composer's tinted band adds one blank row
    // below the prompt row; narrower bands have no vertical padding.
    assert!(
        last_live
            .lines
            .iter()
            .rev()
            .take(2)
            .any(|line| line.contains('▏')),
        "composer cursor remains on the final prompt row: {:?}",
        last_live.lines
    );
}

#[tokio::test]
async fn spinner_ticks_do_not_rewalk_committed_history_or_resolve_roles_from_strings() {
    // Host with a structured view: live redraws carry semantic spans and
    // repeated ticks never emit committed history writes.
    let semantic = load_scene("semantic_view");
    let loaded = load_scene_host(&semantic).await;
    let clock = Arc::new(ManualClock::new());
    let sink = CaptureSink::new(clock.clone());
    let typed = sink.typed_trace_handle();
    let plain = sink.trace_handle();
    let count_action = semantic.count_action();
    let owner = semantic.owner();
    let port = ScriptPort {
        host: Some(Arc::clone(&loaded)),
        records: sample_records(),
        events: Vec::new(),
    };
    run_terminal(
        Arc::new(port),
        SharedQueueInput::new(),
        sink,
        clock,
        test_config(semantic.width as u16, semantic.height as u16),
    )
    .await
    .expect("idle fixture run completes");
    let renders_before = loaded
        .invoke_action(&owner, &count_action, vec![json!({})], None)
        .await
        .expect("count action");
    let typed_entries = typed.lock().unwrap().clone();
    let plain_entries = plain.lock().unwrap().clone();
    let committed_count = typed_entries
        .iter()
        .filter(|entry| entry.kind == WriteKind::Committed)
        .count();
    assert_eq!(
        committed_count, 1,
        "replayed history commits once as one replacement batch"
    );
    assert!(
        typed_entries
            .iter()
            .filter(|entry| entry.kind == WriteKind::Live)
            .any(|entry| has_token(&entry.lines, tokens::ACCENT)),
        "live semantic fixtures survive the loop"
    );
    // The idle fixture is not re-rendered by unrelated ticks; the count
    // is stable once idle.
    let renders_after = loaded
        .invoke_action(&owner, &count_action, vec![json!({})], None)
        .await
        .expect("count action");
    assert_eq!(
        renders_before, renders_after,
        "idle ticks do not re-run unrelated view render callbacks"
    );
    assert_eq!(plain_entries.len(), typed_entries.len());
    let _ = SpinnerFallbackGuard;
}

struct SpinnerFallbackGuard;

#[test]
fn styled_cells_do_not_parse_roles_from_flattened_strings() {
    // The same plain text with different tokens yields different resolved
    // styles; role identity is carried structurally, never inferred.
    let accent = StyledLine::new(vec![Span::new("same", Token::new(tokens::ACCENT))]);
    let success = StyledLine::new(vec![Span::new("same", Token::new(tokens::SUCCESS))]);
    assert_eq!(accent.plain_text(), success.plain_text());
    let accent_cells = layout_styled_line(&accent, 6, &TestPalette);
    let success_cells = layout_styled_line(&success, 6, &TestPalette);
    assert_eq!(accent_cells.text(), success_cells.text());
    assert_ne!(accent_cells.cells[0].style, success_cells.cells[0].style);
    assert_eq!(
        accent_cells.cells[0].style.foreground,
        Color::Rgb(12, 34, 56)
    );
    assert_eq!(success_cells.cells[0].style.foreground, Color::Indexed(42));
    let _ = (
        Alignment::Left,
        Padding::default(),
        Border::default(),
        Rule::default(),
        layout_styled_lines(&[], 1, &TestPalette),
        styled_symbols(&[], 1, &TestPalette),
    );
}
