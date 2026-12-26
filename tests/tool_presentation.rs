//! Phase 8F presentation fixtures and adapted Codex diff-render tests.
//! Diff count, line-number-width, and tab-presentation tests are adapted
//! from OpenAI Codex `codex-rs/tui/src/diff_render.rs` at commit
//! `16dc7ef1e1e334790a685683969d64c4190d66e7` (Apache-2.0; see
//! `third_party/codex/LICENSE` and `third_party/codex/NOTICE`). Local
//! changes use Mote structured rows and semantic tokens, native recorded
//! edit arguments, and no Ratatui or diffy integration. Every test is
//! offline and operates only on recorded call/outcome data.

use std::sync::Arc;

use serde_json::{Value, json};

use mote::contracts::{
    Call, CallActivity, CallState, ChildCallRecord, Entry, Outcome, Pos, Record, Reply, Status,
};
use mote::extensions::assets::BundledSources;
use mote::extensions::host::{self, Loaded};
use mote::terminal::frontend::core::TerminalCore;
use mote::terminal::frontend::render::MessagePrefixes;
use mote::terminal::frontend::render::markdown::MarkdownStyle;
use mote::terminal::frontend::styled::tokens;
use mote::terminal::frontend::tool_presentation::{
    BoundedText, DiffLineKind, PresentationLimits, ReadRange, ShellExit, TAB_REPLACEMENT,
    TAB_WIDTH, ToolHeaderContext, ToolHistorySummaryState, ToolInput, ToolKind, ToolPresentation,
    ToolResultDetail, ToolState, ToolSummaryDetail, line_diff, line_number_width,
    pair_recorded_tools, render_tool_history_styled, split_mcp_name,
};
use mote::terminal::frontend::ui::UiBridge;
use mote::terminal::frontend::views::ToolGroupTracker;

const UI_OWNERS: [&str; 5] = [
    "bundled.status",
    "bundled.theme.default-dark",
    "bundled.theme.default-light",
    "bundled.theme.terminal",
    "bundled.preset.default",
];

async fn load_tools_ui(plugin: Option<(&str, &str)>) -> Arc<Loaded> {
    let mut specs = BundledSources::embedded_only().specs_for(&UI_OWNERS);
    if let Some((owner, source)) = plugin {
        specs.push((owner.to_string(), source.to_string()));
    }
    Arc::new(
        host::load_with_home(None, specs, None)
            .await
            .expect("tool presentation UI fixture load"),
    )
}

const COUNTING_TOOLS_PRESET: &str = r#"return { setup = function()
    local calls = 0
    mote.register_ui_tools(function(ctx)
        calls = calls + 1
        return { spans = {
            { text = "MARKER:" .. tostring(calls), token = "text.muted" },
            { text = " " .. (ctx.name or ""), token = "tool.name" },
            { text = " " .. (ctx.status or ""), token = "text.muted" },
        } }
    end)
end }"#;

