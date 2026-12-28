use std::sync::Arc;

use mote::contracts::{Call, ChildCallRecord, Entry, Outcome, Record, Reply, Status};
use mote::extensions::assets::BundledSources;
use mote::extensions::host::Loaded;
use mote::terminal::frontend::render::MessagePrefixes;
use mote::terminal::frontend::render::markdown::MarkdownStyle;
use mote::terminal::frontend::styled::StyledLine;
use mote::terminal::frontend::tool_presentation::{
    ToolHistoryRecordRows, render_tool_history_styled,
};

const UI_OWNERS: [&str; 3] = [
    "bundled.theme.default-dark",
    "bundled.theme.default-light",
    "bundled.theme.terminal",
];

async fn load(extras: &[(&str, &str)]) -> Arc<Loaded> {
    let mut specs = BundledSources::embedded_only().specs_for(&UI_OWNERS);
    for (owner, source) in extras {
        specs.push((owner.to_string(), source.to_string()));
    }
    Arc::new(
        mote::extensions::host::load_with_home(None, specs, None)
            .await
            .unwrap(),
    )
}

fn records(name: &str) -> Vec<Record> {
    records_with(name, "recorded result")
}

fn records_with(name: &str, content: &str) -> Vec<Record> {
    let args = if name == "edit" {
        r#"{"path":"x.txt","old":"old","new":"new"}"#
    } else {
        r#"{"path":"x.txt","content":"written body"}"#
    };
    let call = Call {
        id: "call-1".into(),
        name: name.into(),
        args: args.into(),
    };
    let mut outcome = Outcome::new("call-1", Status::Succeeded, content);
    outcome.children.push(ChildCallRecord::new(
        "k1",
        "read",
        "call-1",
        Status::Succeeded,
    ));
    vec![
        Record {
            pos: 1,
            entry: Entry::Assistant(Reply {
                thinking: String::new(),
                sources: Vec::new(),
                effort: None,
                replay: None,
                text: String::new(),
                calls: vec![call],
                usage: None,
                metadata: None,
            }),
        },
        Record {
            pos: 2,
            entry: Entry::Tool(outcome),
        },
    ]
}

fn text(rows: &[ToolHistoryRecordRows]) -> String {
    rows.iter()
        .flat_map(|block| block.rows.iter())
        .map(StyledLine::plain_text)
        .collect::<Vec<_>>()
        .join("\n")
}

async fn render(loaded: &Loaded, records: &[Record]) -> String {
    render_width(loaded, records, 80).await
}

async fn render_width(loaded: &Loaded, records: &[Record], width: usize) -> String {
    text(
        &render_tool_history_styled(
            loaded,
            records,
            width,
            &MarkdownStyle::default(),
            &MessagePrefixes::default(),
        )
        .await,
    )
}

#[tokio::test]
async fn detail_dispatch_prefers_ui_override_then_owner_default() {
    let owner = r#"return { setup = function() mote.tools.register("write", function() return "ok" end); mote.tools.register_detail("write", function(ctx) return { "OWNER:" .. ctx.result.content } end) end }"#;
    let other_owner = r#"return { setup = function() mote.tools.register_detail("write", function(ctx) return { "UNSELECTED:" .. ctx.result.content } end) end }"#;
    let ui = r#"return { setup = function() mote.ui.register_tools(function() return "CUSTOM-HEADER" end); mote.ui.register_tool_detail("write", function(ctx) return { "UI:" .. ctx.result.content } end) end }"#;
    let owner_loaded = load(&[("tool.write", owner), ("tool.other", other_owner)]).await;
    let ui_loaded = load(&[
        ("tool.write", owner),
        ("tool.other", other_owner),
        ("detail.ui", ui),
    ])
    .await;
    let rows = records("write");
    let owner_output = render(&owner_loaded, &rows).await;
    assert!(
        owner_output.contains("OWNER:recorded result"),
        "{owner_output}"
    );
    assert!(!owner_output.contains("UNSELECTED:"), "{owner_output}");
    let output = render(&ui_loaded, &rows).await;
    assert!(output.contains("UI:recorded result"), "{output}");
    assert_eq!(output.matches("• read k1").count(), 1, "{output}");
    assert!(!output.contains("OWNER:"), "{output}");
    assert!(output.contains("CUSTOM-HEADER"), "{output}");
}

#[tokio::test]
async fn invalid_detail_callback_falls_back_to_retained_rust_detail() {
    let plugin = r#"return { setup = function() mote.ui.register_tool_detail("read", function() return true end) end }"#;
    let loaded = load(&[("detail.invalid", plugin)]).await;
    let output = render(&loaded, &records("read")).await;
    assert!(output.contains("recorded result"), "{output}");
    assert!(
        loaded
            .live_diagnostics()
            .iter()
            .any(|item| item.message.contains("invalid data"))
    );
}

