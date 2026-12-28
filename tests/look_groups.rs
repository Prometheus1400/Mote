//! Tool groups as `mote.tools` draws them in the quiet look.

#[path = "support/presets.rs"]
mod presets;
use mote::contracts::{
    Call, CallActivity, CallState, ChildCallRecord, Entry, Outcome, Pos, Record, Reply, Status,
};
use mote::extensions::assets::BundledSources;
use mote::extensions::host::Loaded;
use mote::terminal::frontend::styled::tokens;
use mote::terminal::frontend::views::ToolGroupTracker;
use serde_json::{Value, json};
use std::sync::Arc;

const UI_OWNERS: [&str; 3] = [
    "bundled.theme.default-dark",
    "bundled.theme.default-light",
    "bundled.theme.terminal",
];

async fn load_tools_ui(plugin: Option<(&str, &str)>) -> Arc<Loaded> {
    let mut specs = BundledSources::embedded_only().specs_for(&UI_OWNERS);
    if let Some((owner, source)) = plugin {
        specs.push((owner.to_string(), source.to_string()));
    }
    Arc::new(
        presets::load(specs, Some("quiet"))
            .await
            .expect("tool presentation UI fixture load"),
    )
}

fn activity(id: &str, name: &str, parent: Option<&str>, state: CallState) -> CallActivity {
    CallActivity {
        id: id.to_string(),
        name: name.to_string(),
        parent: parent.map(str::to_string),
        state,
        preview: None,
        outcome: None,
    }
}

fn assistant_record(pos: Pos, calls: Vec<Call>) -> Record {
    record(
        pos,
        Entry::Assistant(Reply {
            sources: Vec::new(),
            effort: None,
            replay: None,
            text: String::new(),
            calls,
            usage: None,
            metadata: None,
        }),
    )
}

fn feed_tracked_call(
    tracker: &mut ToolGroupTracker,
    pos: Pos,
    call: &Call,
    outcome: Option<&Outcome>,
) {
    let mut active = activity(&call.id, &call.name, None, CallState::Accepted);
    active.outcome = outcome.cloned();
    tracker.on_call(active);
    assert!(tracker.feed_record(&assistant_record(pos, vec![call.clone()])));
    if let Some(outcome) = outcome {
        assert!(tracker.feed_record(&record(pos + 1, Entry::Tool(outcome.clone()))));
    }
}

fn call(id: &str, name: &str, args: Value) -> Call {
    Call {
        id: id.to_string(),
        name: name.to_string(),
        args: args.to_string(),
    }
}

fn outcome(id: &str, status: Status, content: &str) -> Outcome {
    Outcome::new(id, status, content)
}

fn record(pos: Pos, entry: Entry) -> Record {
    Record { pos, entry }
}

#[tokio::test]
async fn bundled_group_renders_running_success_interrupted_and_child() {
    let loaded = load_tools_ui(None).await;
    let mut tracker = ToolGroupTracker::new(80);

    let read = call("read-1", "read", json!({"path": "src/agent_loop.rs"}));
    let read_outcome = outcome("read-1", Status::Succeeded, "one\ntwo\nthree\n");
    feed_tracked_call(&mut tracker, 1, &read, Some(&read_outcome));

    let rows = tracker.drain_live_rows_styled(&loaded).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    let header = &rows[0];
    assert!(
        header.plain_text().starts_with("▸ ") && header.plain_text().contains("read"),
        "bundled group renders the compact read header: {header:?}"
    );
    assert!(header.plain_text().contains("agent_loop.rs"), "{header:?}");
    let span_with = |text: &str| {
        header
            .spans
            .iter()
            .find(|span| span.text.contains(text))
            .unwrap_or_else(|| panic!("missing styled text {text:?}: {header:?}"))
    };
    assert_eq!(span_with("▸").token.as_str(), tokens::ACCENT);
    assert_eq!(span_with("read").token.as_str(), tokens::TEXT_MUTED);
    assert_eq!(
        span_with("agent_loop.rs").token.as_str(),
        tokens::TEXT_SECONDARY
    );

    let shell = call("shell-1", "shell", json!({"command": "cargo test"}));
    tracker.on_call(activity("shell-1", "shell", None, CallState::Accepted));
    assert!(tracker.feed_record(&assistant_record(3, vec![shell])));
    let rows = tracker.drain_live_rows_styled(&loaded).await;
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[0].plain_text(), "▸ \u{f0219} read · agent_loop.rs");
    assert!(
        rows[1].plain_text().contains("shell")
            && rows[1].plain_text().contains("cargo test")
            && rows[1].plain_text().contains("running"),
        "running shell unit keeps command and state: {rows:?}"
    );
    assert!(
        rows[1]
            .spans
            .iter()
            .any(|span| span.text.contains("running") && span.token.as_str() == tokens::WARNING),
        "running state uses the warning token: {rows:?}"
    );

    let mut interrupted = outcome("shell-1", Status::Cancelled, "cancelled");
    interrupted.children.push(ChildCallRecord::new(
        "child-1",
        "grep",
        "shell-1",
        Status::Failed,
    ));
    assert!(tracker.feed_record(&record(5, Entry::Tool(interrupted))));
    let rows = tracker.drain_live_rows_styled(&loaded).await;
    assert_eq!(rows.len(), 3, "{rows:?}");
    let interrupted_header = &rows[1];
    let header_text = interrupted_header.plain_text();
    assert!(
        header_text.contains("shell")
            && header_text.contains("cargo test")
            && header_text.contains("interrupted")
            && header_text.contains("1 child")
            && header_text.contains("1 failed"),
        "interrupted shell unit reports state, child count and failure: {header_text:?}"
    );
    assert!(
        interrupted_header
            .spans
            .iter()
            .any(|span| span.text.contains("interrupted") && span.token.as_str() == tokens::WARNING),
        "interrupted state uses the warning token: {interrupted_header:?}"
    );
    assert!(
        interrupted_header
            .spans
            .iter()
            .any(|span| span.text.contains("1 failed") && span.token.as_str() == "error"),
        "nested failure count uses the error token: {interrupted_header:?}"
    );
    assert_eq!(rows[2].plain_text(), "╰ cancelled");
    assert_eq!(rows[2].spans[0].token.as_str(), tokens::TEXT_MUTED);

    let committed = tracker
        .on_assistant_text_styled_loaded(&loaded, "done")
        .await;
    assert_eq!(committed, rows);
    assert_eq!(tracker.groups().len(), 1);
    assert!(tracker.live_rows_styled().is_empty());
    assert!(
        tracker.on_turn_end_styled_loaded(&loaded).await.is_empty(),
        "closing an already committed group must not duplicate it"
    );
}

