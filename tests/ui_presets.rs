//! Offline checks for the bundled UI presets (quiet, codex, claude-code).
//!
//! Every preset is loaded by owner name and renders the same tool-group
//! fixtures through the public `tool_group` hook. No provider or network is
//! involved.

use std::sync::Arc;

use serde_json::{Value, json};
use unicode_width::UnicodeWidthStr;

use mote::extensions::assets::BundledSources;
use mote::extensions::host::{self, Loaded};
use mote::terminal::StyledLine;
use mote::terminal::frontend::composer::{ComposerStyle, parse_composer_style};
use mote::terminal::frontend::views::parse_ui_lines;

const PRESETS: [&str; 3] = ["mote.ui.quiet", "mote.ui.codex", "mote.ui.claude-code"];
const THEMES: [&str; 3] = [
    "bundled.theme.default-dark",
    "bundled.theme.default-light",
    "bundled.theme.terminal",
];
const WIDTHS: [usize; 3] = [20, 40, 100];

/// Loads presets as an init.lua that enables each of them, the way a user
/// selects one. Two enabled presets are a conflict.
async fn load_enabling(owners: &[&str]) -> Arc<Loaded> {
    let dir = tempfile::tempdir().expect("temp dir");
    let init = dir.path().join("init.lua");
    let entries: String = owners
        .iter()
        .map(|owner| format!("{{ \"{owner}\" }},\n"))
        .collect();
    std::fs::write(&init, format!("return {{\n{entries}}}\n")).expect("write init.lua");
    let mut wanted: Vec<&str> = THEMES.to_vec();
    wanted.extend_from_slice(owners);
    let specs = BundledSources::embedded_only().specs_for(&wanted);
    Arc::new(
        host::load_with_home(Some(&init), specs, None)
            .await
            .expect("preset fixture load"),
    )
}

async fn load_with(owners: &[&str]) -> Arc<Loaded> {
    let mut wanted: Vec<&str> = THEMES.to_vec();
    wanted.extend_from_slice(owners);
    let specs = BundledSources::embedded_only().specs_for(&wanted);
    Arc::new(
        host::load_with_home(None, specs, None)
            .await
            .expect("preset fixture load"),
    )
}

/// One recorded call in the `tool_group` context shape from
/// `group_context.rs`, with every field present.
fn call(fields: Value) -> Value {
    let mut base = json!({
        "name": "",
        "label": "",
        "server": "",
        "arguments": "",
        "body": "none",
        "status": "success",
        "argument": "",
        "summary": "",
        "nested": false,
        "kind": "generic",
        "path": "",
        "command": "",
        "code": "",
        "output": "",
        "output_line_count": null,
        "output_nonempty_line_count": null,
        "output_total_bytes": 0,
        "output_omitted_bytes": 0,
        "output_recorded_omitted_bytes": 0,
        "output_truncated": false,
        "children_count": 0,
        "children_failed": 0,
        "added": 0,
        "removed": 0,
        "more": 0,
        "diff": [],
        "command_spans": [],
        "code_spans": [],
    });
    let object = base.as_object_mut().expect("base object");
    for (key, value) in fields.as_object().expect("call fields") {
        object.insert(key.clone(), value.clone());
    }
    base
}

fn diff_row(number: u64, sign: &str, text: &str, changed: bool) -> Value {
    let mut span = json!({"text": text, "token": "text.primary"});
    if changed {
        span["changed"] = json!(true);
    }
    json!({"number": number, "sign": sign, "spans": [span]})
}

fn shell_output() -> String {
    (1..=12).map(|step| format!("step {step}\n")).collect()
}

