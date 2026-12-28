//! Offline checks for the bundled quiet `tool_group` preset.

use crate::presets;
use std::sync::Arc;

use serde_json::{Value, json};

use mote::contracts::{Call, CallActivity, CallState, Entry, Outcome, Pos, Record, Reply, Status};
use mote::extensions::assets::BundledSources;
use mote::extensions::host::Loaded;
use mote::terminal::frontend::styled::tokens;
use mote::terminal::frontend::views::ToolGroupTracker;

const UI_OWNERS: [&str; 3] = [
    "bundled.theme.default-dark",
    "bundled.theme.default-light",
    "bundled.theme.terminal",
];

async fn load_preset() -> Arc<Loaded> {
    let specs = BundledSources::embedded_only().specs_for(&UI_OWNERS);
    Arc::new(
        presets::load(specs, Some("quiet"))
            .await
            .expect("quiet tools fixture load"),
    )
}

async fn load_previews() -> Arc<Loaded> {
    let specs = BundledSources::embedded_only().specs_for(&UI_OWNERS);
    Arc::new(
        presets::load_with(specs, Some("quiet"), presets::COMMAND_PREVIEWS)
            .await
            .expect("quiet tools fixture load"),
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

fn activity(id: &str, name: &str) -> CallActivity {
    CallActivity {
        id: id.into(),
        name: name.into(),
        parent: None,
        state: CallState::Accepted,
        preview: None,
        outcome: None,
    }
}

fn assistant(calls: Vec<Call>) -> Record {
    record(
        1,
        Entry::Assistant(Reply {
            thinking: String::new(),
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

async fn grouped_rows(
    loaded: &Loaded,
    width: usize,
    calls: Vec<Call>,
    outcomes: Vec<Outcome>,
) -> Vec<String> {
    let mut tracker = ToolGroupTracker::new(width);
    for item in &calls {
        tracker.on_call(activity(&item.id, &item.name));
    }
    assert!(tracker.feed_record(&assistant(calls.clone())));
    for (index, item) in outcomes.iter().enumerate() {
        assert!(tracker.feed_record(&record((index + 2) as Pos, Entry::Tool(item.clone()))));
    }
    tracker
        .drain_live_rows_styled(loaded)
        .await
        .iter()
        .map(|line| line.plain_text())
        .collect()
}

#[tokio::test]
async fn bundled_group_uses_compact_icon_rows_and_standalone_file_diffs() {
    let loaded = load_preset().await;
    let read = call("read-1", "read", json!({"path": "src/lib.rs"}));
    let edit = call(
        "edit-1",
        "edit",
        json!({"path": "src/lib.rs", "old": "alpha\nalpha\n", "new": "beta\nalpha\n"}),
    );
    let shell = call("shell-1", "shell", json!({"command": "echo ok"}));
    let rows = grouped_rows(
        &loaded,
        100,
        vec![read, edit, shell],
        vec![
            outcome("read-1", Status::Succeeded, "one\ntwo\n"),
            outcome(
                "edit-1",
                Status::Succeeded,
                "Replaced 1 occurrence in src/lib.rs.",
            ),
            outcome("shell-1", Status::Succeeded, "ok\nexit status: 0"),
        ],
    )
    .await;
    assert_eq!(rows[0], "▸ \u{f0219} read", "{rows:?}");
    assert!(
        rows.iter()
            .any(|row| row.contains("edit") && row.contains("src/lib.rs"))
    );
    assert!(
        rows.iter()
            .any(|row| row.contains("+1") && row.contains("-1"))
    );
    assert!(rows.iter().any(|row| row.contains("alpha")));
    assert!(rows.iter().any(|row| row.contains("beta")));
    assert_eq!(rows.last().unwrap(), "▸ \u{e795} shell", "{rows:?}");
}

/// Commands and Code Mode join the reads around them. One row says how many
/// calls there were; what they were about needs a row for each tool.
#[tokio::test]
async fn a_run_of_routine_calls_is_one_row_until_it_does_not_fit() {
    let loaded = load_preset().await;
    let read =
        |path: &str| json!({ "name": "read", "kind": "read", "status": "success", "path": path });
    let calls = json!([
        read("src/alpha.rs"),
        { "name": "shell", "kind": "shell", "status": "success", "command": "cargo test --locked --lib frontend",
          "output": "one\ntwo", "elapsed_ms": 2200 },
        read("src/beta.rs"),
        { "name": "codemode", "kind": "codemode", "status": "success", "code": "return 1", "output": "1" },
        read("src/gamma.rs"),
    ]);
    assert_eq!(
        plain(&render_group(&loaded, 80, calls.clone()).await),
        ["▸ \u{f0219} read 3 · \u{e795} shell · \u{f031e} codemode · 2.2s"]
    );
    assert_eq!(
        plain(&render_group(&loaded, 32, calls).await),
        [
            "▸ \u{f0219} read 3 · alpha.rs, +2",
            "  \u{e795} shell 1 · cargo test…  2.2s",
            "  \u{f031e} codemode 1 · return 1",
        ],
        "a command too long for its row is cut, not counted"
    );

    // A call that runs is told where it fits, and never opens the row.
    let calls = json!([
        read("src/alpha.rs"),
        { "name": "shell", "kind": "shell", "status": "running", "command": "cargo test" },
    ]);
    assert_eq!(
        plain(&render_group(&loaded, 40, calls.clone()).await),
        ["▸ \u{f0219} read · \u{e795} shell · 1 running"]
    );
    assert_eq!(
        plain(&render_group(&loaded, 24, calls).await),
        ["▸ \u{f0219} read · \u{e795} shell"]
    );
}

#[tokio::test]
async fn bundled_group_reports_failure_and_optional_elapsed() {
    let loaded = load_preset().await;
    let failed = call("read-1", "read", json!({"path": "missing.txt"}));
    let timed = call("read-2", "read", json!({"path": "src/lib.rs"}));
    let mut tracker = ToolGroupTracker::new(80);
    for item in [&failed, &timed] {
        tracker.on_call(activity(&item.id, &item.name));
    }
    assert!(tracker.feed_record(&assistant(vec![failed.clone(), timed.clone()])));
    assert!(tracker.feed_record(&record(
        2,
        Entry::Tool(outcome("read-1", Status::Failed, "not found: missing.txt")),
    )));
    let timed_outcome = outcome("read-2", Status::Succeeded, "body\n");
    assert!(tracker.feed_record(&record(3, Entry::Tool(timed_outcome))));
    let rows = tracker.drain_live_rows_styled(&loaded).await;
    let texts: Vec<String> = rows.iter().map(|line| line.plain_text()).collect();
    assert!(
        texts.iter().any(|row| row.contains("1 failed")),
        "group header counts the failure: {texts:?}"
    );
    assert!(
        texts
            .iter()
            .any(|row| row.contains("not found: missing.txt"))
    );
    assert!(texts.iter().any(|row| row.contains("missing.txt")));

    let mut narrow = ToolGroupTracker::new(8);
    narrow.on_call(activity("narrow-read", "read"));
    assert!(narrow.feed_record(&assistant(vec![call(
        "narrow-read",
        "read",
        json!({"path": "src/lib.rs"})
    )])));
    let narrow_rows: Vec<String> = narrow
        .drain_live_rows_styled(&loaded)
        .await
        .iter()
        .map(|line| line.plain_text())
        .collect();
    assert!(
        narrow_rows
            .iter()
            .all(|row| mote::terminal::display_width(row) <= 8)
    );
}

#[tokio::test]
async fn bundled_group_uses_semantic_tool_and_diff_tokens() {
    let loaded = load_preset().await;
    let edit = call(
        "edit-1",
        "edit",
        json!({"path": "src/lib.rs", "old": "old\n", "new": "new\n"}),
    );
    let mut tracker = ToolGroupTracker::new(100);
    tracker.on_call(activity("edit-1", "edit"));
    assert!(tracker.feed_record(&assistant(vec![edit])));
    assert!(tracker.feed_record(&record(
        2,
        Entry::Tool(outcome("edit-1", Status::Succeeded, "ok")),
    )));
    let rows = tracker.drain_live_rows_styled(&loaded).await;
    let header = rows
        .iter()
        .find(|line| line.plain_text().contains("edit"))
        .unwrap();
    assert!(
        header
            .spans
            .iter()
            .any(|span| span.token.as_str() == "tool.edit")
    );
    assert!(rows.iter().any(|line| line.spans.iter().any(|span| {
        span.background.as_ref().is_some_and(|token| {
            token.as_str() == tokens::DIFF_ADDED_BACKGROUND
                || token.as_str() == "diff.addedBackground"
        })
    })));
    assert!(rows.iter().any(|line| line.spans.iter().any(|span| {
        span.background.as_ref().is_some_and(|token| {
            token.as_str() == tokens::DIFF_REMOVED_BACKGROUND
                || token.as_str() == "diff.removedBackground"
        })
    })));
}

#[tokio::test]
async fn bundled_group_honors_optional_elapsed_when_it_fits() {
    let loaded = load_preset().await;
    let component = loaded
        .ui_component("tool_group")
        .expect("bundled tool_group");
    let context = json!({
        "width": 80,
        "calls": [{
            "name": "read",
            "status": "success",
            "kind": "read",
            "path": "src/lib.rs",
            "argument": "src/lib.rs",
            "summary": "src/lib.rs",
            "nested": false,
            "elapsed_ms": 500
        }]
    });
    let timed = loaded
        .invoke_ui_component(&component, vec![context.clone()], None)
        .await
        .expect("timed tool_group render");
    assert!(timed.to_string().contains("500ms"));

    let mut zero_context = context.clone();
    zero_context["calls"][0]["elapsed_ms"] = json!(0);
    let zero = loaded
        .invoke_ui_component(&component, vec![zero_context], None)
        .await
        .expect("zero elapsed tool_group render");
    assert!(!zero.to_string().contains("ms"), "{}", zero);
    assert!(!zero.to_string().contains("0.0s"), "{}", zero);

    let mut long_context = context.clone();
    long_context["calls"][0]["elapsed_ms"] = json!(1500);
    let longer = loaded
        .invoke_ui_component(&component, vec![long_context], None)
        .await
        .expect("long elapsed tool_group render");
    assert!(longer.to_string().contains("1.5s"));

    let untimed = json!({
        "width": 80,
        "calls": [{
            "name": "read",
            "status": "success",
            "kind": "read",
            "path": "src/lib.rs",
            "argument": "src/lib.rs",
            "summary": "src/lib.rs",
            "nested": false
        }]
    });
    let plain = loaded
        .invoke_ui_component(&component, vec![untimed], None)
        .await
        .expect("untimed tool_group render");
    assert!(!plain.to_string().contains("0.0s"));
}

async fn render_group(loaded: &Loaded, width: usize, calls: Value) -> Value {
    let component = loaded
        .ui_component("tool_group")
        .expect("bundled tool_group");
    loaded
        .invoke_ui_component(
            &component,
            vec![json!({"width": width, "calls": calls})],
            None,
        )
        .await
        .expect("tool_group render")
}

#[tokio::test]
async fn bundled_group_counts_nested_calls_and_leaves_paths_out() {
    let loaded = load_preset().await;
    let read = render_group(
        &loaded,
        80,
        json!([{
            "name": "read",
            "status": "success",
            "kind": "read",
            "path": "work/README.md",
            "argument": "work/README.md",
            "summary": "README.md",
            "nested": false
        }]),
    )
    .await;
    let read_text = read.to_string();
    assert!(!read_text.contains("README.md"), "{read_text}");
    assert!(read_text.contains("tool.read"), "{read_text}");

    let codemode = render_group(
        &loaded,
        80,
        json!([{
            "name": "codemode",
            "status": "success",
            "kind": "codemode",
            "argument": "const x = 1;",
            "summary": "const x = 1;",
            "code": "const x = 1;",
            "output": "ok",
            "nested": true,
            "children_count": 2,
            "children_failed": 1
        }]),
    )
    .await;
    let code_text = codemode.to_string();
    assert!(code_text.contains("2 children"), "{code_text}");
    assert!(code_text.contains("1 nested failed"), "{code_text}");
    assert!(code_text.contains("tool.codemode"), "{code_text}");
}

#[tokio::test]
async fn bundled_group_marks_non_success_states_and_keeps_interrupted_writes_unapplied() {
    let loaded = load_preset().await;
    for (status, label) in [
        ("running", "running"),
        ("interrupted", "interrupted"),
        ("unresolved", "unresolved"),
        ("pending", "pending"),
        ("skipped", "skipped"),
        ("mystery", "unknown"),
    ] {
        let value = render_group(
            &loaded,
            80,
            json!([{
                "name": "read",
                "status": status,
                "kind": "read",
                "path": "src/lib.rs",
                "argument": "src/lib.rs",
                "summary": "src/lib.rs",
                "nested": false
            }]),
        )
        .await;
        let text = value.to_string();
        assert!(text.contains(label), "{status}: {text}");
        assert!(text.contains("\"token\":\"warning\""), "{status}: {text}");
        assert!(
            !text.contains("\"token\":\"tool.read\""),
            "{status}: {text}"
        );
    }

    let interrupted = render_group(
        &loaded,
        80,
        json!([{
            "name": "write",
            "status": "interrupted",
            "kind": "write",
            "path": "out/draft.txt",
            "argument": "out/draft.txt",
            "summary": "draft.txt",
            "nested": false,
            "added": 1,
            "removed": 0,
            "diff": [{
                "number": 1,
                "sign": "+",
                "spans": [{"text": "unapplied", "token": "text.primary"}]
            }]
        }]),
    )
    .await;
    let text = interrupted.to_string();
    assert!(text.contains("interrupted"), "{text}");
    assert!(text.contains("warning"), "{text}");
    assert!(!text.contains("unapplied"), "{text}");
    assert!(!text.contains("diff.addedBackground"), "{text}");
}

#[tokio::test]
async fn bundled_group_styles_skill_reads_and_hides_successful_todos() {
    let loaded = load_preset().await;
    let skill = call(
        "skill-1",
        "read",
        json!({"path": "/home/me/skills/quiet-transcript/SKILL.md"}),
    );
    let done = call("todo-1", "todo", json!({"todos": []}));
    let rows = grouped_rows(
        &loaded,
        40,
        vec![skill, done],
        vec![
            outcome("skill-1", Status::Succeeded, "skill body"),
            outcome("todo-1", Status::Succeeded, "updated"),
        ],
    )
    .await;
    assert!(
        rows.iter()
            .any(|row| row.contains('\u{f00ba}') && row.contains("quiet-transcript")),
        "{rows:?}"
    );
    assert!(rows.iter().all(|row| !row.contains("todo")), "{rows:?}");

    let only_done = call("todo-only", "todo", json!({"todos": []}));
    let hidden = grouped_rows(
        &loaded,
        80,
        vec![only_done],
        vec![outcome("todo-only", Status::Succeeded, "updated")],
    )
    .await;
    assert!(hidden.iter().all(|row| !row.contains("todo")), "{hidden:?}");

    let failed = call("todo-2", "todo", json!({"todos": []}));
    let failed_rows = grouped_rows(
        &loaded,
        80,
        vec![failed],
        vec![outcome("todo-2", Status::Failed, "todo failed")],
    )
    .await;
    assert!(
        failed_rows
            .iter()
            .any(|row| row.contains("todo") && row.contains('\u{f0156}')),
        "{failed_rows:?}"
    );
}

#[tokio::test]
async fn bundled_group_renders_bounded_highlighted_shell_continuations_at_40_cols() {
    let loaded = load_previews().await;
    let shell = call(
        "shell-1",
        "shell",
        json!({"command": "echo first\necho second\necho third\necho fourth"}),
    );
    let rows = grouped_rows(
        &loaded,
        40,
        vec![shell],
        vec![outcome("shell-1", Status::Succeeded, "final output\n")],
    )
    .await;
    assert!(
        rows.iter()
            .all(|row| mote::terminal::display_width(row) <= 40),
        "{rows:?}"
    );
    assert!(
        rows.iter().any(|row| row.contains("echo first")),
        "{rows:?}"
    );
    assert_eq!(
        rows.iter()
            .filter(|row| row.contains("echo second"))
            .count(),
        1,
        "{rows:?}"
    );
    assert!(
        rows.iter()
            .any(|row| row.starts_with("│ ") && row.contains("echo second") && row.contains('…')),
        "{rows:?}"
    );
    assert!(
        rows.iter()
            .all(|row| !row.contains("echo third") && !row.contains("echo fourth")),
        "{rows:?}"
    );
    assert_eq!(
        rows.iter().filter(|row| row.starts_with("╰ ")).count(),
        1,
        "{rows:?}"
    );
    assert!(
        rows.iter()
            .any(|row| row.starts_with("╰ ") && row.contains("final output")),
        "{rows:?}"
    );

    let styled = render_group(
        &loaded,
        40,
        json!([{
            "name": "shell",
            "status": "success",
            "kind": "shell",
            "command_spans": [
                {"text": "echo first\n", "token": "text.primary"},
                {"text": "echo second", "token": "syntax.keyword"}
            ],
            "summary": "echo first\necho second",
            "output": "final output\n",
            "nested": false
        }]),
    )
    .await;
    let text = styled.to_string();
    assert!(text.contains("syntax.keyword"), "{text}");
    assert!(text.contains("echo second"), "{text}");
    assert!(text.contains("final output"), "{text}");
}

fn plain(lines: &Value) -> Vec<String> {
    let text = |line: &Value| {
        let spans = line["spans"].as_array().unwrap().iter();
        spans.map(|span| span["text"].as_str().unwrap()).collect()
    };
    lines.as_array().unwrap().iter().map(text).collect()
}

/// What a preview leaves out, and which row closes its rail.
#[tokio::test]
async fn previews_say_what_they_leave_out_and_close_on_the_last_row() {
    let loaded = load_previews().await;
    let shell = |command: &str, output: Value| {
        let mut call = json!({
            "name": "shell", "label": "shell", "kind": "shell", "status": "success",
            "command_spans": [{ "text": command, "token": "text.secondary" }],
        });
        for (key, value) in output.as_object().unwrap() {
            call[key] = value.clone();
        }
        call
    };
    let edit = |rows: usize, more: usize| {
        let row = |number| json!({ "number": number, "sign": "+", "spans": [{ "text": "x" }] });
        json!({
            "name": "edit", "label": "edit", "kind": "edit", "status": "success", "path": "a.rs",
            "diff": (1..=rows).map(row).collect::<Vec<_>>(), "more": more, "added": rows + more,
        })
    };
    for (call, wanted) in [
        // The rest of a command stays open for the output below it.
        (
            shell("one\n\ttwo\nthree", json!({ "output": "ok" })),
            &["│   two …", "╰ ok"][..],
        ),
        (shell("one\ntwo", json!({ "output": "" })), &["│ two"]),
        // The end of the output, with colours and tabs taken out.
        (
            shell(
                "run",
                json!({ "output": "a\nb\nc\nd\n\u{1b}[31me\u{1b}[0m\n\tf\n\n" }),
            ),
            &["│ … 1 earlier lines", "│ b", "│ c", "│ d", "│ e", "╰   f"],
        ),
        // The tool kept the start. Lines and bytes are counted apart.
        (
            shell(
                "run",
                json!({
                    "output": "a\nb", "output_truncated": true, "output_line_count": 70_000,
                    "output_omitted_bytes": 80_000, "output_recorded_omitted_bytes": 90_000,
                }),
            ),
            &[
                "│ a",
                "│ b",
                "╰ … +69998 more lines · +80000 more bytes · 90000 bytes omitted by tool",
            ],
        ),
        (
            shell("run", json!({ "output": "", "output_truncated": true })),
            &["╰ … output truncated"],
        ),
        (edit(2, 0), &["│ 1 + x", "╰ 2 + x"]),
        (edit(1, 7), &["│ 1 + x", "╰ … +7 more lines"]),
        (edit(9, 0), &["╰ … +1 more lines"]),
    ] {
        let rows = plain(&render_group(&loaded, 100, json!([call.clone()])).await);
        assert!(
            rows[1..].ends_with(&wanted.iter().map(|row| row.to_string()).collect::<Vec<_>>()),
            "{rows:#?}"
        );
    }
}

/// The rail is measured before the text is cut, so no row is too wide.
#[tokio::test]
async fn previews_fit_at_every_width() {
    let loaded = load_previews().await;
    let wide = "界界界 a wide row\nand 界";
    let calls = [
        json!({ "name": "shell", "label": "shell", "kind": "shell", "status": "success", "command": wide, "output": wide }),
        json!({ "name": "codemode", "label": "codemode", "kind": "codemode", "status": "error", "code": wide, "output": wide }),
        json!({ "name": "write", "label": "write", "kind": "write", "status": "success", "path": "a/界/b.txt", "code": wide }),
        json!({ "name": "edit", "label": "edit", "kind": "edit", "status": "error", "path": "a.rs", "output": wide }),
    ];
    for call in calls {
        for width in 2..40 {
            for row in plain(&render_group(&loaded, width, json!([call.clone()])).await) {
                let used = 1 + mote::terminal::frontend::styled::display_width(&row);
                assert!(used <= width, "{used} of {width} columns: {row:?}");
            }
        }
    }
}
