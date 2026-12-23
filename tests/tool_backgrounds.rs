//! Tool header decoration coverage for Phase 8F. UI tool hooks provide
//! semantic backgrounds and padding on their header line; Rust propagates
//! that presentation over the Rust-owned detail rows without another callback.

use std::sync::Arc;

use serde_json::{Value, json};

use mote::contracts::{Call, Entry, Outcome, Pos, Record, Reply, Status};
use mote::extensions::assets::BundledSources;
use mote::extensions::host::{self, Loaded};
use mote::terminal::frontend::render::MessagePrefixes;
use mote::terminal::frontend::render::markdown::MarkdownStyle;
use mote::terminal::frontend::styled::{
    DefaultPalette, Padding, Span, StyledLine, Token, layout_styled_line, tokens,
};
use mote::terminal::frontend::tool_presentation::{
    PresentationLimits, ToolDetailLevel, ToolHistorySummaryState, ToolPresentation,
    presentation_detail_lines, render_tool_history_styled,
};

const TOOL_PENDING_BACKGROUND: &str = "tool.pendingBackground";
const TOOL_SUCCESS_BACKGROUND: &str = "tool.successBackground";
const TOOL_ERROR_BACKGROUND: &str = "tool.errorBackground";

const UI_OWNERS: [&str; 5] = [
    "bundled.status",
    "bundled.theme.default-dark",
    "bundled.theme.default-light",
    "bundled.theme.terminal",
    "bundled.preset.default",
];

async fn load_ui(plugin: Option<(&str, &str)>) -> Arc<Loaded> {
    let mut specs = BundledSources::embedded_only().specs_for(&UI_OWNERS);
    if let Some((owner, source)) = plugin {
        specs.push((owner.to_string(), source.to_string()));
    }
    Arc::new(
        host::load_with_home(None, specs, None)
            .await
            .expect("tool background UI fixture load"),
    )
}

fn call(id: &str, name: &str, args: Value) -> Call {
    Call {
        id: id.into(),
        name: name.into(),
        args: args.to_string(),
    }
}

fn outcome(id: &str, status: Status, content: &str) -> Outcome {
    Outcome::new(id, status, content)
}

fn record(pos: Pos, entry: Entry) -> Record {
    Record { pos, entry }
}

fn turn_records(call: &Call, outcome: &Outcome) -> Vec<Record> {
    vec![
        record(
            1,
            Entry::Assistant(Reply {
                text: String::new(),
                calls: vec![call.clone()],
                usage: None,
                metadata: None,
            }),
        ),
        record(2, Entry::Tool(outcome.clone())),
    ]
}

async fn full_rows(loaded: &Loaded, records: &[Record], width: usize) -> Vec<StyledLine> {
    render_tool_history_styled(
        loaded,
        records,
        width,
        &MarkdownStyle::default(),
        &MessagePrefixes::default(),
    )
    .await
    .into_iter()
    .flat_map(|block| block.rows)
    .collect()
}

async fn summary_rows(loaded: &Loaded, records: &[Record], width: usize) -> Vec<StyledLine> {
    let mut summary = ToolHistorySummaryState::new();
    summary
        .render_page_styled(
            loaded,
            records,
            width,
            &MarkdownStyle::default(),
            &MessagePrefixes::default(),
        )
        .await
        .into_iter()
        .flat_map(|block| block.rows)
        .collect()
}

fn background(line: &StyledLine) -> Option<&str> {
    line.background.as_ref().map(|token| token.as_str())
}

fn edit_fixture() -> (Call, Outcome) {
    let ed = call(
        "edit-1",
        "edit",
        json!({"path": "src/lib.rs", "old": "old\n", "new": "new\n"}),
    );
    let result = outcome(
        "edit-1",
        Status::Succeeded,
        "Replaced 1 occurrence in src/lib.rs.",
    );
    (ed, result)
}