/// The fixture calls, one per scenario, in the order the group shows them.
fn scenarios(expanded: bool) -> Vec<(&'static str, Value)> {
    let mut shell_ok = call(json!({
        "name": "shell", "label": "shell", "kind": "shell", "status": "success",
        "command": "cargo test", "argument": "cargo test", "exit": "exit 0",
        "summary": "exit 0", "body": "text", "output": shell_output(),
    }));
    if expanded {
        shell_ok["detail"] =
            json!([{"spans": [{"text": "detail row alpha", "token": "text.secondary"}]}]);
    }
    vec![
        (
            "read",
            call(json!({
                "name": "read", "label": "read", "kind": "read", "status": "success",
                "path": "src/lib.rs", "argument": "src/lib.rs", "summary": "lib.rs",
                "body": "text", "output": "pub mod a;\npub mod b;\n",
            })),
        ),
        ("shell_ok", shell_ok),
        (
            "shell_fail",
            call(json!({
                "name": "shell", "label": "shell", "kind": "shell", "status": "error",
                "command": "cargo clippy", "argument": "cargo clippy", "exit": "exit 1",
                "summary": "exit 1", "body": "text",
                "output": "error: unused variable\nerror: aborting due to 1 previous error\n",
            })),
        ),
        (
            "edit",
            call(json!({
                "name": "edit", "label": "edit", "kind": "edit", "status": "success",
                "path": "src/x.rs", "argument": "src/x.rs", "summary": "Replaced 1 occurrence",
                "added": 1, "removed": 1, "body": "diff",
                "diff": [diff_row(3, "-", "let a = 1;", false), diff_row(3, "+", "let a = 2;", true)],
            })),
        ),
        (
            "write",
            call(json!({
                "name": "write", "label": "write", "kind": "write", "status": "success",
                "path": "notes/todo.md", "argument": "notes/todo.md", "summary": "todo.md",
                "added": 2, "removed": 0, "body": "diff",
                "diff": [diff_row(1, "+", "# todo", false), diff_row(2, "+", "- ship it", false)],
            })),
        ),
        (
            "unknown",
            call(json!({
                "name": "fetch_weather", "label": "fetch_weather", "kind": "generic",
                "status": "success", "argument": "Oslo", "arguments": "days=2 units=metric",
                "summary": "sunny", "body": "text", "output": "sunny, 12C\n",
            })),
        ),
        (
            "mcp",
            call(json!({
                "name": "mcp__github__search_issues", "label": "search_issues", "server": "github",
                "kind": "mcp", "status": "success", "argument": "repo:mote",
                "arguments": "per_page=5", "summary": "3 issues", "body": "text",
                "output": "#1 first\n#2 second\n#3 third\n",
            })),
        ),
        (
            "running",
            call(json!({
                "name": "shell", "label": "shell", "kind": "shell", "status": "running",
                "command": "cargo build", "argument": "cargo build", "body": "none",
                "elapsed_ms": 1200,
            })),
        ),
        (
            "cancelled_edit",
            call(json!({
                "name": "edit", "label": "edit", "kind": "edit", "status": "interrupted",
                "path": "src/y.rs", "argument": "src/y.rs", "added": 1, "removed": 0,
                "body": "diff", "diff": [diff_row(1, "+", "let b = 2;", false)],
            })),
        ),
        (
            "nested",
            call(json!({
                "name": "codemode", "label": "codemode", "kind": "codemode", "status": "success",
                "code": "await fanout();", "argument": "", "summary": "await fanout();",
                "body": "text", "output": "done\n", "nested": true,
                "children_count": 2, "children_failed": 1,
                "children": [{"name": "read", "status": "success"}, {"name": "shell", "status": "error"}],
            })),
        ),
        (
            "failed_unknown",
            call(json!({
                "name": "fetch_weather", "label": "fetch_weather", "kind": "generic",
                "status": "error", "argument": "Paris", "body": "text",
                "output": "timeout after 30s\n",
            })),
        ),
    ]
}

async fn render(
    loaded: &Loaded,
    width: usize,
    expanded: bool,
    calls: Vec<Value>,
) -> Vec<StyledLine> {
    let component = loaded
        .ui_component("tool_group")
        .expect("tool_group component");
    let value = loaded
        .invoke_ui_component(
            &component,
            vec![json!({
                "width": width,
                "preceded_by_prose": false,
                "expanded": expanded,
                "calls": calls,
            })],
            None,
        )
        .await
        .expect("tool_group render");
    parse_ui_lines(&value).expect("tool_group returns styled lines")
}