#[tokio::test]
async fn callback_errors_and_oversized_output_fall_through_to_generic_detail() {
    for (owner, callback, expected) in [
        (
            "detail.error",
            r#"function() error("fixture failure") end"#,
            "failed",
        ),
        (
            "detail.large",
            r#"function() return string.rep("x", 2097153) end"#,
            "oversized",
        ),
    ] {
        let source = format!(
            "return {{ setup = function() mote.ui.register_tool_detail(\"custom\", {callback}) end }}"
        );
        let loaded = load(&[(owner, &source)]).await;
        let output = render(&loaded, &records("custom")).await;
        assert!(
            output.contains("written body") && output.contains("recorded result"),
            "{output}"
        );
        assert!(
            loaded
                .live_diagnostics()
                .iter()
                .any(|item| item.message.contains(expected))
        );
    }
}

#[tokio::test]
async fn bundled_edit_detail_uses_rust_diff_formatter() {
    let loaded = load(&[]).await;
    let output = render(&loaded, &records("edit")).await;
    assert!(
        output.contains("1 - old") && output.contains("1 + new"),
        "{output}"
    );
    assert_eq!(output.matches("• read k1").count(), 1, "{output}");
}

#[tokio::test]
async fn detailed_edit_keeps_long_diff_rows_at_narrow_width() {
    let old = (0..24)
        .map(|i| format!("old-line-{i:02}-abcdefgh"))
        .collect::<Vec<_>>()
        .join("\n");
    let new = (0..24)
        .map(|i| format!("new-line-{i:02}-ijklmnop"))
        .collect::<Vec<_>>()
        .join("\n");
    let args = serde_json::json!({"path":"long.txt", "old": old, "new": new});
    let mut recs = records("edit");
    if let Entry::Assistant(reply) = &mut recs[0].entry {
        reply.calls[0].args = args.to_string();
    }
    let loaded = load(&[]).await;
    let output = render_width(&loaded, &recs, 18).await;
    let compact: String = output.chars().filter(|ch| !ch.is_whitespace()).collect();
    for i in 0..24 {
        assert!(
            compact.contains(&format!("old-line-{i:02}-abcdefgh")),
            "missing removed line {i}: {output}"
        );
        assert!(
            compact.contains(&format!("new-line-{i:02}-ijklmnop")),
            "missing added line {i}: {output}"
        );
    }
}

#[tokio::test]
async fn trailing_newlines_in_native_results_do_not_add_extra_rows() {
    let loaded = load(&[]).await;
    for name in ["read", "shell"] {
        let output = render(&loaded, &records_with(name, "alpha\nbeta\n")).await;
        assert!(
            output.contains("alpha") && output.contains("beta"),
            "{output}"
        );
        assert!(!output.contains("beta\n\n  ↳"), "{output}");
    }
}

#[tokio::test]
async fn write_detail_preserves_whitespace_only_lines() {
    let mut recs = records("write");
    if let Entry::Assistant(reply) = &mut recs[0].entry {
        reply.calls[0].args =
            serde_json::json!({"path":"x", "content":"first\n   \nlast"}).to_string();
    }
    let loaded = load(&[]).await;
    let output = render(&loaded, &recs).await;
    assert!(output.contains("+first"), "{output}");
    assert!(output.contains("+   "), "{output}");
    assert!(output.contains("+last"), "{output}");

    if let Entry::Assistant(reply) = &mut recs[0].entry {
        reply.calls[0].args = serde_json::json!({"path":"x", "content":""}).to_string();
    }
    let empty = render(&loaded, &recs).await;
    assert!(!empty.contains("+"), "{empty}");
}

#[tokio::test]
async fn full_multiline_result_and_generic_fallback_are_retained() {
    let content = format!("{}\n{}", "line one", "x".repeat(600));
    let loaded = load(&[]).await;
    let output = render(&loaded, &records_with("custom", &content)).await;
    assert!(
        output.contains("line one") && output.replace('\n', "").contains(&"x".repeat(600)),
        "{output}"
    );
    assert!(output.contains("written body"), "{output}");
}

#[tokio::test]
async fn nil_detail_callback_defers_to_the_recorded_detail() {
    let plugin = r#"return { setup = function() mote.ui.register_tool_detail("read", function() return nil end) end }"#;
    let loaded = load(&[("detail.nil", plugin)]).await;
    let records = records("read");
    assert!(render(&loaded, &records).await.contains("recorded result"));
}
