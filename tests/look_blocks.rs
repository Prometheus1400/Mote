//! Single tool calls and their details as `mote.tools` draws them in the quiet look.

use crate::presets;
use mote::contracts::{Call, Entry, Outcome, Pos, Record, Reply, Status};
use mote::extensions::assets::BundledSources;
use mote::extensions::host::Loaded;
use mote::terminal::frontend::render::MessagePrefixes;
use mote::terminal::frontend::render::markdown::MarkdownStyle;
use mote::terminal::frontend::styled::{Padding, StyledLine, Token, tokens};
use mote::terminal::frontend::tool_presentation::{
    ToolHistorySummaryState, ToolPresentation, render_tool_history_styled,
};
use mote::terminal::frontend::views::parse_ui_lines;
use serde_json::{Value, json};
use std::sync::Arc;

const TOOL_PENDING_BACKGROUND: &str = "tool.pendingBackground";

const TOOL_SUCCESS_BACKGROUND: &str = "tool.successBackground";

const TOOL_ERROR_BACKGROUND: &str = "tool.errorBackground";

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
        presets::load(specs, Some("quiet"))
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

    // The bundled quiet summary renders the file block: a compact edit header
    // followed by gutter rows, with no blank framing rows.
    assert_eq!(summary.len(), 3, "{summary:?}");
    assert!(
        summary.iter().all(|line| !line.plain_text().is_empty()),
        "summary has no blank framing rows: {summary:?}"
    );
    assert!(
        summary.iter().all(|line| {
            line.padding.top == 0
                && line.padding.right == 0
                && line.padding.bottom == 0
                && line.padding.left <= 1
        }),
        "default summary adds no vertical or right padding"
    );
    let header = &summary[0];
    assert!(
        header.plain_text().starts_with("󰏫 edit  src/lib.rs  +1 -1"),
        "compact edit header keeps path and counts: {:?}",
        header.plain_text()
    );
    assert_eq!(background(header), None, "header is unboxed");
    assert_eq!(header.padding, Padding::new(0, 0, 0, 1));
    assert!(
        header
            .spans
            .iter()
            .any(|span| span.text == "edit" && span.token.as_str() == tokens::TOOL_EDIT),
        "edit title keeps its semantic token: {header:?}"
    );
    let removed = summary
        .iter()
        .find(|line| line.plain_text() == "│ 1 - old")
        .expect("removed diff row with gutter");
    assert_eq!(background(removed), None, "summary keeps line unboxed");
    assert_eq!(removed.spans[0].token.as_str(), tokens::TEXT_MUTED);
    assert_eq!(removed.spans[1].token.as_str(), tokens::DIFF_REMOVED);
    assert_eq!(
        removed.spans[1].background.as_ref().unwrap().as_str(),
        tokens::DIFF_REMOVED_BACKGROUND
    );
    assert!(
        removed.spans[1..]
            .iter()
            .all(|span| span.background.as_ref().is_some_and(|background| {
                matches!(
                    background.as_str(),
                    tokens::DIFF_REMOVED_BACKGROUND | tokens::DIFF_REMOVED_EMPHASIS
                )
            })),
        "removed row keeps diff backgrounds on spans: {removed:?}"
    );
    let added = summary
        .iter()
        .find(|line| line.plain_text() == "╰ 1 + new")
        .expect("added diff row with closing gutter");
    assert_eq!(background(added), None, "summary keeps line unboxed");
    assert_eq!(added.spans[0].token.as_str(), tokens::TEXT_MUTED);
    assert_eq!(added.spans[1].token.as_str(), tokens::DIFF_ADDED);
    assert_eq!(
        added.spans[1].background.as_ref().unwrap().as_str(),
        tokens::DIFF_ADDED_BACKGROUND
    );
    assert!(
        added.spans[1..]
            .iter()
            .all(|span| span.background.as_ref().is_some_and(|background| {
                matches!(
                    background.as_str(),
                    tokens::DIFF_ADDED_BACKGROUND | tokens::DIFF_ADDED_EMPHASIS
                )
            })),
        "added row keeps diff backgrounds on spans: {added:?}"
    );
    assert!(
        summary
            .iter()
            .all(|line| !line.plain_text().contains("Replaced 1 occurrence")),
        "compact summary leaves the full result detail to the expanded transcript"
    );
    assert!(
        summary.iter().all(|line| !matches!(
            background(line),
            Some(TOOL_PENDING_BACKGROUND | TOOL_SUCCESS_BACKGROUND | TOOL_ERROR_BACKGROUND)
        )),
        "default summary never applies tool row background tokens"
    );

    // The expanded transcript keeps the recorded diff and result detail.
    // The expanded group renders alone: blank rows between blocks come from
    // the transcript spacing rule, and none belong at the start.
    assert_eq!(full.len(), 4, "{full:?}");
    assert!(
        full.first()
            .is_some_and(|line| !line.plain_text().is_empty()),
        "expanded group has no leading separator: {full:?}"
    );
    assert!(
        full.last()
            .is_some_and(|line| !line.plain_text().is_empty()),
        "expanded group has no bottom padding row"
    );
    assert!(
        full.iter().all(|line| {
            line.padding.top == 0
                && line.padding.right == 0
                && line.padding.bottom == 0
                && line.padding.left <= 1
        }),
        "default full details add no vertical or right padding"
    );
    let full_header = full
        .iter()
        .find(|line| line.plain_text().starts_with("▸ edit src/lib.rs"))
        .expect("expanded group header");
    assert!(
        full_header.plain_text().contains("+1 -1"),
        "full header keeps compact counts: {:?}",
        full_header.plain_text()
    );
    assert_eq!(background(full_header), None, "full header is unboxed");
    let full_removed = full
        .iter()
        .find(|line| line.plain_text() == "1 - old")
        .expect("full removed diff row");
    assert_eq!(
        background(full_removed),
        Some(tokens::DIFF_REMOVED_BACKGROUND),
        "expanded group keeps recorded diff backgrounds"
    );
    let full_added = full
        .iter()
        .find(|line| line.plain_text() == "1 + new")
        .expect("full added diff row");
    assert_eq!(background(full_added), Some(tokens::DIFF_ADDED_BACKGROUND));
    let detail = full
        .iter()
        .find(|line| line.plain_text().contains("Replaced 1 occurrence"))
        .expect("full result detail row");
    assert_eq!(background(detail), None, "plain detail rows are unboxed");
    assert!(
        full.iter().all(|line| !matches!(
            background(line),
            Some(TOOL_PENDING_BACKGROUND | TOOL_SUCCESS_BACKGROUND | TOOL_ERROR_BACKGROUND)
        )),
        "default full details never apply tool row background tokens"
    );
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
                sources: Vec::new(),
                effort: None,
                replay: None,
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
        rows.len(),
        2,
        "two compact calls share one grouped row: {texts:?}"
    );
    assert!(
        texts[0].starts_with("▸ ")
            && texts[0].contains("read 2")
            && texts[0].contains("a.rs")
            && texts[0].contains("b.rs")
            && texts[0].contains("1 failed"),
        "grouped summary keeps count, basename and failure: {texts:?}"
    );
    assert_eq!(texts[1], "╰ two");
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
    assert_eq!(rows[0].spans[0].token.as_str(), tokens::ACCENT);
    assert!(
        rows[0].spans.iter().any(|span| {
            (span.text.contains("a.rs") || span.text.contains("b.rs"))
                && span.token.as_str() == tokens::TEXT_SECONDARY
        }),
        "read basename keeps secondary text styling: {:?}",
        rows[0]
    );
    assert!(
        rows[0]
            .spans
            .iter()
            .any(|span| span.text.contains("1 failed") && span.token.as_str() == "error"),
        "failure count keeps error styling: {:?}",
        rows[0]
    );
    assert_eq!(rows[1].spans[0].token.as_str(), tokens::TEXT_MUTED);
    assert_eq!(rows[1].spans[1].token.as_str(), "error");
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

    let summary = summary_rows(&loaded, &records, 80).await;
    assert_eq!(summary.len(), 5, "{summary:?}");
    let summary_header = &summary[0];
    let header_text = summary_header.plain_text();
    assert!(
        header_text.contains("shell")
            && header_text.contains("echo checked")
            && header_text.contains("4 lines"),
        "summary shell header keeps command and output count: {header_text:?}"
    );
    assert!(
        !header_text.contains("first line"),
        "summary header must not repeat shell output: {header_text:?}"
    );
    assert_eq!(summary[1].plain_text(), "│ first line");
    assert_eq!(summary[2].plain_text(), "│ second line");
    assert_eq!(summary[3].plain_text(), "│ [stderr]");
    assert_eq!(summary[4].plain_text(), "╰ warn once");
    for rows in [&summary] {
        for expected_once in ["first line", "second line", "[stderr]", "warn once"] {
            let occurrences = rows
                .iter()
                .filter(|line| line.plain_text().contains(expected_once))
                .count();
            assert_eq!(
                occurrences, 1,
                "summary output {expected_once:?} renders once as detail"
            );
        }
    }
    assert!(
        summary.iter().all(|line| background(line).is_none()),
        "shell block rows stay unboxed"
    );

    let full = full_rows(&loaded, &records, 80).await;
    let full_header = full
        .iter()
        .find(|line| line.plain_text().starts_with('▸'))
        .expect("full shell header");
    let full_header_text = full_header.plain_text();
    assert!(
        full_header_text.contains("shell echo checked · exit 0"),
        "full header shows exit without repeating output: {full_header_text:?}"
    );
    assert!(
        !full_header_text.contains("first line"),
        "full header must not repeat shell output: {full_header_text:?}"
    );
    for expected_once in ["first line", "second line", "warn once"] {
        let occurrences = full
            .iter()
            .filter(|line| line.plain_text().contains(expected_once))
            .count();
        assert_eq!(
            occurrences, 1,
            "full output {expected_once:?} renders once as detail"
        );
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

#[tokio::test]
async fn default_tool_rows_keep_one_glyph_and_token_per_status() {
    let loaded = load_ui(None).await;
    let tools = loaded.ui_component("tools").expect("bundled tools");
    for (status, glyph, glyph_token, exit) in [
        ("running", "▸", "text.muted", None),
        ("unknown", "▸", "text.muted", None),
        ("unresolved", "?", "text.muted", None),
        ("success", "▸", "text.muted", Some("exit 0")),
        ("error", "✗", "tool.error", Some("exit 1")),
        ("interrupted", "⊘", "text.muted", Some("signal 9")),
    ] {
        let mut context = json!({
            "name": "shell",
            "label": "shell",
            "kind": "shell",
            "server": "",
            "status": status,
            "argument": "cargo test",
            "summary": "distinct summary",
            "nested": true,
        });
        if let Some(exit) = exit {
            context["exit"] = json!(exit);
        }
        let value = loaded
            .invoke_ui_component(&tools, vec![context], None)
            .await
            .unwrap();
        let mut lines = parse_ui_lines(&value).unwrap();
        // The separator before the call is Rust's; the hook returns one row.
        assert_eq!(lines.len(), 1, "{status}");
        let line = lines.remove(0);
        let expected = match exit {
            Some(exit) => format!("{glyph} shell cargo test · {exit} ⋯"),
            None => format!("{glyph} shell cargo test ⋯"),
        };
        assert_eq!(line.plain_text(), expected, "{status}");
        assert_eq!(line.background, None, "{status}");
        assert_eq!(line.padding, Padding::new(0, 0, 0, 1), "{status}");
        assert_eq!(line.spans[0].token, Token::new(glyph_token), "{status}");
        assert_eq!(line.spans[1].token, Token::new("tool.name"), "{status}");
        assert_eq!(line.spans[3].token, Token::new("tool.argument"), "{status}");
        if exit.is_some() {
            assert_eq!(line.spans[4].token, Token::new("text.muted"), "{status}");
            assert_eq!(line.spans[5].token, Token::new("text.muted"), "{status}");
            assert_eq!(line.spans[6].token, Token::new("text.muted"), "{status}");
        } else {
            assert_eq!(line.spans[4].token, Token::new("text.muted"), "{status}");
        }
    }
}