fn text_of(lines: &[StyledLine]) -> Vec<String> {
    lines.iter().map(|line| line.plain_text()).collect()
}

fn joined(lines: &[StyledLine]) -> String {
    text_of(lines).join("\n")
}

/// Rows of a view tree: `{ lines = { { spans = ... } | "text" } }`. An empty
/// Lua table arrives as an object, so anything but an array has no rows.
fn tree_rows(tree: &Value) -> Vec<String> {
    let Some(Value::Array(lines)) = tree.get("lines") else {
        return Vec::new();
    };
    lines
        .iter()
        .map(|line| match line {
            Value::String(text) => text.clone(),
            other => other
                .get("spans")
                .and_then(Value::as_array)
                .map(|spans| {
                    spans
                        .iter()
                        .filter_map(|span| span.get("text").and_then(Value::as_str))
                        .collect::<String>()
                })
                .unwrap_or_default(),
        })
        .collect()
}

fn assert_no_diagnostics(loaded: &Loaded, context: &str) {
    let messages: Vec<String> = loaded
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.message.clone())
        .chain(
            loaded
                .live_diagnostics()
                .into_iter()
                .map(|diagnostic| diagnostic.message),
        )
        .collect();
    assert!(
        messages.is_empty(),
        "{context}: host diagnostics {messages:?}"
    );
}

#[tokio::test]
async fn every_preset_loads_by_name_and_owns_the_tool_group() {
    for preset in PRESETS {
        let loaded = load_with(&[preset]).await;
        assert_no_diagnostics(&loaded, preset);
        let component = loaded
            .ui_component("tool_group")
            .unwrap_or_else(|| panic!("{preset}: no tool_group component"));
        assert_eq!(component.owner(), Some(preset), "{preset}");
    }
}

#[tokio::test]
async fn every_preset_fits_each_scenario_at_every_width() {
    for preset in PRESETS {
        let loaded = load_with(&[preset]).await;
        for expanded in [false, true] {
            for width in WIDTHS {
                for (name, fixture) in scenarios(expanded) {
                    let context = format!("{preset} {name} width {width} expanded {expanded}");
                    let lines = render(&loaded, width, expanded, vec![fixture]).await;
                    for text in text_of(&lines) {
                        assert!(
                            text.width() <= width,
                            "{context}: row wider than width: {text:?}"
                        );
                    }
                    assert_no_diagnostics(&loaded, &context);
                }
            }
        }
    }
}

/// Failures are collected across presets and widths, then asserted once, so
/// one run lists every gap.
#[tokio::test]
async fn every_preset_keeps_failures_and_unknown_tools_readable_in_text() {
    let mut problems: Vec<String> = Vec::new();
    for preset in PRESETS {
        let loaded = load_with(&[preset]).await;
        let fixtures = scenarios(false);
        let find = |key: &str| {
            fixtures
                .iter()
                .find(|(name, _)| *name == key)
                .expect("scenario")
                .1
                .clone()
        };
        for width in WIDTHS {
            let failed = joined(&render(&loaded, width, false, vec![find("shell_fail")]).await)
                .to_lowercase();
            if !(failed.contains("exit 1") || failed.contains("failed") || failed.contains("error"))
            {
                problems.push(format!(
                    "{preset} width {width}: shell failure not in text: {failed:?}"
                ));
            }

            let failed_unknown =
                joined(&render(&loaded, width, false, vec![find("failed_unknown")]).await)
                    .to_lowercase();
            if !(failed_unknown.contains("failed")
                || failed_unknown.contains("error")
                || failed_unknown.contains("timeout"))
            {
                problems.push(format!(
                    "{preset} width {width}: unknown failure not in text: {failed_unknown:?}"
                ));
            }

            let unknown =
                text_of(&render(&loaded, width, false, vec![find("unknown")]).await).join(" | ");
            if !unknown.contains("fetch_weather") {
                problems.push(format!(
                    "{preset} width {width}: unknown tool label missing: {unknown:?}"
                ));
            }
            if width >= 40 && !unknown.contains("Oslo") {
                problems.push(format!(
                    "{preset} width {width}: unknown tool argument missing: {unknown:?}"
                ));
            }
        }
    }
    assert!(
        problems.is_empty(),
        "readability gaps:\n{}",
        problems.join("\n")
    );
}