#[tokio::test]
async fn default_summary_and_full_view_render_compact_unboxed_tools() {
    let loaded = load_ui(None).await;
    let (ed, result) = edit_fixture();
    let records = turn_records(&ed, &result);

    let summary = summary_rows(&loaded, &records, 64).await;
    let full = full_rows(&loaded, &records, 64).await;
    for (label, rows) in [("summary", &summary), ("full", &full)] {
        assert_eq!(
            rows.iter()
                .filter(|line| line.plain_text().is_empty())
                .count(),
            1,
            "{label}: only the grouping separator is blank; no boxed top/bottom padding"
        );
        assert!(
            rows.first()
                .is_some_and(|line| line.plain_text().is_empty()),
            "{label}: grouping separator precedes the compact header"
        );
        assert!(
            rows.last()
                .is_some_and(|line| !line.plain_text().is_empty()),
            "{label}: no bottom padding row"
        );
        assert!(
            rows.iter().all(|line| {
                line.padding.top == 0
                    && line.padding.right == 0
                    && line.padding.bottom == 0
                    && line.padding.left <= 1
            }),
            "{label}: default tools add no vertical or right padding"
        );
        let header = rows
            .iter()
            .find(|line| line.plain_text().starts_with("▸ edit src/lib.rs"))
            .expect("default header");
        assert!(
            header.plain_text().contains("+1 -1"),
            "{label}: compact summary remains beside the header: {:?}",
            header.plain_text()
        );
        assert_eq!(background(header), None, "{label}: header is unboxed");
        assert_eq!(
            (
                header.padding.top,
                header.padding.right,
                header.padding.bottom,
                header.padding.left,
            ),
            (0, 0, 0, 1),
            "{label}: compact header reserves one leading cell"
        );
        let removed = rows
            .iter()
            .find(|line| line.plain_text() == "1 -old")
            .expect("removed diff row");
        assert_eq!(
            background(removed),
            Some(tokens::DIFF_REMOVED_BACKGROUND),
            "{label}: explicit diff backgrounds remain"
        );
        let added = rows
            .iter()
            .find(|line| line.plain_text() == "1 +new")
            .expect("added diff row");
        assert_eq!(background(added), Some(tokens::DIFF_ADDED_BACKGROUND));
        let detail = rows
            .iter()
            .find(|line| line.plain_text().contains("Replaced 1 occurrence"))
            .expect("bounded result row");
        assert_eq!(
            background(detail),
            None,
            "{label}: plain detail rows are unboxed"
        );
        assert!(
            rows.iter().all(|line| !matches!(
                background(line),
                Some(TOOL_PENDING_BACKGROUND | TOOL_SUCCESS_BACKGROUND | TOOL_ERROR_BACKGROUND)
            )),
            "{label}: default tools never apply row background tokens"
        );
    }
}

#[tokio::test]
async fn grouped_summaries_separate_calls_without_boxing_rows() {
    let loaded = load_ui(None).await;
    let first = call("read-1", "read", json!({"path": "src/a.rs"}));
    let second = call("read-2", "read", json!({"path": "src/b.rs"}));
    let first_outcome = outcome("read-1", Status::Succeeded, "one\n");
    let second_outcome = outcome("read-2", Status::Failed, "two\n");
    let records = vec![
        record(
            1,
            Entry::Assistant(Reply {
                text: String::new(),
                calls: vec![first, second],
                usage: None,
                metadata: None,
            }),
        ),
        record(2, Entry::Tool(first_outcome)),
        record(3, Entry::Tool(second_outcome)),
    ];

    let rows = summary_rows(&loaded, &records, 64).await;
    let texts: Vec<String> = rows.iter().map(StyledLine::plain_text).collect();
    assert_eq!(
        texts.len(),
        6,
        "two compact calls produce header/detail rows: {texts:?}"
    );
    assert_eq!(texts[0], "");
    assert!(texts[1].starts_with("▸ read"), "{:?}", texts[1]);
    assert_eq!(texts[2], "one");
    assert_eq!(texts[3], "");
    assert!(texts[4].starts_with("✗ read"), "{:?}", texts[4]);
    assert_eq!(texts[5], "two");
    assert!(
        rows.iter().all(|line| line.background.is_none()),
        "default tool rows are unboxed: {rows:#?}"
    );
    assert!(
        rows.iter().all(|line| {
            line.padding.top == 0
                && line.padding.right == 0
                && line.padding.bottom == 0
                && line.padding.left <= 1
        }),
        "default tool rows add no vertical or right padding: {rows:#?}"
    );
    assert_eq!(rows[0].padding, Default::default());
    assert_eq!(rows[3].padding, Default::default());
    for row in [1, 2, 4, 5] {
        assert_eq!(rows[row].padding, Padding::new(0, 0, 0, 1));
    }
    assert_eq!(rows[1].spans[0].token, Token::new("text.muted"));
    assert_eq!(rows[4].spans[0].token, Token::new("tool.error"));
}

const COUNTING_DECORATED_TOOLS: &str = r##"return { setup = function()
    local calls = 0
    mote.ui.tools(function(ctx)
        calls = calls + 1
        return {
            spans = {
                { text = "CALL-" .. tostring(calls) .. " " .. (ctx.name or ""), token = "tool.name" },
            },
            background = "tool.pendingBackground",
            padding = { left = 1, right = 1, top = 1, bottom = 1 },
        }
    end)
end }"##;

