//! Tool header decoration coverage for Phase 8F. UI tool hooks provide
//! semantic backgrounds and padding on their header line; Rust propagates
//! that presentation over the Rust-owned detail rows without another callback.

use std::sync::Arc;

use serde_json::{Value, json};

use mote::contracts::{Call, Entry, Outcome, Pos, Record, Reply, Status};
use mote::extensions::assets::BundledSources;
use mote::extensions::host::Loaded;
use mote::terminal::frontend::render::MessagePrefixes;
use mote::terminal::frontend::render::markdown::MarkdownStyle;
use mote::terminal::frontend::styled::{
    DefaultPalette, Span, StyledLine, Token, layout_styled_line, tokens,
};
use mote::terminal::frontend::tool_presentation::{
    PresentationLimits, ToolDetailLevel, ToolPresentation, presentation_detail_lines,
    render_tool_history_styled,
};

const TOOL_PENDING_BACKGROUND: &str = "tool.pendingBackground";

const UI_OWNERS: [&str; 3] = [
    "bundled.theme.default-dark",
    "bundled.theme.default-light",
    "bundled.theme.terminal",
];

async fn load_ui(plugin: Option<(&str, &str)>) -> Arc<Loaded> {
    let mut specs = BundledSources::embedded_only().specs_for(&UI_OWNERS);
    if let Some((owner, source)) = plugin {
        specs.push((owner.to_string(), source.to_string()));
    }
    Arc::new(
        mote::extensions::host::load_with_home(None, specs, None)
            .await
            .expect("tool background UI fixture load"),
    )
}

fn call(id: &str, name: &str, args: &Value) -> Call {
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
                thinking: String::new(),
                sources: Vec::new(),
                effort: None,
                replay: None,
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

fn background(line: &StyledLine) -> Option<&str> {
    line.background.as_ref().map(|token| token.as_str())
}

const COUNTING_DECORATED_TOOLS: &str = r##"return { setup = function()
    local calls = 0
    mote.ui.register_tools(function(ctx)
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
    let read = call("read-1", "read", &json!({"path": "src/main.rs"}));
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
    mote.ui.register_tools(function(_ctx)
        return { spans = { { text = "PLAIN", token = "tool.name" } } }
    end)
end }"#;

#[tokio::test]
async fn undecorated_header_leaves_full_detail_rows_unchanged() {
    let loaded = load_ui(Some(("test.plain-tools", PLAIN_TOOLS))).await;
    let read = call("read-1", "read", &json!({"path": "src/main.rs"}));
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
    mote.ui.register_tools(function(_ctx)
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
    let read = call("read-1", "read", &json!({"path": "src/main.rs"}));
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
    mote.ui.register_tools(function(_ctx)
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
    let read = call("read-1", "read", &json!({"path": "src/main.rs"}));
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