#[tokio::test]
async fn every_preset_never_reads_a_cancelled_edit_as_applied() {
    for preset in PRESETS {
        let loaded = load_with(&[preset]).await;
        let fixtures = scenarios(false);
        let cancelled = fixtures
            .iter()
            .find(|(name, _)| *name == "cancelled_edit")
            .expect("scenario")
            .1
            .clone();
        for width in WIDTHS {
            for expanded in [false, true] {
                let text = joined(&render(&loaded, width, expanded, vec![cancelled.clone()]).await)
                    .to_lowercase();
                assert!(
                    text.contains("cancel")
                        || text.contains("interrupt")
                        || text.contains("not applied"),
                    "{preset} width {width} expanded {expanded}: cancelled edit not marked: {text}"
                );
                for applied in ["edited", "added", "wrote", "updated", "(+", "let b = 2"] {
                    assert!(
                        !text.contains(applied),
                        "{preset} width {width} expanded {expanded}: cancelled edit reads as applied ({applied}): {text}"
                    );
                }
            }
        }
    }
}

#[tokio::test]
async fn codex_and_claude_code_show_everything_when_expanded() {
    for preset in ["mote.ui.codex", "mote.ui.claude-code"] {
        let loaded = load_with(&[preset]).await;
        let fixtures = scenarios(true);
        let shell_ok = fixtures
            .iter()
            .find(|(name, _)| *name == "shell_ok")
            .expect("scenario")
            .1
            .clone();
        let collapsed = joined(&render(&loaded, 100, false, vec![shell_ok.clone()]).await);
        assert!(
            !collapsed.contains("step 6"),
            "{preset}: collapsed shows the middle of the output: {collapsed}"
        );
        assert!(
            collapsed.contains("step 1"),
            "{preset}: collapsed lacks head: {collapsed}"
        );
        // Codex keeps the tail too (exec_cell output_lines); Claude Code shows the head only.
        assert_eq!(
            collapsed.contains("step 12"),
            preset == "mote.ui.codex",
            "{preset}: tail rule: {collapsed}"
        );
        let expanded = joined(&render(&loaded, 100, true, vec![shell_ok]).await);
        for step in 1..=12 {
            assert!(
                expanded.contains(&format!("step {step}")),
                "{preset}: expanded misses step {step}: {expanded}"
            );
        }
        assert!(
            expanded.contains("detail row alpha"),
            "{preset}: expanded misses detail: {expanded}"
        );
        assert!(
            !collapsed.contains("detail row alpha"),
            "{preset}: collapsed shows detail: {collapsed}"
        );
    }
}

/// Thirty output rows of which the context carries only the bounded head
/// (12 rows) and the tail (the last 16 rows), as group_context.rs sends them.
/// Every "+N" must come from the exact total, not from the carried rows.
#[tokio::test]
async fn cut_counts_come_from_the_exact_output_total() {
    let head: Vec<String> = (1..=12).map(|step| format!("step {step}")).collect();
    let tail: Vec<String> = (15..=30).map(|step| format!("step {step}")).collect();
    let shell = call(json!({
        "name": "shell", "label": "shell", "kind": "shell", "status": "success",
        "command": "seq 30", "argument": "seq 30", "exit": "exit 0",
        "summary": "exit 0", "body": "text", "output_truncated": true,
        "output_lines": 30, "output": head.join("\n"), "output_tail": tail,
    }));
    for preset in ["mote.ui.codex", "mote.ui.claude-code"] {
        let loaded = load_with(&[preset]).await;
        let collapsed = text_of(&render(&loaded, 100, false, vec![shell.clone()]).await).join("\n");
        let expected = if preset == "mote.ui.codex" {
            "… +20 lines"
        } else {
            "… +27 lines (ctrl+o to expand)"
        };
        assert!(
            collapsed.contains(expected),
            "{preset} cut count: {collapsed}"
        );
        assert_eq!(
            collapsed.contains("step 30"),
            preset == "mote.ui.codex",
            "{preset} tail rule: {collapsed}"
        );
    }
}