#[tokio::test]
async fn decoration_uses_one_header_callback_regardless_of_hook_source() {
    let loaded = load_ui(Some(("test.quiet-tools", COUNTING_DECORATED_TOOLS))).await;
    let read = call("read-1", "read", json!({"path": "src/main.rs"}));
    let result = outcome("read-1", Status::Succeeded, "alpha\nbeta\n");
    let records = turn_records(&read, &result);

    let rows = full_rows(&loaded, &records, 48).await;
    let header = rows
        .iter()
        .find(|line| line.plain_text().starts_with("CALL-1 read"))
        .expect("single decorated header callback");
    assert_eq!(background(header), Some(TOOL_PENDING_BACKGROUND));
    assert!(
        rows.iter()
            .all(|line| !line.plain_text().contains("CALL-2")),
        "detail propagation must not invoke the tools hook again"
    );
    let first = rows.first().unwrap();
    let last = rows.last().unwrap();
    assert!(first.plain_text().is_empty());
    assert!(last.plain_text().is_empty());
    assert_eq!(background(first), Some(TOOL_PENDING_BACKGROUND));
    assert_eq!(background(last), Some(TOOL_PENDING_BACKGROUND));
    for body in ["alpha", "beta"] {
        let row = rows
            .iter()
            .find(|line| line.plain_text() == body)
            .expect("detail row");
        assert_eq!(background(row), Some(TOOL_PENDING_BACKGROUND));
        assert_eq!(row.padding.left, 1);
        assert_eq!(row.padding.right, 1);
    }
}

const PLAIN_TOOLS: &str = r#"return { setup = function()
    mote.ui.tools(function(_ctx)
        return { spans = { { text = "PLAIN", token = "tool.name" } } }
    end)
end }"#;

#[tokio::test]
async fn undecorated_header_leaves_full_detail_rows_unchanged() {
    let loaded = load_ui(Some(("test.plain-tools", PLAIN_TOOLS))).await;
    let read = call("read-1", "read", json!({"path": "src/main.rs"}));
    let result = outcome("read-1", Status::Succeeded, "alpha\nbeta\n");
    let records = turn_records(&read, &result);
    let rows = full_rows(&loaded, &records, 80).await;

    let tool = ToolPresentation::from_recorded(&read, Some(&result));
    let mut expected = vec![StyledLine::new(vec![Span::new(
        "PLAIN",
        Token::new(tokens::TOOL_NAME),
    )])];
    expected.extend(presentation_detail_lines(
        &tool,
        ToolDetailLevel::Full,
        80,
        &PresentationLimits::default(),
    ));
    assert_eq!(rows, expected);
    assert!(rows.iter().all(|line| line.background.is_none()));
    assert!(rows.iter().all(|line| line.padding == Default::default()));
}

const DECORATED_SHORT_HEADER: &str = r##"return { setup = function()
    mote.ui.tools(function(_ctx)
        return {
            spans = { { text = "H", token = "tool.name" } },
            background = "tool.pendingBackground",
            padding = { left = 1, right = 1, top = 1, bottom = 1 },
        }
    end)
end }"##;

#[tokio::test]
async fn inset_reserves_width_and_stays_safe_when_narrow_or_colorless() {
    let loaded = load_ui(Some(("test.short-decorated", DECORATED_SHORT_HEADER))).await;
    let read = call("read-1", "read", json!({"path": "src/main.rs"}));
    let result = outcome("read-1", Status::Succeeded, "aaaa bbbb cccc dddd\n");
    let records = turn_records(&read, &result);

    let width = 12;
    let rows = full_rows(&loaded, &records, width).await;
    let body: Vec<String> = rows
        .iter()
        .filter(|line| !line.plain_text().is_empty() && line.plain_text() != "H")
        .map(|line| line.plain_text().trim_end().to_string())
        .collect();
    assert_eq!(body, vec!["aaaa bbbb", "cccc dddd"]);
    for row in rows.iter().filter(|line| !line.plain_text().is_empty()) {
        let laid = layout_styled_line(row, width, &DefaultPalette);
        assert_eq!(laid.cells.len(), width);
        assert_eq!(laid.cells[0].symbol, " ", "left inset reserves a cell");
        assert_eq!(
            laid.text().trim(),
            row.plain_text().trim(),
            "wrapped detail text is not clipped after adding the inset"
        );
    }

    for narrow in 1..=8 {
        let narrow_rows = full_rows(&loaded, &records, narrow).await;
        for row in &narrow_rows {
            let laid = layout_styled_line(row, narrow, &DefaultPalette);
            assert_eq!(laid.cells.len(), narrow);
        }
    }
}