#[tokio::test]
async fn tracker_summary_renders_diff_gutters_backgrounds_and_explicit_truncation() {
    let loaded = load_tools_ui(None).await;
    let mut tracker = ToolGroupTracker::new(120);

    let mut old = String::from("old first\n");
    let mut new = String::from("new first\n");
    for number in 2..=21 {
        old.push_str(&format!("line {number}\n"));
        new.push_str(&format!("line {number}\n"));
    }
    let edit = call(
        "edit-1",
        "edit",
        json!({"path": "src/lib.rs", "old": old, "new": new}),
    );
    let edit_outcome = outcome(
        "edit-1",
        Status::Succeeded,
        "Replaced 1 occurrence in src/lib.rs.",
    );
    feed_tracked_call(&mut tracker, 1, &edit, Some(&edit_outcome));

    let body = "x".repeat(600);
    let shell = call("shell-1", "shell", json!({"command": "print big"}));
    let shell_content = format!("{body}\nexit status: 0");
    let shell_outcome = outcome("shell-1", Status::Succeeded, &shell_content);
    feed_tracked_call(&mut tracker, 3, &shell, Some(&shell_outcome));

    let rows = tracker.drain_live_rows_styled(&loaded).await;
    assert_eq!(rows.len(), 13, "{rows:?}");
    let edit_header = &rows[0];
    assert!(
        edit_header
            .plain_text()
            .starts_with("󰏫 edit  src/lib.rs  +1 -1"),
        "grouped edit header keeps path and counts: {:?}",
        edit_header.plain_text()
    );
    assert!(
        edit_header.plain_text().contains("+1") && edit_header.plain_text().contains("-1"),
        "edit counts are shown without a duration: {:?}",
        edit_header.plain_text()
    );
    assert!(edit_header.background.is_none());

    let removed = rows
        .iter()
        .find(|line| line.plain_text() == "│ 1 - old first")
        .expect("removed diff row with gutter and relative line number");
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
        "whole removed-hunk portion keeps diff background spans: {removed:?}"
    );
    assert!(
        removed.background.is_none(),
        "diff background stays on spans"
    );

    let added = rows
        .iter()
        .find(|line| line.plain_text() == "│ 1 + new first")
        .expect("added diff row with gutter and relative line number");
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
        "whole added-hunk portion keeps diff background spans: {added:?}"
    );
    assert!(added.background.is_none(), "diff background stays on spans");

    let copied = rows
        .iter()
        .find(|line| line.plain_text() == "│ 2   line 2")
        .expect("unchanged context row is kept");
    assert!(
        copied.spans.iter().all(|span| span.background.is_none()),
        "unchanged context has no diff background: {copied:?}"
    );
    let diff_marker = rows
        .iter()
        .find(|line| line.plain_text() == "╰ … +14 more lines")
        .expect("omitted diff rows are marked explicitly");
    assert_eq!(diff_marker.spans[0].token.as_str(), tokens::TEXT_MUTED);
    assert_eq!(diff_marker.spans[1].token.as_str(), tokens::TEXT_MUTED);

    let shell_header = rows
        .iter()
        .find(|line| line.plain_text().contains("shell") && line.plain_text().contains("print big"))
        .expect("single shell call renders as a shell block");
    assert!(
        !shell_header.plain_text().contains(&body),
        "shell header keeps output counts instead of body"
    );
    assert!(
        !shell_header.plain_text().contains("0ms"),
        "no unrecorded duration is invented"
    );
    assert!(
        rows.iter().all(|line| !line.plain_text().contains(&body)),
        "summary keeps bounded output only"
    );
    let output = rows
        .iter()
        .find(|line| line.plain_text().contains("xxxx"))
        .expect("bounded shell output row");
    assert!(
        output.plain_text().starts_with("│ "),
        "{:?}",
        output.plain_text()
    );
    assert!(
        output.plain_text().contains('…'),
        "clipped output has ellipsis: {:?}",
        output.plain_text()
    );
    assert_eq!(
        rows.iter()
            .filter(|line| line.plain_text().contains("xxxx"))
            .count(),
        1,
        "bounded shell output appears once"
    );
    let output_marker = rows
        .iter()
        .find(|line| line.plain_text() == "╰ … +88 more bytes")
        .expect("final shell output row reports exact omitted byte count");
    assert_eq!(output_marker.spans[0].token.as_str(), tokens::TEXT_MUTED);
    assert!(shell_header.background.is_none());
    assert!(output.background.is_none());
}