/// A failed shell call with no exit code reads `Error` and then its output.
#[tokio::test]
async fn claude_code_failed_shell_without_exit_code_reads_error_then_output() {
    let loaded = load_with(&["mote.ui.claude-code"]).await;
    let failed = call(json!({
        "name": "shell", "label": "shell", "kind": "shell", "status": "error",
        "command": "make", "argument": "make", "summary": "", "body": "text",
        "output": "make: *** no rule\n",
    }));
    let rows = text_of(&render(&loaded, 100, false, vec![failed]).await);
    assert_eq!(rows[1], "  ⎿  Error", "{rows:?}");
    assert_eq!(rows[2], "     make: *** no rule", "{rows:?}");
}

#[tokio::test]
async fn enabling_two_presets_reports_a_diagnostic_and_runs_neither() {
    let loaded = load_enabling(&["mote.ui.codex", "mote.ui.claude-code"]).await;
    let messages: Vec<String> = loaded
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.message.clone())
        .collect();
    assert!(
        messages
            .iter()
            .any(|message| message.contains("several UI presets are enabled")),
        "two presets gave no conflict diagnostic: {messages:?}"
    );
    assert!(
        loaded.ui_component("tool_group").is_none(),
        "a preset ran despite the conflict"
    );
    assert!(
        loaded.ui_component("messages").is_none(),
        "a preset ran despite the conflict"
    );
    assert!(
        loaded.ui_component("composer").is_none(),
        "a preset ran despite the conflict"
    );
}

#[tokio::test]
async fn codex_group_rows_at_width_100() {
    let loaded = load_with(&["mote.ui.codex"]).await;
    let rows = text_of(
        &render(
            &loaded,
            100,
            false,
            scenarios(false)
                .into_iter()
                .map(|(_, fixture)| fixture)
                .collect(),
        )
        .await,
    );
    assert_eq!(rows, EXPECTED_CODEX_100, "codex rows at width 100");
}

#[tokio::test]
async fn claude_code_group_rows_at_width_100() {
    let loaded = load_with(&["mote.ui.claude-code"]).await;
    let rows = text_of(
        &render(
            &loaded,
            100,
            false,
            scenarios(false)
                .into_iter()
                .map(|(_, fixture)| fixture)
                .collect(),
        )
        .await,
    );
    assert_eq!(rows, EXPECTED_CLAUDE_100, "claude-code rows at width 100");
}