async fn load_counting_tools(marker: &str) -> Arc<Loaded> {
    let source = COUNTING_TOOLS_PRESET.replace("MARKER", marker);
    load_tools_ui(Some(("test.counting-tools", source.as_str()))).await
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

fn presentation(call: &Call, outcome: Option<&Outcome>) -> ToolPresentation {
    ToolPresentation::from_recorded(call, outcome)
}

fn record(pos: Pos, entry: Entry) -> Record {
    Record { pos, entry }
}

fn header_json(context: &ToolHeaderContext) -> Value {
    serde_json::to_value(context).expect("header context serializes")
}

#[test]
fn classifies_native_and_mcp_names_without_guessing_others() {
    assert_eq!(ToolKind::from_name("read"), ToolKind::Read);
    assert_eq!(ToolKind::from_name("edit"), ToolKind::Edit);
    assert_eq!(ToolKind::from_name("write"), ToolKind::Write);
    assert_eq!(ToolKind::from_name("shell"), ToolKind::Shell);
    assert_eq!(ToolKind::from_name("codemode"), ToolKind::CodeMode);
    assert_eq!(ToolKind::from_name("server__tool"), ToolKind::Mcp);
    assert_eq!(ToolKind::from_name("Read"), ToolKind::Generic);
    assert_eq!(ToolKind::from_name(""), ToolKind::Generic);
    assert_eq!(ToolKind::from_name("server__"), ToolKind::Generic);
    assert_eq!(ToolKind::from_name("__tool"), ToolKind::Generic);
    assert_eq!(ToolKind::from_name("server"), ToolKind::Generic);

    assert_eq!(split_mcp_name("server__tool"), Some(("server", "tool")));
    assert_eq!(
        split_mcp_name("server__nested__name"),
        Some(("server", "nested__name"))
    );
    assert_eq!(split_mcp_name("server_"), None);
    assert_eq!(split_mcp_name("__"), None);
}

#[test]
fn maps_recorded_outcome_statuses_and_leaves_unrecorded_calls_running() {
    let cases = [
        (None, ToolState::Running, "running"),
        (Some(Status::Succeeded), ToolState::Succeeded, "success"),
        (Some(Status::Failed), ToolState::Failed, "error"),
        (Some(Status::Rejected), ToolState::Rejected, "error"),
        (
            Some(Status::Cancelled),
            ToolState::Interrupted,
            "interrupted",
        ),
        (
            Some(Status::Unresolved),
            ToolState::Unresolved,
            "unresolved",
        ),
    ];
    for (status, expected, style_status) in cases {
        let call = Call {
            id: "call-1".to_string(),
            name: "read".to_string(),
            args: r#"{"path":"src/main.rs"}"#.to_string(),
        };
        let outcome = status
            .clone()
            .map(|status| Outcome::new("call-1", status, "one line\n"));
        let tool = presentation(&call, outcome.as_ref());
        assert_eq!(tool.state, expected);
        assert_eq!(tool.state.style_status(), style_status);
        assert_eq!(tool.state.is_terminal(), expected != ToolState::Running);
        assert_eq!(tool.header_context().status, style_status);
    }
}

#[test]
fn read_parses_recorded_path_and_range_without_inventing_defaults() {
    let call = Call {
        id: "read-1".into(),
        name: "read".into(),
        args: r#"{"path":"src/agent_loop.rs","offset":10,"limit":20,"ignored":true}"#.into(),
    };
    let running = presentation(&call, None);
    assert_eq!(running.kind, ToolKind::Read);
    assert_eq!(
        running.input,
        ToolInput::Read {
            path: Some("src/agent_loop.rs".into()),
            range: Some(ReadRange {
                offset: Some(10),
                limit: Some(20)
            })
        }
    );
    assert_eq!(running.state, ToolState::Running);
    assert_eq!(running.result, None);

    let success = presentation(
        &call,
        Some(&outcome("read-1", Status::Succeeded, "a\nb\nc\n")),
    );
    assert_eq!(
        success.result.as_ref().unwrap().detail,
        ToolResultDetail::Read {
            line_count: Some(3)
        }
    );
    let summary = success.summary();
    let ToolSummaryDetail::Read {
        line_count,
        range,
        result,
        ..
    } = &summary.detail
    else {
        panic!("expected read summary");
    };
    assert_eq!(*line_count, Some(3));
    assert_eq!(
        *range,
        Some(ReadRange {
            offset: Some(10),
            limit: Some(20)
        })
    );
    assert_eq!(result.as_ref().unwrap().text, "a\nb\nc\n");
    assert_eq!(
        success.header_context().summary,
        "offset 10 · limit 20 · 3 lines"
    );

    let offset_only = ToolPresentation::from_recorded(
        &Call {
            id: "read-2".into(),
            name: "read".into(),
            args: r#"{"path":"a","offset":5}"#.into(),
        },
        None,
    );
    assert_eq!(offset_only.header_context().summary, "offset 5");
    let limit_only = ToolPresentation::from_recorded(
        &Call {
            id: "read-3".into(),
            name: "read".into(),
            args: r#"{"path":"a","limit":7}"#.into(),
        },
        None,
    );
    assert_eq!(limit_only.header_context().summary, "limit 7");
}

#[test]
fn read_failure_keeps_line_count_absent_and_bounds_error_excerpt() {
    let call = Call {
        id: "read-fail".into(),
        name: "read".into(),
        args: r#"{"path":"missing.txt"}"#.into(),
    };
    let failure = presentation(
        &call,
        Some(&outcome(
            "read-fail",
            Status::Failed,
            "permission denied: this text is longer than the configured bound",
        )),
    );
    assert_eq!(
        failure.result.as_ref().unwrap().detail,
        ToolResultDetail::Read { line_count: None }
    );
    let limits = PresentationLimits {
        max_output_bytes: 16,
        ..PresentationLimits::default()
    };
    let summary = failure.summary_with(&limits);
    let ToolSummaryDetail::Read {
        line_count, result, ..
    } = &summary.detail
    else {
        panic!("expected read summary");
    };
    assert_eq!(*line_count, None);
    let excerpt = result.as_ref().unwrap();
    assert!(excerpt.truncated);
    assert_eq!(excerpt.text, "permission denie");
    assert_eq!(
        excerpt.omitted_bytes,
        excerpt.total_bytes - excerpt.text.len()
    );
    assert_eq!(failure.header_context_with(&limits).summary, "");
}

#[test]
fn write_derives_summary_only_from_recorded_content_and_path() {
    let call = Call {
        id: "write-1".into(),
        name: "write".into(),
        args: json!({"path":"notes.txt","content":"alpha\nbeta\n"}).to_string(),
    };
    let tool = presentation(
        &call,
        Some(&outcome("write-1", Status::Succeeded, "Wrote notes.txt.")),
    );
    assert_eq!(tool.kind, ToolKind::Write);
    let ToolSummaryDetail::Write {
        path,
        line_count,
        byte_len,
        result,
    } = &tool.summary().detail
    else {
        panic!("expected write summary");
    };
    assert_eq!(path.as_deref(), Some("notes.txt"));
    assert_eq!(*line_count, Some(2));
    assert_eq!(*byte_len, Some(11));
    assert_eq!(result.as_ref().unwrap().text, "Wrote notes.txt.");
    assert_eq!(
        tool.header_context_with(&PresentationLimits::default())
            .argument,
        "notes.txt"
    );
    assert_eq!(
        tool.header_context_with(&PresentationLimits {
            max_output_bytes: 16,
            ..PresentationLimits::default()
        })
        .summary,
        "2 lines · 11 bytes"
    );
}

#[test]
fn shell_parses_exit_status_and_output_without_inventing_duration() {
    let call = Call {
        id: "shell-1".into(),
        name: "shell".into(),
        args: json!({"command":"cargo test --lib"}).to_string(),
    };
    let tool = presentation(
        &call,
        Some(&outcome(
            "shell-1",
            Status::Succeeded,
            "running 4 tests\n[stderr]\nwarning: unused\nexit status: 0",
        )),
    );
    let ToolResultDetail::Shell {
        exit,
        duration_ms,
        recorded_omitted_bytes,
    } = &tool.result.as_ref().unwrap().detail
    else {
        panic!("expected shell detail");
    };
    assert_eq!(*exit, Some(ShellExit::Code(0)));
    assert_eq!(*duration_ms, None);
    assert_eq!(*recorded_omitted_bytes, None);
    let ToolSummaryDetail::Shell {
        exit,
        duration_ms,
        output,
        ..
    } = &tool.summary().detail
    else {
        panic!("expected shell summary");
    };
    assert_eq!(*exit, Some(ShellExit::Code(0)));
    assert_eq!(*duration_ms, None);
    assert_eq!(
        output.as_ref().unwrap().text,
        "running 4 tests\n[stderr]\nwarning: unused"
    );
    assert_eq!(tool.header_context().argument, "cargo test --lib");
    assert_eq!(tool.header_context().summary, "exit 0 · running 4 tests");
}

#[test]
fn shell_handles_signal_unknown_and_missing_exit_lines() {
    let call = Call {
        id: "shell-2".into(),
        name: "shell".into(),
        args: r#"{"command":"sleep 1"}"#.into(),
    };
    let signal = presentation(
        &call,
        Some(&outcome(
            "shell-2",
            Status::Failed,
            "body\n[stderr]\nbye\nexit status: signal 9",
        )),
    );
    let ToolResultDetail::Shell { exit, .. } = &signal.result.as_ref().unwrap().detail else {
        panic!("expected shell detail");
    };
    assert_eq!(*exit, Some(ShellExit::Signal(9)));
    assert_eq!(signal.header_context().summary, "signal 9 · body");

    let unknown = presentation(
        &call,
        Some(&outcome(
            "shell-2",
            Status::Failed,
            "oops\nexit status: unknown",
        )),
    );
    let ToolResultDetail::Shell { exit, .. } = &unknown.result.as_ref().unwrap().detail else {
        panic!("expected shell detail");
    };
    assert_eq!(*exit, Some(ShellExit::Unknown));

    let no_exit = presentation(
        &call,
        Some(&outcome(
            "shell-2",
            Status::Succeeded,
            "plain body\nsecond line",
        )),
    );
    let ToolResultDetail::Shell { exit, .. } = &no_exit.result.as_ref().unwrap().detail else {
        panic!("expected shell detail");
    };
    assert_eq!(*exit, None);
    assert_eq!(
        no_exit.result.as_ref().unwrap().content,
        "plain body\nsecond line"
    );
}

#[test]
fn shell_records_existing_truncation_bytes_and_bounds_output() {
    let call = Call {
        id: "shell-trunc".into(),
        name: "shell".into(),
        args: r#"{"command":"cat big"}"#.into(),
    };
    let content =
        "first line\nsecond line\n[truncated 100 bytes]\n[truncated 25 bytes]\nexit status: 0";
    let tool = presentation(
        &call,
        Some(&outcome("shell-trunc", Status::Succeeded, content)),
    );
    let ToolResultDetail::Shell {
        recorded_omitted_bytes,
        ..
    } = &tool.result.as_ref().unwrap().detail
    else {
        panic!("expected shell detail");
    };
    assert_eq!(*recorded_omitted_bytes, Some(125));
    let limits = PresentationLimits {
        max_output_bytes: 9,
        ..PresentationLimits::default()
    };
    let ToolSummaryDetail::Shell {
        output,
        recorded_omitted_bytes,
        ..
    } = &tool.summary_with(&limits).detail
    else {
        panic!("expected shell summary");
    };
    let output = output.as_ref().unwrap();
    assert!(matches!(output, BoundedText { text, truncated: true, .. } if text == "first lin"));
    assert_eq!(output.omitted_bytes, output.total_bytes - 9);
    assert_eq!(output.line_count, 4);
    assert_eq!(output.nonempty_line_count, 4);
    assert_eq!(*recorded_omitted_bytes, Some(125));
}

#[test]
fn cancelled_shell_is_interrupted_with_recorded_output() {
    let call = Call {
        id: "shell-stop".into(),
        name: "shell".into(),
        args: r#"{"command":"tail -f log"}"#.into(),
    };
    let tool = presentation(
        &call,
        Some(&outcome("shell-stop", Status::Cancelled, "cancelled")),
    );
    assert_eq!(tool.state, ToolState::Interrupted);
    let ToolResultDetail::Shell { exit, .. } = &tool.result.as_ref().unwrap().detail else {
        panic!("expected shell detail");
    };
    assert_eq!(*exit, None);
    assert_eq!(tool.result.as_ref().unwrap().content, "cancelled");
    let context = tool.header_context();
    assert_eq!(context.status, "interrupted");
    assert_eq!(context.summary, "cancelled");
}

#[test]
fn edit_diff_is_structured_with_relative_numbers_gutters_and_semantic_tokens() {
    let call = Call {
        id: "edit-1".into(),
        name: "edit".into(),
        args: json!({
            "path": "src/lib.rs",
            "old": "fn one() {}\nfn two() {}\nfn three() {}",
            "new": "fn one() {}\nfn two(x: u8) {}\nfn three() {}"
        })
        .to_string(),
    };
    let tool = presentation(
        &call,
        Some(&outcome(
            "edit-1",
            Status::Succeeded,
            "Replaced 1 occurrence in src/lib.rs.",
        )),
    );
    assert_eq!(tool.kind, ToolKind::Edit);
    let ToolInput::Edit { path, diff } = &tool.input else {
        panic!("expected edit input");
    };
    assert_eq!(path.as_deref(), Some("src/lib.rs"));
    let diff = diff.as_ref().unwrap();
    assert!(diff.exact);
    assert_eq!((diff.additions, diff.removals), (1, 1));
    assert_eq!(diff.rows.len(), 4);
    assert_eq!(diff.rows[0].kind, DiffLineKind::Context);
    assert_eq!(diff.rows[0].old_line, Some(1));
    assert_eq!(diff.rows[0].new_line, Some(1));
    assert_eq!(diff.rows[0].sign, ' ');
    assert_eq!(diff.rows[0].text_token.as_str(), tokens::TEXT_PRIMARY);
    assert_eq!(diff.rows[0].background_token, None);
    assert_eq!(diff.rows[1].kind, DiffLineKind::Removal);
    assert_eq!(diff.rows[1].old_line, Some(2));
    assert_eq!(diff.rows[1].new_line, None);
    assert_eq!(diff.rows[1].sign, '-');
    assert_eq!(diff.rows[1].text_token.as_str(), tokens::DIFF_REMOVED);
    assert_eq!(
        diff.rows[1].background_token.as_ref().unwrap().as_str(),
        tokens::DIFF_REMOVED_BACKGROUND
    );
    assert_eq!(diff.rows[2].kind, DiffLineKind::Addition);
    assert_eq!(diff.rows[2].old_line, None);
    assert_eq!(diff.rows[2].new_line, Some(2));
    assert_eq!(diff.rows[2].sign, '+');
    assert_eq!(diff.rows[2].text_token.as_str(), tokens::DIFF_ADDED);
    assert_eq!(
        diff.rows[2].background_token.as_ref().unwrap().as_str(),
        tokens::DIFF_ADDED_BACKGROUND
    );
    assert_eq!(diff.rows[3].kind, DiffLineKind::Context);
    assert_eq!(diff.rows[3].old_line, Some(3));
    assert_eq!(diff.rows[3].new_line, Some(3));
    assert_eq!(tool.header_context().summary, "+1 -1");
    assert_eq!(tool.header_context().argument, "src/lib.rs");

    let ToolSummaryDetail::Edit {
        additions,
        removals,
        rows,
        omitted_diff_rows,
        result,
        ..
    } = &tool.summary().detail
    else {
        panic!("expected edit summary");
    };
    assert_eq!((*additions, *removals, *omitted_diff_rows), (1, 1, 0));
    assert_eq!(rows.len(), 4);
    assert_eq!(
        result.as_ref().unwrap().text,
        "Replaced 1 occurrence in src/lib.rs."
    );
}

#[test]
fn edit_supports_multiple_hunks_embedded_context_and_utf8_boundaries() {
    let old = "a\nb\nc\nd\ne\nf\ng";
    let new = "a\nB\nc\nd\ne\nF\ng";
    let diff = line_diff(old, new);
    assert!(diff.exact);
    assert_eq!((diff.additions, diff.removals), (2, 2));
    assert_eq!(diff.rows.len(), 9);
    let removed: Vec<_> = diff
        .rows
        .iter()
        .filter(|row| row.kind == DiffLineKind::Removal)
        .map(|row| (row.old_line, row.text.as_str()))
        .collect();
    assert_eq!(removed, vec![(Some(2), "b"), (Some(6), "f")]);
    let added: Vec<_> = diff
        .rows
        .iter()
        .filter(|row| row.kind == DiffLineKind::Addition)
        .map(|row| (row.new_line, row.text.as_str()))
        .collect();
    assert_eq!(added, vec![(Some(2), "B"), (Some(6), "F")]);
    // Context rows still number relative to each snippet, not absolute file lines.
    assert_eq!(diff.rows.last().unwrap().old_line, Some(7));
    assert_eq!(diff.rows.last().unwrap().new_line, Some(7));

    let tabs = line_diff("a\tb\n", "a\tb\tc\n");
    assert!(tabs.rows.iter().all(|row| !row.text.contains('\t')));
    assert_eq!(tabs.rows.len(), 2);
    assert_eq!(tabs.rows[0].kind, DiffLineKind::Removal);
    assert_eq!(tabs.rows[0].text, "a    b");
    assert_eq!(tabs.rows[1].kind, DiffLineKind::Addition);
    assert_eq!(tabs.rows[1].text, "a    b    c");
    assert_eq!(TAB_WIDTH, 4);
    assert_eq!(TAB_REPLACEMENT, "    ");

    let utf8 = line_diff("ééééé", "ééééx");
    assert!(utf8.additions == 1 && utf8.removals == 1);
    assert_eq!(utf8.rows[0].text, "ééééé");
    assert_eq!(utf8.rows[1].text, "ééééx");
}

#[test]
fn edit_diff_matches_lcs_for_small_line_sequences() {
    fn sequences(max_len: usize) -> Vec<String> {
        let mut all = vec![String::new()];
        let mut frontier = vec![String::new()];
        for _ in 0..max_len {
            let mut next = Vec::new();
            for prefix in &frontier {
                for symbol in ['a', 'b', 'c'] {
                    let sequence = if prefix.is_empty() {
                        symbol.to_string()
                    } else {
                        format!("{prefix}\n{symbol}")
                    };
                    next.push(sequence);
                }
            }
            all.extend(next.iter().cloned());
            frontier = next;
        }
        all
    }

    fn lcs(left: &[&str], right: &[&str]) -> usize {
        let mut table = vec![vec![0usize; right.len() + 1]; left.len() + 1];
        for i in 0..left.len() {
            for j in 0..right.len() {
                table[i + 1][j + 1] = if left[i] == right[j] {
                    table[i][j] + 1
                } else {
                    table[i][j + 1].max(table[i + 1][j])
                };
            }
        }
        table[left.len()][right.len()]
    }

    let sequences = sequences(3);
    for old in &sequences {
        for new in &sequences {
            let diff = line_diff(old, new);
            assert!(diff.exact);
            let old_lines: Vec<&str> = old.lines().collect();
            let new_lines: Vec<&str> = new.lines().collect();
            let common = lcs(&old_lines, &new_lines);
            assert_eq!(
                (diff.additions, diff.removals),
                (new_lines.len() - common, old_lines.len() - common),
                "old={old:?} new={new:?}"
            );
            let rebuilt_old: Vec<&str> = diff
                .rows
                .iter()
                .filter(|row| row.old_line.is_some())
                .map(|row| row.text.as_str())
                .collect();
            let rebuilt_new: Vec<&str> = diff
                .rows
                .iter()
                .filter(|row| row.new_line.is_some())
                .map(|row| row.text.as_str())
                .collect();
            assert_eq!(rebuilt_old, old_lines, "old={old:?} new={new:?}");
            assert_eq!(rebuilt_new, new_lines, "old={old:?} new={new:?}");
        }
    }
}

#[test]
fn edit_summary_limits_large_diffs_and_reports_non_exact_fallback() {
    let old = (0..1300).map(|i| format!("old {i}\n")).collect::<String>();
    let new = (0..1300).map(|i| format!("new {i}\n")).collect::<String>();
    let diff = line_diff(&old, &new);
    assert!(!diff.exact);
    assert_eq!((diff.additions, diff.removals), (1300, 1300));
    assert_eq!(diff.rows.len(), 2600);
    assert!(
        diff.rows
            .iter()
            .all(|row| row.kind != DiffLineKind::Context)
    );

    let call = Call {
        id: "edit-large".into(),
        name: "edit".into(),
        args: json!({"path":"large.txt","old":old,"new":new}).to_string(),
    };
    let tool = presentation(&call, Some(&outcome("edit-large", Status::Succeeded, "ok")));
    let limits = PresentationLimits {
        max_diff_rows: 5,
        ..PresentationLimits::default()
    };
    let ToolSummaryDetail::Edit {
        additions,
        removals,
        exact,
        rows,
        omitted_diff_rows,
        ..
    } = &tool.summary_with(&limits).detail
    else {
        panic!("expected edit summary");
    };
    assert_eq!((*additions, *removals), (1300, 1300));
    assert!(!exact);
    assert_eq!(rows.len(), 5);
    assert_eq!(*omitted_diff_rows, 2595);
    assert_eq!(tool.detailed_rows_len(), 2600);
}

trait DetailedRows {
    fn detailed_rows_len(&self) -> usize;
}

impl DetailedRows for ToolPresentation {
    fn detailed_rows_len(&self) -> usize {
        match &self.input {
            ToolInput::Edit { diff, .. } => diff.as_ref().map_or(0, |diff| diff.rows.len()),
            _ => 0,
        }
    }
}

#[test]
fn edit_failure_keeps_bounded_recorded_error_and_no_invented_counts() {
    let call = Call {
        id: "edit-fail".into(),
        name: "edit".into(),
        args: json!({"path":"x.rs","old":"a","new":"b"}).to_string(),
    };
    let tool = presentation(
        &call,
        Some(&outcome("edit-fail", Status::Failed, "old text not found")),
    );
    let ToolSummaryDetail::Edit {
        additions,
        removals,
        result,
        ..
    } = &tool.summary().detail
    else {
        panic!("expected edit summary");
    };
    assert_eq!((*additions, *removals), (1, 1));
    assert_eq!(result.as_ref().unwrap().text, "old text not found");
}

#[test]
fn code_mode_bounds_code_and_preserves_children_identity_and_statuses() {
    let code = "local x = 1\nlocal y = 2";
    let call = Call {
        id: "cm-1".into(),
        name: "codemode".into(),
        args: json!({"code": code}).to_string(),
    };
    let mut result = outcome("cm-1", Status::Succeeded, "cm-result");
    result.children = vec![
        ChildCallRecord::new("child-1", "read", "cm-1", Status::Succeeded),
        ChildCallRecord::new("child-2", "shell", "cm-1", Status::Cancelled),
        ChildCallRecord::new("child-3", "server__tool", "cm-1", Status::Failed),
    ];
    let tool = presentation(&call, Some(&result));
    assert_eq!(tool.kind, ToolKind::CodeMode);
    assert_eq!(tool.state, ToolState::Succeeded);
    let ToolSummaryDetail::CodeMode {
        code_lines,
        code_bytes,
        result: summary_result,
    } = &tool.summary().detail
    else {
        panic!("expected code mode summary");
    };
    assert_eq!(*code_lines, Some(2));
    assert_eq!(*code_bytes, Some(code.len()));
    assert_eq!(summary_result.as_ref().unwrap().text, "cm-result");
    assert_eq!(
        tool.header_context().summary,
        "2 lines · 23 bytes · 3 calls"
    );
    assert!(tool.header_context().nested);
    assert_eq!(tool.children.len(), 3);
    assert_eq!(tool.children[0].call_id, "child-1");
    assert_eq!(tool.children[0].parent, "cm-1");
    assert_eq!(tool.children[0].kind, ToolKind::Read);
    assert_eq!(tool.children[0].state, ToolState::Succeeded);
    assert_eq!(tool.children[1].kind, ToolKind::Shell);
    assert_eq!(tool.children[1].state, ToolState::Interrupted);
    assert_eq!(tool.children[2].kind, ToolKind::Mcp);
    assert_eq!(tool.children[2].state, ToolState::Failed);

    let limits = PresentationLimits {
        max_output_bytes: 4,
        ..PresentationLimits::default()
    };
    let ToolSummaryDetail::CodeMode {
        result: bounded, ..
    } = &tool.summary_with(&limits).detail
    else {
        panic!("expected code mode summary");
    };
    assert_eq!(
        bounded,
        &Some(BoundedText {
            text: "cm-r".into(),
            total_bytes: 9,
            omitted_bytes: 5,
            truncated: true,
            line_count: 1,
            nonempty_line_count: 1,
        })
    );
}

#[test]
fn mcp_preserves_qualified_identity_and_bounds_result_excerpt() {
    let call = Call {
        id: "mcp-1".into(),
        name: "docs__search".into(),
        args: json!({
            "query": "tool presentation",
            "apiKey": "secret-must-not-reach-header-context"
        })
        .to_string(),
    };
    let tool = presentation(
        &call,
        Some(&outcome(
            "mcp-1",
            Status::Succeeded,
            "first result\nsecond result with raw detail",
        )),
    );
    assert_eq!(tool.kind, ToolKind::Mcp);
    assert_eq!(tool.name, "docs__search");
    let ToolSummaryDetail::Mcp {
        server,
        tool: mcp_tool,
        result,
    } = &tool.summary().detail
    else {
        panic!("expected MCP summary");
    };
    assert_eq!((server.as_str(), mcp_tool.as_str()), ("docs", "search"));
    assert_eq!(
        result.as_ref().unwrap().text,
        "first result\nsecond result with raw detail"
    );
    let context = tool.header_context_with(&PresentationLimits {
        max_summary_bytes: 12,
        ..PresentationLimits::default()
    });
    assert_eq!(context.name, "docs__search");
    assert_eq!(context.argument, "docs/search");
    assert_eq!(context.summary, "first result");
    assert!(!context.nested);

    let ToolInput::Mcp { arguments, .. } = &tool.input else {
        panic!("expected MCP input");
    };
    assert_eq!(arguments.as_ref().unwrap()["query"], "tool presentation");
}

#[test]
fn generic_tools_keep_arguments_in_detail_but_not_in_header_context() {
    let call = Call {
        id: "generic-1".into(),
        name: "custom".into(),
        args: json!({"nested": {"secret": "raw structured value"}}).to_string(),
    };
    let tool = presentation(
        &call,
        Some(&outcome(
            "generic-1",
            Status::Failed,
            "  first error line  \nsecond",
        )),
    );
    assert_eq!(tool.kind, ToolKind::Generic);
    assert!(matches!(
        tool.input,
        ToolInput::Generic { arguments: Some(_) }
    ));
    assert_eq!(tool.state, ToolState::Failed);
    assert_eq!(
        tool.header_context_with(&PresentationLimits {
            max_summary_bytes: 8,
            ..PresentationLimits::default()
        })
        .summary,
        "first…"
    );
    let with_limits = tool.header_context();
    assert_eq!(with_limits.status, "error");
    assert_eq!(with_limits.argument, "");
    assert_eq!(with_limits.summary, "first error line");
    assert!(!with_limits.nested);
}

#[test]
fn malformed_arguments_and_unknown_fields_stay_visible_without_panicking() {
    let malformed = Call {
        id: "bad-args".into(),
        name: "read".into(),
        args: "this is not json".into(),
    };
    let tool = presentation(&malformed, None);
    assert_eq!(tool.raw_args, "this is not json");
    assert_eq!(
        tool.input,
        ToolInput::Read {
            path: None,
            range: None
        }
    );
    assert_eq!(tool.header_context().argument, "");
    assert_eq!(tool.header_context().summary, "");

    let wrong_types = Call {
        id: "wrong-types".into(),
        name: "edit".into(),
        args: r#"{"path":5,"old":false,"new":[]}"#.into(),
    };
    let tool = presentation(&wrong_types, None);
    assert_eq!(
        tool.input,
        ToolInput::Edit {
            path: None,
            diff: None
        }
    );
    assert_eq!(tool.header_context().summary, "");
}

#[test]
fn pairing_uses_call_ids_not_group_order_and_reports_orphan_outcomes() {
    let records = vec![
        record(
            1,
            Entry::Assistant(Reply {
                effort: None,
                replay: None,
                text: String::new(),
                calls: vec![
                    call("b", "read", json!({"path":"b.rs"})),
                    call("a", "read", json!({"path":"a.rs"})),
                ],
                usage: None,
                metadata: None,
            }),
        ),
        record(2, Entry::Tool(outcome("a", Status::Succeeded, "a-line\n"))),
        record(3, Entry::Tool(outcome("orphan-2", Status::Failed, "later"))),
        record(
            4,
            Entry::Assistant(Reply {
                effort: None,
                replay: None,
                text: String::new(),
                calls: vec![call("c", "shell", json!({"command":"pwd"}))],
                usage: None,
                metadata: None,
            }),
        ),
        record(
            5,
            Entry::Tool(outcome("orphan-1", Status::Succeeded, "alone")),
        ),
        record(
            6,
            Entry::Tool(outcome("c", Status::Failed, "exit status: 2")),
        ),
        record(7, Entry::User("hello".into())),
    ];
    let paired = pair_recorded_tools(&records);
    assert_eq!(
        paired
            .tools
            .iter()
            .map(|tool| tool.call_id.as_str())
            .collect::<Vec<_>>(),
        vec!["b", "a", "c"]
    );
    assert_eq!(paired.tools[0].state, ToolState::Running);
    assert_eq!(paired.tools[1].state, ToolState::Succeeded);
    assert_eq!(paired.tools[2].state, ToolState::Failed);
    assert_eq!(
        paired
            .orphan_outcomes
            .iter()
            .map(|outcome| outcome.id.as_str())
            .collect::<Vec<_>>(),
        vec!["orphan-2", "orphan-1"]
    );
    assert_eq!(paired.tools[0].raw_args, r#"{"path":"b.rs"}"#);
    assert_eq!(paired.tools[1].result.as_ref().unwrap().content, "a-line\n");
}

#[test]
fn header_context_contains_exactly_five_bounded_display_fields() {
    let long_path = format!("src/{}/file.rs", "segment".repeat(30));
    let call = Call {
        id: "ctx-1".into(),
        name: "read".into(),
        args: json!({"path": long_path, "token": "not-for-context"}).to_string(),
    };
    let tool = presentation(&call, None);
    let context = tool.header_context_with(&PresentationLimits {
        max_argument_bytes: 12,
        max_summary_bytes: 10,
        ..PresentationLimits::default()
    });
    assert_eq!(
        header_json(&context),
        json!({
            "name": "read",
            "status": "running",
            "argument": "src/segme…",
            "summary": "",
            "nested": false
        })
    );
    let object = header_json(&context);
    let keys: Vec<_> = object.as_object().unwrap().keys().cloned().collect();
    assert_eq!(keys.len(), 5);
    for key in ["name", "status", "argument", "summary", "nested"] {
        assert!(object.get(key).is_some(), "missing {key}");
    }
    assert!(!object.to_string().contains("not-for-context"));
}

#[test]
fn header_context_truncates_multibyte_values_on_character_boundaries() {
    let call = Call {
        id: "ctx-utf8".into(),
        name: "shell".into(),
        args: json!({"command":"echo éééééé\necho second"}).to_string(),
    };
    let tool = presentation(
        &call,
        Some(&outcome(
            "ctx-utf8",
            Status::Succeeded,
            "output éééé\nsecond\nexit status: 0",
        )),
    );
    let limits = PresentationLimits {
        max_argument_bytes: 8,
        max_summary_bytes: 12,
        ..PresentationLimits::default()
    };
    let context = tool.header_context_with(&limits);
    assert!(context.argument.len() <= 8);
    assert!(context.argument.ends_with('…'));
    assert!(context.summary.len() <= 12);
    assert!(context.summary.ends_with('…'));
    assert!(!context.argument.contains('\n'));
    assert!(!context.summary.contains('\n'));
    assert!(
        serde_json::from_str::<ToolHeaderContext>(&serde_json::to_string(&context).unwrap())
            .is_ok()
    );
}

#[test]
fn detailed_presentation_keeps_full_recorded_content_without_serialization() {
    let call = Call {
        id: "full-1".into(),
        name: "edit".into(),
        args: json!({"path":"a.rs","old":"one\n","new":"one\ntwo\n"}).to_string(),
    };
    let original = presentation(
        &call,
        Some(&outcome(
            "full-1",
            Status::Succeeded,
            "Replaced 1 occurrence in a.rs.",
        )),
    );
    assert_eq!(
        original.result.as_ref().unwrap().content,
        "Replaced 1 occurrence in a.rs."
    );
    let ToolInput::Edit {
        diff: Some(diff), ..
    } = &original.input
    else {
        panic!("expected structured diff");
    };
    assert_eq!((diff.additions, diff.removals), (1, 0));
    assert_eq!(diff.rows.len(), 2);
}

#[test]
fn adapted_line_number_width_uses_digits_or_one() {
    assert_eq!(line_number_width(0), 1);
    assert_eq!(line_number_width(1), 1);
    assert_eq!(line_number_width(9), 1);
    assert_eq!(line_number_width(10), 2);
    assert_eq!(line_number_width(99), 2);
    assert_eq!(line_number_width(100), 3);
    assert_eq!(line_number_width(999), 3);
    assert_eq!(line_number_width(1000), 4);
    assert_eq!(line_number_width(usize::MAX), usize::MAX.to_string().len());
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

#[tokio::test]
async fn tools_hook_headers_cache_until_call_context_changes_or_host_switches() {
    let loaded = load_counting_tools("one").await;
    let mut tracker = ToolGroupTracker::new(80);
    let read = call("cache-1", "read", json!({"path": "a.rs"}));
    tracker.on_call(activity("cache-1", "read", None, CallState::Accepted));
    assert!(tracker.feed_record(&assistant_record(1, vec![read])));

    let rows = tracker.drain_live_rows_styled(&loaded).await;
    assert_eq!(rows[0].plain_text(), "one:1 read running");
    assert_eq!(
        tracker.drain_live_rows_styled(&loaded).await[0].plain_text(),
        "one:1 read running"
    );
    tracker.set_width(40);
    assert_eq!(
        tracker.drain_live_rows_styled(&loaded).await[0].plain_text(),
        "one:1 read running"
    );

    assert!(tracker.feed_record(&record(
        2,
        Entry::Tool(outcome("cache-1", Status::Succeeded, "one\ntwo\n",))
    )));
    assert_eq!(
        tracker.drain_live_rows_styled(&loaded).await[0].plain_text(),
        "one:2 read success"
    );

    tracker.reset_style_cache();
    assert_eq!(
        tracker.drain_live_rows_styled(&loaded).await[0].plain_text(),
        "one:3 read success"
    );
    let committed = tracker.on_turn_end_styled_loaded(&loaded).await;
    assert_eq!(committed[0].plain_text(), "one:3 read success");

    let write = call("cache-1", "write", json!({"path": "b.rs", "content": "hi"}));
    let write_outcome = outcome("cache-1", Status::Succeeded, "Wrote b.rs.");
    feed_tracked_call(&mut tracker, 3, &write, Some(&write_outcome));
    assert_eq!(
        tracker.drain_live_rows_styled(&loaded).await[0].plain_text(),
        "one:4 write success"
    );

    let fresh = load_counting_tools("one").await;
    let other = load_counting_tools("two").await;
    let mut cross_host = ToolGroupTracker::new(80);
    let active_read = call("host-call", "read", json!({"path": "host.rs"}));
    cross_host.on_call(activity("host-call", "read", None, CallState::Accepted));
    assert!(cross_host.feed_record(&assistant_record(1, vec![active_read])));
    assert_eq!(
        cross_host.drain_live_rows_styled(&fresh).await[0].plain_text(),
        "one:1 read running"
    );
    let rows = cross_host.drain_live_rows_styled(&other).await;
    assert_eq!(
        rows[0].plain_text(),
        "two:1 read running",
        "switching to a fresh host with the same generation invokes its callback"
    );
    assert_eq!(cross_host.groups()[0].calls[0].call.id, "host-call");
}

#[tokio::test]
async fn invalid_tools_hook_falls_back_once_until_the_call_context_changes() {
    let loaded = load_tools_ui(Some((
        "test.broken-tools",
        r#"return { setup = function()
            mote.register_ui_tools(function(_ctx) return { spans = "not an array" } end)
        end }"#,
    )))
    .await;
    let mut tracker = ToolGroupTracker::new(80);
    let read = call("broken-1", "read", json!({"path": "src/a.rs"}));
    tracker.on_call(activity("broken-1", "read", None, CallState::Accepted));
    assert!(tracker.feed_record(&assistant_record(1, vec![read])));

    let rows = tracker.drain_live_rows_styled(&loaded).await;
    assert_eq!(rows[0].plain_text(), "read src/a.rs");
    assert_eq!(rows[0].spans[0].token.as_str(), tokens::TOOL_RUNNING);
    assert_eq!(
        tracker.drain_live_rows_styled(&loaded).await,
        rows,
        "the failed header is cached for the unchanged call context"
    );
    let diagnostics: Vec<_> = loaded
        .live_diagnostics()
        .into_iter()
        .filter(|diagnostic| diagnostic.owner.as_deref() == Some("test.broken-tools"))
        .collect();
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert!(
        diagnostics[0].message.contains("'spans' must be an array"),
        "{diagnostics:?}"
    );

    assert!(tracker.feed_record(&record(
        2,
        Entry::Tool(outcome("broken-1", Status::Failed, "missing file",))
    )));
    let failed = tracker.drain_live_rows_styled(&loaded).await;
    assert_eq!(failed[0].plain_text(), "read src/a.rs");
    assert_eq!(failed[0].spans[0].token.as_str(), tokens::TOOL_ERROR);
    assert!(
        failed
            .iter()
            .any(|line| line.plain_text() == "missing file"),
        "recorded failure detail stays visible below the fallback header: {failed:?}"
    );
}

#[tokio::test]
async fn switching_to_a_host_without_ui_hooks_clears_cached_styled_headers() {
    let styled = load_tools_ui(None).await;
    let plain = Arc::new(
        host::load_with_home(None, Vec::<(String, String)>::new(), None)
            .await
            .expect("plain host load"),
    );
    let mut tracker = ToolGroupTracker::new(80);
    let read = call("plain-1", "read", json!({"path": "src/a.rs"}));
    tracker.on_call(activity("plain-1", "read", None, CallState::Accepted));
    assert!(tracker.feed_record(&assistant_record(1, vec![read])));

    let styled_rows = tracker.drain_live_rows_styled(&styled).await;
    assert_eq!(styled_rows.len(), 1, "{styled_rows:?}");
    let styled_text = styled_rows[0].plain_text();
    assert!(
        styled_text.starts_with("▸ ")
            && styled_text.contains("read")
            && styled_text.contains("running"),
        "bundled grouped row keeps read identity and non-success state: {styled_text:?}"
    );
    assert!(
        styled_rows[0]
            .spans
            .iter()
            .any(|span| span.text.contains("▸") && span.token.as_str() == tokens::ACCENT),
        "bundled group accent marks the summary: {styled_rows:?}"
    );
    let plain_rows = tracker.drain_live_rows_styled(&plain).await;
    assert_eq!(plain_rows[0].plain_text(), "read src/a.rs");
    assert!(!plain_rows[0].plain_text().contains('⠹'));
    assert_eq!(tracker.groups()[0].calls[0].call.id, "plain-1");
}

#[tokio::test]
async fn history_viewer_keeps_full_recorded_details_children_and_orphan_outcomes() {
    let loaded = load_tools_ui(None).await;
    let read_body = (1..=80)
        .map(|number| format!("recorded read line {number}\n"))
        .collect::<String>();
    let shell_body = "s".repeat(700);
    let records = vec![
        record(1, Entry::User("start the turn".into())),
        assistant_record(
            2,
            vec![
                call("history-read", "read", json!({"path": "one.rs"})),
                call(
                    "history-edit",
                    "edit",
                    json!({"path": "one.rs", "old": "old\n", "new": "new\n"}),
                ),
                call(
                    "history-write",
                    "write",
                    json!({"path": "new.txt", "content": "written body\n"}),
                ),
                call("history-code", "codemode", json!({"code": "return 1"})),
                call(
                    "history-mcp",
                    "server__tool",
                    json!({"query": "recorded mcp argument"}),
                ),
                call(
                    "history-generic",
                    "custom",
                    json!({"payload": "recorded generic argument"}),
                ),
                call("history-shell", "shell", json!({"command": "print big"})),
            ],
        ),
        record(
            3,
            Entry::Tool(outcome("history-read", Status::Succeeded, &read_body)),
        ),
        record(
            4,
            Entry::Tool(outcome(
                "history-edit",
                Status::Succeeded,
                "Replaced 1 occurrence in one.rs.",
            )),
        ),
        record(
            5,
            Entry::Tool(outcome(
                "history-write",
                Status::Succeeded,
                "Wrote new.txt.",
            )),
        ),
        record(
            6,
            Entry::Tool(outcome(
                "history-code",
                Status::Succeeded,
                "codemode recorded result",
            )),
        ),
        record(
            7,
            Entry::Tool(outcome(
                "history-mcp",
                Status::Succeeded,
                "recorded mcp result",
            )),
        ),
        record(
            8,
            Entry::Tool(outcome(
                "history-generic",
                Status::Succeeded,
                "recorded generic result",
            )),
        ),
        {
            let mut shell = outcome(
                "history-shell",
                Status::Succeeded,
                &format!("{shell_body}\nexit status: 0"),
            );
            shell.children.push(ChildCallRecord::new(
                "shell-child",
                "grep",
                "history-shell",
                Status::Failed,
            ));
            record(9, Entry::Tool(shell))
        },
        record(
            10,
            Entry::Tool(outcome("ghost", Status::Failed, "ghost recorded output")),
        ),
        record(11, Entry::User("second turn".into())),
        assistant_record(
            12,
            vec![call("history-read", "read", json!({"path": "two.rs"}))],
        ),
        record(
            13,
            Entry::Tool(outcome(
                "history-read",
                Status::Succeeded,
                "second turn recorded body",
            )),
        ),
    ];

    let blocks = render_tool_history_styled(
        &loaded,
        &records,
        120,
        &MarkdownStyle::default(),
        &MessagePrefixes::default(),
    )
    .await;
    assert_eq!(
        blocks.iter().map(|block| block.pos).collect::<Vec<_>>(),
        records.iter().map(|record| record.pos).collect::<Vec<_>>()
    );
    let rows: Vec<_> = blocks.iter().flat_map(|block| block.rows.clone()).collect();
    let text: Vec<String> = rows.iter().map(|line| line.plain_text()).collect();
    let joined = text.join("\n");
    assert!(!joined.contains("[truncated"), "{joined}");
    assert!(joined.contains("recorded read line 80"), "{joined}");
    assert!(joined.contains("recorded read line 1"), "{joined}");
    assert!(
        joined.contains("1 -old") && joined.contains("1 +new"),
        "{joined}"
    );
    assert!(joined.contains("+written body"), "{joined}");
    assert!(joined.contains("return 1"), "{joined}");
    assert!(joined.contains("recorded mcp argument"), "{joined}");
    assert!(joined.contains("recorded generic argument"), "{joined}");
    assert!(joined.contains("recorded mcp result"), "{joined}");
    assert!(joined.contains("recorded generic result"), "{joined}");
    assert!(text.concat().contains(&shell_body), "{joined}");
    assert!(
        joined.contains("shell-child") && joined.contains("shell-child · grep · error"),
        "{joined}"
    );
    assert!(joined.contains("ghost · error"), "{joined}");
    assert!(joined.contains("ghost recorded output"), "{joined}");
    assert!(
        joined.contains("one.rs") && joined.contains("two.rs"),
        "{joined}"
    );
    assert!(joined.contains("second turn recorded body"), "{joined}");

    let removed = rows
        .iter()
        .find(|line| line.plain_text() == "1 -old")
        .expect("history keeps structured diff rows");
    assert_eq!(
        removed.background.as_ref().unwrap().as_str(),
        tokens::DIFF_REMOVED_BACKGROUND
    );
    let added = rows
        .iter()
        .find(|line| line.plain_text() == "1 +new")
        .expect("history keeps structured additions");
    assert_eq!(
        added.background.as_ref().unwrap().as_str(),
        tokens::DIFF_ADDED_BACKGROUND
    );
    let child = rows
        .iter()
        .find(|line| line.plain_text() == "  ↳ shell-child · grep · error")
        .expect("full viewer keeps child identity");
    assert_eq!(child.spans[0].token.as_str(), tokens::TOOL_ERROR);
}

#[tokio::test]
async fn ui_bridge_forwarders_and_host_switch_reset_keep_active_tool_groups() {
    let one = load_counting_tools("one").await;
    let two = load_counting_tools("two").await;
    let mut core = TerminalCore::new(80, 24);
    let mut bridge = UiBridge::new();
    bridge.sync_host(Some(one.clone()), &mut core);

    let active = call("bridge-call", "read", json!({"path": "src/a.rs"}));
    bridge.on_tool_call(activity("bridge-call", "read", None, CallState::Accepted));
    assert!(bridge.feed_tool_record(&assistant_record(1, vec![active])));
    let rows = bridge.drain_tool_live_rows_styled(&one).await;
    let text: String = rows.iter().map(|line| line.plain_text()).collect();
    assert!(
        text.contains("one:1 read running"),
        "unexpected live rows: {text}"
    );

    bridge.sync_host(Some(two.clone()), &mut core);
    let rows = bridge.drain_tool_live_rows_styled(&two).await;
    let text: String = rows.iter().map(|line| line.plain_text()).collect();
    assert!(
        text.contains("two:1 read running"),
        "host switch must reset styled headers while retaining active calls: {text}"
    );
}

#[tokio::test]
async fn history_viewer_pairs_inside_page_and_keeps_boundary_split_readable() {
    let loaded = load_tools_ui(None).await;
    let style = MarkdownStyle::default();
    let prefixes = MessagePrefixes::default();
    let records = vec![
        record(1, Entry::User("turn one".into())),
        record(
            2,
            Entry::Assistant(Reply {
                effort: None,
                replay: None,
                text: "assistant prose stays independent".into(),
                calls: vec![call(
                    "split-call",
                    "edit",
                    json!({"path":"src/split.rs","old":"before","new":"after"}),
                )],
                usage: None,
                metadata: None,
            }),
        ),
    ];
    let call_page = render_tool_history_styled(&loaded, &records, 100, &style, &prefixes).await;
    let call_rows: Vec<String> = call_page
        .iter()
        .flat_map(|block| block.rows.iter().map(|line| line.plain_text()))
        .collect();
    assert!(
        call_rows
            .iter()
            .any(|row| row.contains("assistant prose stays independent")),
        "{call_rows:?}"
    );
    assert!(
        call_rows.iter().any(|row| row.contains("▸ edit")),
        "a page-bounded call without an outcome still shows recorded arguments: {call_rows:?}"
    );
    assert!(
        call_rows.iter().any(|row| row.contains("1 -before")),
        "{call_rows:?}"
    );
    assert!(
        call_rows.iter().any(|row| row.contains("1 +after")),
        "{call_rows:?}"
    );

    let outcome_page = vec![record(
        3,
        Entry::Tool(outcome(
            "split-call",
            Status::Succeeded,
            "Replaced 1 occurrence in src/split.rs.",
        )),
    )];
    let outcome_blocks =
        render_tool_history_styled(&loaded, &outcome_page, 100, &style, &prefixes).await;
    let outcome_rows: Vec<String> = outcome_blocks
        .iter()
        .flat_map(|block| block.rows.iter().map(|line| line.plain_text()))
        .collect();
    assert!(
        outcome_rows
            .iter()
            .any(|row| row.contains("split-call") && row.contains("success")),
        "an outcome whose earlier-page call is unknown remains readable: {outcome_rows:?}"
    );
    assert!(
        outcome_rows
            .iter()
            .any(|row| row.contains("Replaced 1 occurrence in src/split.rs.")),
        "{outcome_rows:?}"
    );
}

#[tokio::test]
async fn history_viewer_pairs_outcome_on_later_record_and_keeps_mixed_prose() {
    let loaded = load_tools_ui(None).await;
    let style = MarkdownStyle::default();
    let prefixes = MessagePrefixes::default();
    let records = vec![
        record(1, Entry::User("start".into())),
        record(
            2,
            Entry::Assistant(Reply {
                effort: None,
                replay: None,
                text: "first prose paragraph".into(),
                calls: vec![call("paired-later", "read", json!({"path":"src/later.rs"}))],
                usage: None,
                metadata: None,
            }),
        ),
        record(
            3,
            Entry::Assistant(Reply {
                effort: None,
                replay: None,
                text: "middle prose between call and outcome".into(),
                calls: Vec::new(),
                usage: None,
                metadata: None,
            }),
        ),
        record(
            4,
            Entry::Tool(outcome(
                "paired-later",
                Status::Succeeded,
                "later outcome body\n",
            )),
        ),
        record(5, Entry::User("next message".into())),
    ];
    let blocks = render_tool_history_styled(&loaded, &records, 100, &style, &prefixes).await;
    let by_pos = |pos: Pos| -> String {
        blocks
            .iter()
            .find(|block| block.pos == pos)
            .expect("record block")
            .rows
            .iter()
            .map(|line| line.plain_text())
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert!(by_pos(2).contains("first prose paragraph"));
    assert!(by_pos(2).contains("src/later.rs"));
    assert!(by_pos(2).contains("later outcome body"));
    assert!(by_pos(3).contains("middle prose between call and outcome"));
    assert!(by_pos(4).is_empty(), "paired outcome folds into call rows");
    assert!(by_pos(5).contains("next message"));
    assert!(!by_pos(2).contains("running"));
}

#[tokio::test]
async fn history_viewer_keeps_orphan_position_and_resets_same_id_across_turns() {
    let loaded = load_tools_ui(None).await;
    let style = MarkdownStyle::default();
    let prefixes = MessagePrefixes::default();
    let records = vec![
        record(1, Entry::User("first".into())),
        record(
            2,
            Entry::Tool(outcome("z-orphan", Status::Failed, "z first position")),
        ),
        record(
            3,
            Entry::Assistant(Reply {
                effort: None,
                replay: None,
                text: String::new(),
                calls: vec![call("shared-id", "read", json!({"path":"first.rs"}))],
                usage: None,
                metadata: None,
            }),
        ),
        record(
            4,
            Entry::Tool(outcome("a-orphan", Status::Failed, "a second position")),
        ),
        record(
            5,
            Entry::Tool(outcome("shared-id", Status::Succeeded, "first turn result")),
        ),
        record(6, Entry::User("second".into())),
        record(
            7,
            Entry::Assistant(Reply {
                effort: None,
                replay: None,
                text: String::new(),
                calls: vec![call("shared-id", "read", json!({"path":"second.rs"}))],
                usage: None,
                metadata: None,
            }),
        ),
        record(
            8,
            Entry::Tool(outcome(
                "shared-id",
                Status::Succeeded,
                "second turn result",
            )),
        ),
    ];
    let blocks = render_tool_history_styled(&loaded, &records, 100, &style, &prefixes).await;
    let rows_at = |pos: Pos| -> String {
        blocks
            .iter()
            .find(|block| block.pos == pos)
            .expect("record block")
            .rows
            .iter()
            .map(|line| line.plain_text())
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert!(rows_at(2).contains("z-orphan"));
    assert!(rows_at(4).contains("a-orphan"));
    assert!(rows_at(2).contains("z first position"));
    assert!(rows_at(4).contains("a second position"));
    assert!(rows_at(3).contains("first.rs"));
    assert!(rows_at(3).contains("first turn result"));
    assert!(rows_at(7).contains("second.rs"));
    assert!(rows_at(7).contains("second turn result"));
    assert!(!rows_at(7).contains("first turn result"));
    assert!(rows_at(5).is_empty());
    assert!(rows_at(8).is_empty());

    let narrow = render_tool_history_styled(&loaded, &records, 24, &style, &prefixes).await;
    let refreshed = render_tool_history_styled(&loaded, &records, 24, &style, &prefixes).await;
    assert_eq!(narrow, refreshed, "refresh reuses deterministic page rows");
    assert!(
        narrow
            .iter()
            .flat_map(|block| &block.rows)
            .all(|line| line.plain_text().chars().count() <= 24),
        "resize wraps rows to the current page width"
    );
}

#[tokio::test]
async fn catchup_summaries_hold_call_args_across_page_boundary_at_outcome() {
    let loaded = load_tools_ui(None).await;
    let style = MarkdownStyle::default();
    let prefixes = MessagePrefixes::default();
    let mut state = ToolHistorySummaryState::new();
    let first_page = vec![
        record(1, Entry::User("turn".into())),
        record(
            2,
            Entry::Assistant(Reply {
                effort: None,
                replay: None,
                text: "before tool".into(),
                calls: vec![call(
                    "cross-page",
                    "write",
                    json!({"path":"cross.rs","content":"new file body\n"}),
                )],
                usage: None,
                metadata: None,
            }),
        ),
    ];
    let first_blocks = state
        .render_page_styled(&loaded, &first_page, 100, &style, &prefixes)
        .await;
    let first_text: String = first_blocks
        .iter()
        .flat_map(|block| block.rows.iter().map(|line| line.plain_text()))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(first_text.contains("before tool"));
    assert!(
        !first_text.contains("cross.rs"),
        "catchup waits to summarize a call at its outcome position: {first_text}"
    );

    let second_page = vec![record(
        3,
        Entry::Tool(outcome(
            "cross-page",
            Status::Failed,
            "write failed with recorded detail",
        )),
    )];
    let second_blocks = state
        .render_page_styled(&loaded, &second_page, 100, &style, &prefixes)
        .await;
    let second_text: String = second_blocks
        .iter()
        .flat_map(|block| block.rows.iter().map(|line| line.plain_text()))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(second_text.contains("cross.rs"), "{second_text}");
    assert!(
        second_text.contains("write")
            && second_text.contains("╰ write failed with recorded detail"),
        "{second_text}"
    );
    assert!(
        second_blocks.iter().any(|block| {
            block.rows.iter().any(|line| {
                line.spans
                    .iter()
                    .any(|span| span.token.as_str() == tokens::TOOL_ERROR)
            })
        }),
        "failed write keeps error styling: {second_blocks:?}"
    );
    assert!(
        second_text.contains("[truncated") || second_text.len() < 600,
        "catchup output stays bounded: {second_text}"
    );

    let huge_page = vec![record(
        4,
        Entry::Tool(outcome("orphan-huge", Status::Failed, &"x".repeat(800))),
    )];
    let huge_blocks = state
        .render_page_styled(&loaded, &huge_page, 100, &style, &prefixes)
        .await;
    let huge_text: String = huge_blocks
        .iter()
        .flat_map(|block| block.rows.iter().map(|line| line.plain_text()))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(huge_text.contains("[truncated 288 bytes]"), "{huge_text}");
}

#[tokio::test]
async fn catchup_flushes_unresolved_calls_at_turn_boundary_or_finish() {
    let loaded = load_tools_ui(None).await;
    let style = MarkdownStyle::default();
    let prefixes = MessagePrefixes::default();
    let mut state = ToolHistorySummaryState::new();
    let records = vec![
        record(
            1,
            Entry::Assistant(Reply {
                effort: None,
                replay: None,
                text: String::new(),
                calls: vec![call(
                    "unresolved-boundary",
                    "shell",
                    json!({"command":"make check"}),
                )],
                usage: None,
                metadata: None,
            }),
        ),
        record(2, Entry::User("fresh turn".into())),
    ];
    let blocks = state
        .render_page_styled(&loaded, &records, 100, &style, &prefixes)
        .await;
    let boundary_text: String = blocks
        .iter()
        .find(|block| block.pos == 2)
        .unwrap()
        .rows
        .iter()
        .map(|line| line.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(boundary_text.contains("make check"), "{boundary_text}");
    assert!(boundary_text.contains("fresh turn"), "{boundary_text}");

    let pending = vec![record(
        3,
        Entry::Assistant(Reply {
            effort: None,
            replay: None,
            text: String::new(),
            calls: vec![call("unresolved-end", "read", json!({"path":"tail.rs"}))],
            usage: None,
            metadata: None,
        }),
    )];
    state
        .render_page_styled(&loaded, &pending, 100, &style, &prefixes)
        .await;
    let tail: String = state
        .finish_styled(&loaded, 100)
        .await
        .iter()
        .map(|line| line.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(tail.contains("tail.rs"), "{tail}");
    let empty: String = state
        .finish_styled(&loaded, 100)
        .await
        .iter()
        .map(|line| line.plain_text())
        .collect();
    assert!(empty.is_empty(), "finish consumes pending calls once");
}

#[tokio::test]
async fn history_viewer_cache_reuses_current_page_and_bounds_replacement() {
    let loaded = load_counting_tools("view").await;
    let style = MarkdownStyle::default();
    let prefixes = MessagePrefixes::default();
    let mut viewer = mote::terminal::frontend::tool_presentation::ToolHistoryViewer::new();
    let first_page = vec![assistant_record(
        1,
        vec![call("view-first", "read", json!({"path":"one.rs"}))],
    )];
    let render =
        |blocks: &[mote::terminal::frontend::tool_presentation::ToolHistoryRecordRows]| {
            blocks
                .iter()
                .flat_map(|block| block.rows.iter().map(|line| line.plain_text()))
                .collect::<Vec<_>>()
                .join("\n")
        };
    let initial = viewer
        .render_page_styled(&loaded, &first_page, 80, &style, &prefixes)
        .await;
    let initial_text = render(&initial);
    assert!(initial_text.contains("view:1 read"), "{initial_text}");
    let refreshed = viewer
        .render_page_styled(&loaded, &first_page, 80, &style, &prefixes)
        .await;
    assert_eq!(initial, refreshed);
    let resized = viewer
        .render_page_styled(&loaded, &first_page, 40, &style, &prefixes)
        .await;
    let resized_text = render(&resized);
    assert!(
        resized_text.contains("view:1 read"),
        "resize reuses the cached header callback: {resized_text}"
    );
    assert!(
        resized
            .iter()
            .flat_map(|block| &block.rows)
            .all(|line| line.plain_text().chars().count() <= 40)
    );

    let next_page = vec![record(
        2,
        Entry::Tool(outcome(
            "prior-page-call",
            Status::Succeeded,
            "previous page outcome",
        )),
    )];
    let replaced = viewer
        .render_page_styled(&loaded, &next_page, 80, &style, &prefixes)
        .await;
    let replaced_text = render(&replaced);
    assert!(replaced_text.contains("prior-page-call"));
    assert!(replaced_text.contains("previous page outcome"));
    assert!(
        !replaced_text.contains("one.rs"),
        "PgDn replaces the page instead of accumulating earlier pages: {replaced_text}"
    );

    let returned = viewer
        .render_page_styled(&loaded, &first_page, 80, &style, &prefixes)
        .await;
    let returned_text = render(&returned);
    assert!(
        returned_text.contains("view:2 read"),
        "replacing the page discards the old page's header cache: {returned_text}"
    );

    let fresh_call_page = vec![assistant_record(
        3,
        vec![call("view-second", "read", json!({"path":"two.rs"}))],
    )];
    let fresh = viewer
        .render_page_styled(&loaded, &fresh_call_page, 80, &style, &prefixes)
        .await;
    let fresh_text = render(&fresh);
    assert!(fresh_text.contains("view:3 read"), "{fresh_text}");
}

#[tokio::test]
async fn catchup_discards_summary_headers_after_each_outcome() {
    let loaded = load_counting_tools("catch").await;
    let style = MarkdownStyle::default();
    let prefixes = MessagePrefixes::default();
    let mut state = ToolHistorySummaryState::new();
    let call_page = vec![record(
        1,
        Entry::Assistant(Reply {
            effort: None,
            replay: None,
            text: String::new(),
            calls: vec![call("catch-call", "write", json!({"path":"cap.rs"}))],
            usage: None,
            metadata: None,
        }),
    )];
    let outcome_page = vec![record(
        2,
        Entry::Tool(outcome("catch-call", Status::Succeeded, "Wrote cap.rs.")),
    )];
    state
        .render_page_styled(&loaded, &call_page, 80, &style, &prefixes)
        .await;
    let first = state
        .render_page_styled(&loaded, &outcome_page, 80, &style, &prefixes)
        .await;
    let first_text = first
        .iter()
        .flat_map(|block| block.rows.iter().map(|line| line.plain_text()))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(first_text.contains("catch:1 write"), "{first_text}");

    state
        .render_page_styled(&loaded, &call_page, 80, &style, &prefixes)
        .await;
    let second = state
        .render_page_styled(&loaded, &outcome_page, 80, &style, &prefixes)
        .await;
    let second_text = second
        .iter()
        .flat_map(|block| block.rows.iter().map(|line| line.plain_text()))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        second_text.contains("catch:2 write"),
        "outcome summary does not retain its header callback cache: {second_text}"
    );
}

#[tokio::test]
async fn live_ui_bridge_forwards_group_outcome_interruption_and_commits_once() {
    let loaded = load_counting_tools("live").await;
    let mut core = TerminalCore::new(100, 30);
    let mut bridge = UiBridge::new();
    bridge.sync_host(Some(loaded.clone()), &mut core);

    let read = call("live-read", "read", json!({"path":"src/live.rs"}));
    bridge.on_tool_call(activity("live-read", "read", None, CallState::Accepted));
    assert!(bridge.feed_tool_record(&assistant_record(1, vec![read])));
    bridge.refresh_tool_style(&loaded).await;
    let running = bridge.drain_tool_live_rows_styled(&loaded).await;
    let running_text: Vec<String> = running.iter().map(|line| line.plain_text()).collect();
    assert_eq!(running_text, vec!["live:1 read running"]);

    let repeated = bridge.drain_tool_live_rows_styled(&loaded).await;
    assert_eq!(
        running, repeated,
        "live frame drains reuse the current call's styled rows"
    );

    assert!(bridge.feed_tool_record(&record(
        2,
        Entry::Tool(outcome("live-read", Status::Succeeded, "live body\n")),
    )));
    bridge.refresh_tool_style(&loaded).await;
    let succeeded = bridge.drain_tool_live_rows_styled(&loaded).await;
    let succeeded_text: Vec<String> = succeeded.iter().map(|line| line.plain_text()).collect();
    assert_eq!(succeeded_text, vec!["live:2 read success", "live body"]);

    let shell = call("live-shell", "shell", json!({"command":"cargo test"}));
    bridge.on_tool_call(activity("live-shell", "shell", None, CallState::Accepted));
    assert!(bridge.feed_tool_record(&assistant_record(3, vec![shell])));
    bridge.refresh_tool_style(&loaded).await;
    let two_live = bridge.drain_tool_live_rows_styled(&loaded).await;
    let two_live_text: Vec<String> = two_live.iter().map(|line| line.plain_text()).collect();
    assert_eq!(
        two_live_text,
        vec![
            "⚙ 2 tool calls",
            "live:2 read success",
            "live body",
            "live:3 shell running",
        ]
    );

    let mut cancelled = outcome("live-shell", Status::Cancelled, "cancelled");
    cancelled.children.push(ChildCallRecord::new(
        "live-child",
        "grep",
        "live-shell",
        Status::Failed,
    ));
    assert!(bridge.feed_tool_record(&record(4, Entry::Tool(cancelled))));
    bridge.refresh_tool_style(&loaded).await;
    let interrupted = bridge.drain_tool_live_rows_styled(&loaded).await;
    let interrupted_text: Vec<String> = interrupted.iter().map(|line| line.plain_text()).collect();
    assert_eq!(
        interrupted_text,
        vec![
            "⚙ 2 tool calls",
            "live:2 read success",
            "live body",
            "live:4 shell interrupted",
            "cancelled",
            "  ↳ live-child · grep · error",
        ]
    );

    let committed = bridge
        .on_assistant_text_styled_loaded(&loaded, "visible assistant text")
        .await;
    assert_eq!(committed, interrupted);
    assert!(
        bridge.drain_tool_live_rows_styled(&loaded).await.is_empty(),
        "committed group leaves no live rows to duplicate"
    );
    assert!(
        bridge.on_turn_end_styled_loaded(&loaded).await.is_empty(),
        "turn end does not commit the closed group again"
    );
}