const HIGH_PADDING_TOOLS: &str = r##"return { setup = function()
    mote.ui.tools(function(_ctx)
        return {
            spans = { { text = "HEAD", token = "tool.name" } },
            background = "tool.pendingBackground",
            padding = { left = 99, right = 99, top = 99, bottom = 99 },
        }
    end)
end }"##;

#[tokio::test]
async fn high_padding_is_clamped_and_collapsed_without_hiding_glyphs_when_narrow() {
    let loaded = load_ui(Some(("test.high-padding", HIGH_PADDING_TOOLS))).await;
    let read = call("read-1", "read", json!({"path": "src/main.rs"}));
    let result = outcome("read-1", Status::Succeeded, "BODY\n");
    let records = turn_records(&read, &result);

    for width in 1..=3 {
        let rows = full_rows(&loaded, &records, width).await;
        let blank_rows: Vec<&StyledLine> = rows
            .iter()
            .filter(|line| line.plain_text().is_empty())
            .collect();
        assert_eq!(
            blank_rows.len(),
            2,
            "top and bottom padding each clamp to one row at width {width}"
        );
        assert!(
            blank_rows
                .iter()
                .all(|line| { background(line) == Some(TOOL_PENDING_BACKGROUND) })
        );

        let visible_rows: Vec<&StyledLine> = rows
            .iter()
            .filter(|line| !line.plain_text().is_empty())
            .collect();
        assert!(!visible_rows.is_empty());
        let minimum_visible = width.min(2);
        let mut visible_text = String::new();
        for row in visible_rows {
            let laid = layout_styled_line(row, width, &DefaultPalette);
            let glyphs: Vec<&str> = laid
                .cells
                .iter()
                .map(|cell| cell.symbol.as_str())
                .filter(|symbol| !symbol.trim().is_empty())
                .collect();
            assert!(
                glyphs.len() >= minimum_visible,
                "expected at least {minimum_visible} visible columns at width {width}, got {glyphs:?} in {:?}",
                laid.text()
            );
            visible_text.extend(glyphs);
        }
        assert!(
            visible_text.contains("HEAD") && visible_text.contains("BODY"),
            "all gutter glyphs stay visible at width {width}: {visible_text:?}"
        );
    }
}

#[tokio::test]
async fn default_shell_header_uses_exit_only_and_output_appears_once_as_detail() {
    let loaded = load_ui(None).await;
    let shell = call("shell-1", "shell", json!({"command": "echo checked"}));
    let result = outcome(
        "shell-1",
        Status::Succeeded,
        "first line\nsecond line\n[stderr]\nwarn once\nexit status: 0",
    );
    let records = turn_records(&shell, &result);

    let tool = ToolPresentation::from_recorded(&shell, Some(&result));
    let context = tool.header_context();
    assert_eq!(context.exit.as_deref(), Some("exit 0"));
    assert_eq!(
        context.summary, "exit 0 · first line",
        "third-party callbacks keep the existing bounded summary"
    );

    for (label, rows) in [
        ("summary", summary_rows(&loaded, &records, 80).await),
        ("full", full_rows(&loaded, &records, 80).await),
    ] {
        let header = rows
            .iter()
            .find(|line| line.plain_text().starts_with('▸'))
            .expect("shell header");
        let header_text = header.plain_text();
        assert!(
            header_text.contains("shell echo checked · exit 0"),
            "{label} header shows exit without repeating output: {header_text:?}"
        );
        assert!(
            !header_text.contains("first line"),
            "{label} header must not repeat shell output: {header_text:?}"
        );
        for expected_once in ["first line", "second line", "warn once"] {
            let occurrences = rows
                .iter()
                .filter(|line| line.plain_text().contains(expected_once))
                .count();
            assert_eq!(
                occurrences, 1,
                "{label} output {expected_once:?} renders once as detail"
            );
        }
    }

    let signal = outcome(
        "shell-1",
        Status::Failed,
        "signal body\nexit status: signal 9",
    );
    let signal_tool = ToolPresentation::from_recorded(&shell, Some(&signal));
    assert_eq!(
        signal_tool.header_context().exit.as_deref(),
        Some("signal 9")
    );
    let unknown = outcome(
        "shell-1",
        Status::Failed,
        "unknown body\nexit status: unknown",
    );
    let unknown_tool = ToolPresentation::from_recorded(&shell, Some(&unknown));
    assert_eq!(
        unknown_tool.header_context().exit.as_deref(),
        Some("exit unknown")
    );
    let missing = outcome("shell-1", Status::Succeeded, "plain body");
    let missing_tool = ToolPresentation::from_recorded(&shell, Some(&missing));
    assert_eq!(missing_tool.header_context().exit, None);
}