/// Marker, activity, queue and composer shapes for the two new presets.
#[tokio::test]
async fn codex_and_claude_code_markers_activity_and_composer_match_their_look() {
    // (preset, user marker, assistant marker, active row, queued row, prompt, border)
    let cases = [
        (
            "mote.ui.codex",
            "› ",
            "• ",
            "• Working (3s • esc to interrupt)",
            "↳ run the tests",
            "›",
            false,
        ),
        (
            "mote.ui.claude-code",
            "> ",
            "⏺ ",
            "✻ Working… (3s · esc to interrupt)",
            "  ⎿  Queued: run the tests",
            ">",
            true,
        ),
    ];
    for (preset, user, assistant, active, queued, prompt, border) in cases {
        let loaded = load_with(&[preset]).await;
        let view = |id: &str, data: Value| {
            let loaded = loaded.clone();
            let id = id.to_string();
            async move {
                let snapshot = loaded
                    .refresh_view(preset, &id, vec![json!({"width": 80, "height": 24, "theme": "dark", "focused": false, "owner": preset, "view": id, "data": data})], None)
                    .await
                    .expect("view render");
                tree_rows(&snapshot.tree).join("\n")
            }
        };
        let spinner = view("spinner", json!({"active": true, "label": "Working", "frame": 0, "step": 0, "attempt": 1, "elapsed_ms": 3000})).await;
        assert_eq!(spinner, active, "{preset} spinner");
        let idle = view("spinner", json!({"active": false})).await;
        assert_eq!(idle, "", "{preset} idle spinner renders no rows");
        let queue = view("queue", json!({"pending_input": ["run the tests"]})).await;
        assert_eq!(queue, queued, "{preset} queue");

        let messages = |role: &str| {
            let loaded = loaded.clone();
            let role = role.to_string();
            async move {
                let component = loaded.ui_component("messages").expect("messages component");
                let value = loaded
                    .invoke_ui_component(&component, vec![json!({"role": role})], None)
                    .await
                    .expect("messages render");
                parse_ui_lines(&value).expect("message lines")
            }
        };
        let user_lines = messages("user").await;
        assert_eq!(
            user_lines.last().map(|line| line.plain_text()).as_deref(),
            Some(user),
            "{preset} user marker"
        );
        assert!(
            user_lines.iter().all(|line| line.background.is_some()),
            "{preset} user band is shaded"
        );
        let assistant_lines = messages("assistant").await;
        assert_eq!(
            assistant_lines
                .last()
                .map(|line| line.plain_text())
                .as_deref(),
            Some(assistant),
            "{preset} assistant marker"
        );

        let component = loaded.ui_component("composer").expect("composer component");
        let value = loaded
            .invoke_ui_component(&component, vec![json!({"surface": "composer"})], None)
            .await
            .expect("composer render");
        let ComposerStyle::Structured(style) =
            parse_composer_style(&value).expect("composer style")
        else {
            panic!("{preset}: composer did not parse as structured style");
        };
        assert_eq!(style.prompt, prompt, "{preset} composer prompt");
        assert_eq!(style.border, border, "{preset} composer border");
    }
}

const EXPECTED_CODEX_100: &[&str] = &[
    "• Explored",
    "  └ Read src/lib.rs",
    "",
    "• Ran cargo test",
    "  └ step 1",
    "    step 2",
    "    step 3",
    "    step 4",
    "    step 5",
    "    … +2 lines",
    "    step 8",
    "    step 9",
    "    step 10",
    "    step 11",
    "    step 12",
    "",
    "• Exited (status 1) cargo clippy",
    "  └ error: unused variable",
    "    error: aborting due to 1 previous error",
    "",
    "• Edited src/x.rs (+1 -1)",
    "    3 - let a = 1;",
    "    3 + let a = 2;",
    "",
    "• Wrote notes/todo.md (+2 -0)",
    "    1 + # todo",
    "    2 + - ship it",
    "",
    "• Called fetch_weather(Oslo days=2 units=metric)",
    "  └ sunny, 12C",
    "",
    "• Called github.search_issues(repo:mote per_page=5)",
    "  └ #1 first",
    "    #2 second",
    "    #3 third",
    "",
    "• Running cargo build",
    "",
    "• Cancelled edit src/y.rs",
    "  └ not applied",
    "",
    "• Ran await fanout();",
    "  └ done",
    "    2 nested calls, 1 failed",
    "    └ read",
    "    └ shell · failed",
    "",
    "• Call failed fetch_weather(Paris)",
    "  └ timeout after 30s",
];
const EXPECTED_CLAUDE_100: &[&str] = &[
    "⏺ Read(src/lib.rs)",
    "  ⎿  Read 2 lines",
    "",
    "⏺ Bash(cargo test)",
    "  ⎿  step 1",
    "     step 2",
    "     step 3",
    "     … +9 lines (ctrl+o to expand)",
    "",
    "⏺ Bash(cargo clippy)",
    "  ⎿  Error: exit 1",
    "     error: unused variable",
    "     error: aborting due to 1 previous error",
    "",
    "⏺ Update(src/x.rs)",
    "  ⎿  Added 1 line, removed 1 line",
    "     3 - let a = 1;",
    "     3 + let a = 2;",
    "",
    "⏺ Write(notes/todo.md)",
    "  ⎿  Wrote 2 lines to notes/todo.md",
    "     1 + # todo",
    "     2 + - ship it",
    "",
    "⏺ fetch_weather(Oslo, days=2 units=metric)",
    "  ⎿  sunny, 12C",
    "",
    "⏺ github - search_issues (MCP)(repo:mote, per_page=5)",
    "  ⎿  #1 first",
    "     #2 second",
    "     #3 third",
    "",
    "⏺ Bash(cargo build)",
    "  ⎿  Running…",
    "",
    "⏺ Update(src/y.rs)",
    "  ⎿  Cancelled; not applied",
    "",
    "⏺ Code(await fanout();)",
    "  ⎿  done",
    "     2 nested calls, 1 failed",
    "     ↳ read",
    "     ↳ shell · failed",
    "",
    "⏺ fetch_weather(Paris)",
    "  ⎿  Error: failed",
    "     timeout after 30s",
];

/// Status context as Rust passes it to a `status` handler, at `width`.
fn footer_context(width: usize, fields: Value) -> Value {
    let mut ctx = json!({
        "surface": "status", "width": width, "height": 1,
        "theme": "bundled.theme.default-dark", "active": false, "phase": "idle",
        "step": 0, "attempt": 1, "status_widgets": true,
        "queued_count": 0, "cwd": "/work/mote", "model": "gpt-5",
        "effort": "medium", "effort_effective": "medium",
        "context_window": 1000, "context_used": 250,
    });
    for (key, value) in fields.as_object().expect("footer fields") {
        ctx[key] = value.clone();
    }
    ctx
}

/// Footer rows that the preset's `status` hook returns for `ctx`.
async fn footer_rows(loaded: &Loaded, ctx: Value) -> Vec<StyledLine> {
    let component = loaded
        .ui_component("status")
        .expect("preset registers a status footer");
    let value = loaded
        .invoke_ui_component(&component, vec![ctx], None)
        .await
        .expect("status footer render");
    parse_ui_lines(&value).expect("status footer returns styled lines")
}

async fn assert_footer_fits_and_starts_with_model(owner: &str, expected_full: &str) {
    let loaded = load_enabling(&[owner]).await;
    for width in WIDTHS {
        let rows = footer_rows(&loaded, footer_context(width, json!({}))).await;
        assert_eq!(rows.len(), 1, "{owner} footer is one line at width {width}");
        let text = rows[0].plain_text();
        assert!(
            UnicodeWidthStr::width(text.as_str()) <= width,
            "{owner} footer fits width {width}: {text:?}"
        );
        assert!(
            text.starts_with("gpt-5 medium"),
            "{owner} at {width}: {text:?}"
        );
        if width == 100 {
            assert_eq!(text, expected_full, "{owner} at width 100");
        }
    }
}

#[tokio::test]
async fn codex_footer_shows_model_effort_directory_and_context_left() {
    assert_footer_fits_and_starts_with_model(
        "mote.ui.codex",
        "gpt-5 medium · /work/mote · 75% context left",
    )
    .await;
}

#[tokio::test]
async fn claude_code_footer_is_one_quiet_line_with_the_same_fields() {
    assert_footer_fits_and_starts_with_model(
        "mote.ui.claude-code",
        "gpt-5 medium · /work/mote · 75% context left",
    )
    .await;
}

#[tokio::test]
async fn footers_show_nothing_for_unknown_values() {
    for owner in ["mote.ui.codex", "mote.ui.claude-code"] {
        let loaded = load_enabling(&[owner]).await;
        let empty = footer_rows(
            &loaded,
            footer_context(
                100,
                json!({
                    "model": "", "effort": null, "effort_effective": null,
                    "cwd": null, "context_window": null, "context_used": null,
                }),
            ),
        )
        .await;
        assert!(
            empty.is_empty(),
            "{owner} shows no footer for unknown values: {empty:?}"
        );

        let partial = footer_rows(
            &loaded,
            footer_context(
                100,
                json!({
                    "effort": null, "effort_effective": null, "cwd": "",
                    "context_window": 0, "context_used": 0,
                }),
            ),
        )
        .await;
        assert_eq!(
            text_of(&partial),
            vec!["gpt-5".to_string()],
            "{owner} keeps only known values"
        );
    }
}
