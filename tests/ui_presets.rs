//! Offline checks for the bundled UI presets (quiet, codex, claude-code).
//!
//! Every preset is loaded by owner name and renders the same tool-group
//! fixtures through the public `tool_group` hook. No provider or network is
//! involved.

use mote::headless::PreparedRoute;
use std::sync::Arc;

use serde_json::{Value, json};
use unicode_width::UnicodeWidthStr;

#[path = "support/presets.rs"]
mod presets;

use mote::extensions::assets::BundledSources;
use mote::extensions::host::Loaded;
use mote::terminal::StyledLine;
use mote::terminal::frontend::composer::{ComposerStyle, parse_composer_style};
use mote::terminal::frontend::views::parse_ui_lines;

const PRESETS: [&str; 3] = ["quiet", "codex", "claude-code"];
const THEMES: [&str; 3] = [
    "bundled.theme.default-dark",
    "bundled.theme.default-light",
    "bundled.theme.terminal",
];
const WIDTHS: [usize; 3] = [20, 40, 100];

/// Loads the presets plugin on `preset`, through an init.lua as a user does.
async fn load_with(preset: &str) -> Arc<Loaded> {
    let specs = BundledSources::embedded_only().specs_for(&THEMES);
    Arc::new(
        presets::load(specs, Some(preset))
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
async fn every_preset_loads_by_name_and_leaves_tool_calls_to_the_plugin() {
    for preset in PRESETS {
        let loaded = load_with(preset).await;
        assert_no_diagnostics(&loaded, preset);
        let component = loaded
            .ui_component("tool_group")
            .unwrap_or_else(|| panic!("{preset}: no tool_group component"));
        assert_eq!(component.owner(), Some("mote.tools"), "{preset}");
    }
}

#[tokio::test]
async fn every_preset_fits_each_scenario_at_every_width() {
    for preset in PRESETS {
        let loaded = load_with(preset).await;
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
        let loaded = load_with(preset).await;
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
        let loaded = load_with(preset).await;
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
    for preset in ["codex", "claude-code"] {
        let loaded = load_with(preset).await;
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
            preset == "codex",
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
    for preset in ["codex", "claude-code"] {
        let loaded = load_with(preset).await;
        let collapsed = text_of(&render(&loaded, 100, false, vec![shell.clone()]).await).join("\n");
        let expected = if preset == "codex" {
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
            preset == "codex",
            "{preset} tail rule: {collapsed}"
        );
    }
}

/// A failed shell call with no exit code reads `Error` and then its output.
#[tokio::test]
async fn claude_code_failed_shell_without_exit_code_reads_error_then_output() {
    let loaded = load_with("claude-code").await;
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
async fn codex_group_rows_at_width_100() {
    let loaded = load_with("codex").await;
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
    let loaded = load_with("claude-code").await;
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

/// Marker and composer shapes for the two new presets.
#[tokio::test]
async fn codex_and_claude_code_markers_and_composer_match_their_look() {
    // (preset, user marker, assistant marker, prompt, border)
    let cases = [
        ("codex", "› ", "• ", "›", false),
        ("claude-code", "> ", "⏺ ", ">", true),
    ];
    for (preset, user, assistant, prompt, border) in cases {
        let loaded = load_with(preset).await;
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
        "step": 0, "attempt": 1,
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
    let loaded = load_with(owner).await;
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
        "codex",
        "gpt-5 medium · /work/mote · 75% context left",
    )
    .await;
}

#[tokio::test]
async fn claude_code_footer_is_one_quiet_line_with_the_same_fields() {
    assert_footer_fits_and_starts_with_model(
        "claude-code",
        "gpt-5 medium · /work/mote · 75% context left",
    )
    .await;
}

#[tokio::test]
async fn footers_show_nothing_for_unknown_values() {
    for owner in ["codex", "claude-code"] {
        let loaded = load_with(owner).await;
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

// -- /preset, the saved choice and the `add` export (decision 0090) --------

#[path = "support/jsonl.rs"]
mod jsonl;
#[allow(dead_code)]
#[path = "support/mod.rs"]
mod support;

use std::{future::Future, path::Path, sync::Arc as StdArc, time::Duration};

use mote::contracts::{
    InvokeOutcome, Limits, Model, ModelAddress, ModelResolver, Observe, ResultOf,
};
use mote::headless::{PersistentConfig, PersistentHeadless};

const PRESET_NAMES: [&str; 4] = ["mote", "quiet", "codex", "claude-code"];

struct Resolver;

impl ModelResolver for Resolver {
    fn resolve(&self, _alias: Option<&str>) -> ResultOf<ModelAddress> {
        Ok(ModelAddress {
            model: "scripted".to_string(),
            connection: "scripted".to_string(),
        })
    }
}

async fn within<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(Duration::from_secs(20), future)
        .await
        .expect("timed out")
}

/// One user's directories and init.lua. The settings root persists across
/// `open` calls, which is how a restart keeps the saved preset.
struct Home {
    root: tempfile::TempDir,
}

impl Home {
    fn new() -> Home {
        let root = tempfile::TempDir::new().unwrap();
        for dir in ["work", "store", "home", "settings"] {
            std::fs::create_dir_all(root.path().join(dir)).unwrap();
        }
        Home { root }
    }

    fn path(&self, name: &str) -> std::path::PathBuf {
        self.root.path().join(name)
    }

    /// A plugin file beside the user's init.lua.
    fn file(&self, name: &str, source: &str) {
        std::fs::write(self.path(name), source).unwrap();
    }

    /// Start a session whose user init.lua is `init`.
    async fn open(&self, id: &str, init: &str) -> StdArc<PersistentHeadless> {
        self.open_with(id, init, true).await
    }

    /// Like `open`; without a settings root nothing can be saved.
    async fn open_with(&self, id: &str, init: &str, settings: bool) -> StdArc<PersistentHeadless> {
        self.file("user.lua", init);
        let store_root = self.path("store");
        let observe =
            StdArc::new(|_turn: mote::contracts::TurnId, _event: mote::contracts::Event| {})
                as Observe;
        let headless = PersistentHeadless::new(PersistentConfig {
            init: Some(jsonl::init(&store_root, Some(self.path("user.lua")))),
            home: Some(self.path("home")),
            store_root,
            directory: self.path("work"),
            route: Some(PreparedRoute {
                model: StdArc::new(support::ScriptedModel::new(Vec::new())) as StdArc<dyn Model>,
                resolver: StdArc::new(Resolver) as StdArc<dyn ModelResolver>,
                limits: Limits {
                    window: 100_000,
                    reserve: 1_000,
                    framing: 100,
                },
            }),
            model_alias: None,
            observe,
        });
        let headless = if settings {
            headless.with_settings_root(self.path("settings"))
        } else {
            headless
        };
        let hl = StdArc::new(headless.with_plugin_paths(mote::plugins::PluginPaths {
            checkouts: self.path("checkouts"),
            lockfile: self.path("plugins.lock.json"),
        }));
        within(hl.create(id)).await.unwrap();
        hl
    }
}

/// Notices posted since the last call, as `(level, text)`.
fn notices(hl: &PersistentHeadless) -> Vec<(String, String)> {
    hl.ui_host()
        .expect("a loaded host")
        .take_notices()
        .into_iter()
        .map(|notice| (notice.level, notice.text))
        .collect()
}

/// Run `/preset` with `args` and return the notices it posted.
async fn preset(hl: &PersistentHeadless, args: &[&str]) -> Vec<(String, String)> {
    notices(hl);
    let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    let outcome = within(hl.invoke_command("preset", args)).await.unwrap();
    assert!(matches!(outcome, InvokeOutcome::Handled), "{outcome:?}");
    notices(hl)
}

/// The tool-group rows of the look that is drawn now, or `None` for the
/// native look, which draws no tool group of its own.
async fn drawn(hl: &PersistentHeadless) -> Option<Vec<String>> {
    let loaded = hl.ui_host()?;
    // Nothing drawn means the native look.
    let component = loaded.ui_component("tool_group")?;
    let ctx = json!({ "width": 100, "calls": [scenarios(false).remove(0).1] });
    let value = loaded
        .invoke_ui_component(&component, vec![ctx], None)
        .await
        .unwrap();
    if value.is_null() {
        return None;
    }
    let fixture = scenarios(false).remove(0).1;
    Some(text_of(&render(&loaded, 100, false, vec![fixture]).await))
}

/// The rows that the named preset draws when it is loaded fresh.
async fn expected(preset: &str) -> Vec<String> {
    let specs = BundledSources::embedded_only().specs_for(&THEMES);
    let loaded = presets::load(specs, Some(preset)).await.unwrap();
    let fixture = scenarios(false).remove(0).1;
    text_of(&render(&loaded, 100, false, vec![fixture]).await)
}

fn has(notices: &[(String, String)], level: &str, needle: &str) -> bool {
    notices
        .iter()
        .any(|(found, text)| found == level && text.contains(needle))
}

const ENABLE: &str = "return { { dir = os.getenv(\"CARGO_MANIFEST_DIR\"), plugins = { \"mote.tools\", \"mote.ui.presets\" } } }";

#[tokio::test]
async fn preset_lists_every_look_and_marks_the_current_one() {
    let home = Home::new();
    let hl = home
        .open(
            "s1",
            "return { { dir = os.getenv(\"CARGO_MANIFEST_DIR\"), plugins = { \"mote.tools\", { \"mote.ui.presets\", opts = { preset = \"quiet\" } } } } }",
        )
        .await;
    let listed = preset(&hl, &[]).await;
    assert_eq!(listed.len(), 1, "{listed:?}");
    let (level, text) = &listed[0];
    assert_eq!(level, "info");
    for name in PRESET_NAMES {
        assert!(text.contains(name), "{name} listed: {text}");
    }
    assert!(text.contains("quiet (current)"), "{text}");
    assert!(!text.contains("codex (current)"), "{text}");
}

#[tokio::test]
async fn preset_switches_the_look_saves_it_and_says_so_once() {
    let home = Home::new();
    let hl = home.open("s1", ENABLE).await;
    assert_eq!(drawn(&hl).await, None, "no choice made, native look");

    let switched = preset(&hl, &["codex"]).await;
    assert_eq!(switched.len(), 1, "{switched:?}");
    assert!(has(&switched, "info", "preset: codex"), "{switched:?}");
    assert_eq!(drawn(&hl).await, Some(expected("codex").await));

    let again = preset(&hl, &["codex"]).await;
    assert!(has(&again, "info", "already on"), "{again:?}");
    assert_eq!(drawn(&hl).await, Some(expected("codex").await));

    preset(&hl, &["mote"]).await;
    assert_eq!(drawn(&hl).await, None, "mote is the native look");
}

#[tokio::test]
async fn the_saved_preset_survives_a_restart() {
    let home = Home::new();
    let first = home.open("s1", ENABLE).await;
    preset(&first, &["claude-code"]).await;
    drop(first);

    let second = home.open("s2", ENABLE).await;
    assert_eq!(drawn(&second).await, Some(expected("claude-code").await));
}

#[tokio::test]
async fn init_lua_beats_the_saved_preset_at_startup() {
    let home = Home::new();
    let first = home.open("s1", ENABLE).await;
    preset(&first, &["quiet"]).await;
    drop(first);

    let second = home
        .open(
            "s2",
            "return { { dir = os.getenv(\"CARGO_MANIFEST_DIR\"), plugins = { \"mote.tools\", { \"mote.ui.presets\", opts = { preset = \"codex\" } } } } }",
        )
        .await;
    assert_eq!(drawn(&second).await, Some(expected("codex").await));
}

#[tokio::test]
async fn an_unknown_saved_preset_warns_and_draws_the_native_look() {
    let home = Home::new();
    home.file(
        "retro.lua",
        "return { setup = function()
            mote.extensions.get(\"mote.ui.presets\", \"add\")(\"retro\", function(mote)
                mote.ui.register_tool_group(function() return { lines = { \"RETRO\" } } end)
            end)
        end }",
    );
    let first = home
        .open("s1", "return { { dir = os.getenv(\"CARGO_MANIFEST_DIR\"), plugins = { \"mote.tools\", \"mote.ui.presets\" } }, \"./retro.lua\" }")
        .await;
    preset(&first, &["retro"]).await;
    drop(first);

    let second = home.open("s2", ENABLE).await;
    assert_eq!(drawn(&second).await, None, "unknown saved name is native");
    let startup = notices(&second);
    assert!(has(&startup, "warning", "retro"), "{startup:?}");
    assert!(has(&startup, "warning", "valid:"), "{startup:?}");
}

#[tokio::test]
async fn an_unknown_argument_warns_and_changes_nothing() {
    let home = Home::new();
    let hl = home
        .open(
            "s1",
            "return { { dir = os.getenv(\"CARGO_MANIFEST_DIR\"), plugins = { \"mote.tools\", { \"mote.ui.presets\", opts = { preset = \"quiet\" } } } } }",
        )
        .await;
    let before = drawn(&hl).await;
    let warned = preset(&hl, &["nope"]).await;
    assert!(has(&warned, "warning", "no preset \"nope\""), "{warned:?}");
    assert!(
        has(&warned, "warning", "codex"),
        "valid names listed: {warned:?}"
    );
    assert_eq!(drawn(&hl).await, before);
    let extra = preset(&hl, &["codex", "quiet"]).await;
    assert!(has(&extra, "warning", "usage"), "{extra:?}");
    assert_eq!(drawn(&hl).await, before);
}

#[tokio::test]
async fn a_failing_added_preset_keeps_the_old_look() {
    let home = Home::new();
    home.file(
        "broken.lua",
        "return { setup = function()
            mote.extensions.get(\"mote.ui.presets\", \"add\")(\"broken\", function(mote)
                mote.ui.register_tool_group(function() return { lines = { \"BROKEN\" } } end)
                error(\"this look is broken\")
            end)
        end }",
    );
    let hl = home
        .open(
            "s1",
            "return { { dir = os.getenv(\"CARGO_MANIFEST_DIR\"), plugins = { \"mote.tools\", { \"mote.ui.presets\", opts = { preset = \"quiet\" } } } }, \"./broken.lua\" }",
        )
        .await;
    let before = drawn(&hl).await;
    let failed = preset(&hl, &["broken"]).await;
    assert!(has(&failed, "error", "this look is broken"), "{failed:?}");
    assert_eq!(drawn(&hl).await, before, "the previous look stays");
    let after = preset(&hl, &["codex"]).await;
    assert!(has(&after, "info", "preset: codex"), "{after:?}");
}

#[tokio::test]
async fn another_plugin_adds_a_preset_that_switches_like_a_built_in() {
    let home = Home::new();
    home.file(
        "loud.lua",
        "return { setup = function()
            mote.extensions.get(\"mote.ui.presets\", \"add\")(\"loud\", function(mote)
                mote.ui.register_tool_group(function() return { lines = { \"LOUD TOOLS\" } } end)
            end)
        end }",
    );
    let hl = home
        .open("s1", "return { { dir = os.getenv(\"CARGO_MANIFEST_DIR\"), plugins = { \"mote.tools\", \"mote.ui.presets\" } }, \"./loud.lua\" }")
        .await;
    let listed = preset(&hl, &[]).await;
    assert!(has(&listed, "info", "loud"), "{listed:?}");
    let switched = preset(&hl, &["loud"]).await;
    assert!(has(&switched, "info", "preset: loud"), "{switched:?}");
    assert_eq!(drawn(&hl).await, Some(vec!["LOUD TOOLS".to_string()]));
}

#[tokio::test]
async fn a_preset_saved_for_an_added_name_applies_when_the_plugin_adds_it() {
    let home = Home::new();
    home.file(
        "loud.lua",
        "return { setup = function()
            mote.extensions.get(\"mote.ui.presets\", \"add\")(\"loud\", function(mote)
                mote.ui.register_tool_group(function() return { lines = { \"LOUD TOOLS\" } } end)
            end)
        end }",
    );
    let first = home
        .open("s1", "return { { dir = os.getenv(\"CARGO_MANIFEST_DIR\"), plugins = { \"mote.tools\", \"mote.ui.presets\" } }, \"./loud.lua\" }")
        .await;
    preset(&first, &["loud"]).await;
    drop(first);

    // Without the plugin the saved name is unknown: warned, native look.
    let without = home.open("s2", ENABLE).await;
    assert_eq!(drawn(&without).await, None);
    drop(without);

    // With the plugin, its setup adds the name and the saved choice applies.
    let with = home
        .open("s3", "return { { dir = os.getenv(\"CARGO_MANIFEST_DIR\"), plugins = { \"mote.tools\", \"mote.ui.presets\" } }, \"./loud.lua\" }")
        .await;
    assert_eq!(drawn(&with).await, Some(vec!["LOUD TOOLS".to_string()]));
}

#[tokio::test]
async fn duplicate_and_invalid_added_names_are_clear_errors() {
    let home = Home::new();
    home.file(
        "checks.lua",
        "return { setup = function()
            local add = mote.extensions.get(\"mote.ui.presets\", \"add\")
            local _, duplicate = pcall(add, \"quiet\", function() end)
            local _, invalid = pcall(add, \"Bad Name\", function() end)
            local _, reserved = pcall(add, \"mote\", function() end)
            mote.ui.notify(\"DUP \" .. tostring(duplicate))
            mote.ui.notify(\"BAD \" .. tostring(invalid))
            mote.ui.notify(\"RES \" .. tostring(reserved))
        end }",
    );
    let hl = home
        .open("s1", "return { { dir = os.getenv(\"CARGO_MANIFEST_DIR\"), plugins = { \"mote.tools\", \"mote.ui.presets\" } }, \"./checks.lua\" }")
        .await;
    let texts: Vec<String> = notices(&hl).into_iter().map(|(_, text)| text).collect();
    assert!(
        texts
            .iter()
            .any(|text| text.contains("DUP") && text.contains("already defined")),
        "{texts:?}"
    );
    assert!(
        texts
            .iter()
            .any(|text| text.contains("BAD") && text.contains("lowercase letters")),
        "{texts:?}"
    );
    assert!(
        texts
            .iter()
            .any(|text| text.contains("RES") && text.contains("reserved")),
        "{texts:?}"
    );
}

#[tokio::test]
async fn without_the_plugin_there_is_no_preset_command_and_the_native_look() {
    let home = Home::new();
    let hl = home.open("s1", "return {}").await;
    assert!(hl.command_definition("preset").is_none());
    let outcome = within(hl.invoke_command("preset", Vec::new()))
        .await
        .unwrap();
    assert!(matches!(outcome, InvokeOutcome::Unavailable), "{outcome:?}");
    assert_eq!(drawn(&hl).await, None);
}

/// The plugin folder is requirable from disk, not only from the embedded
/// copy: a copy of `plugins/presets` beside `init.lua` behaves the same.
#[tokio::test]
async fn a_copy_of_the_plugin_on_disk_switches_the_same_way() {
    fn copy_dir(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy_dir(&entry.path(), &target);
            } else {
                std::fs::copy(entry.path(), target).unwrap();
            }
        }
    }
    let home = Home::new();
    copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("plugins/presets"),
        &home.path("copy"),
    );
    let hl = home
        .open(
            "s1",
            "return { { dir = os.getenv(\"CARGO_MANIFEST_DIR\"), plugins = { \"mote.tools\" } }, { name = \"./copy/init.lua\", opts = { preset = \"codex\" } } }",
        )
        .await;
    assert_eq!(drawn(&hl).await, Some(expected("codex").await));
    let switched = preset(&hl, &["quiet"]).await;
    assert!(has(&switched, "info", "preset: quiet"), "{switched:?}");
    assert_eq!(drawn(&hl).await, Some(expected("quiet").await));
}

/// No Rust source outside test modules names a preset. The plugin is data
/// that Rust only embeds; its names live in `plugins/presets`.
#[test]
fn no_rust_source_names_a_preset() {
    fn visit(dir: &Path, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                visit(&path, found);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                let source = std::fs::read_to_string(&path).unwrap();
                // Test modules sit at the end of each file.
                let production = source.split("#[cfg(test)]").next().unwrap();
                for name in ["quiet", "codex", "claude-code"] {
                    for quote in ['"', '\''] {
                        let literal = format!("{quote}{name}{quote}");
                        if production.contains(&literal) {
                            found.push(format!("{}: {literal}", path.display()));
                        }
                    }
                }
            }
        }
    }
    let mut found = Vec::new();
    visit(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut found,
    );
    assert!(found.is_empty(), "preset names in Rust source: {found:?}");
}

#[tokio::test]
async fn preset_completes_the_names_including_added_ones() {
    let home = Home::new();
    home.file(
        "loud.lua",
        "return { setup = function()
            mote.extensions.get(\"mote.ui.presets\", \"add\")(\"loud\", function(mote) end)
        end }",
    );
    let hl = home
        .open("s1", "return { { dir = os.getenv(\"CARGO_MANIFEST_DIR\"), plugins = { \"mote.tools\", \"mote.ui.presets\" } }, \"./loud.lua\" }")
        .await;
    let all = within(hl.complete_command_argument("preset", "", vec![]))
        .await
        .unwrap();
    assert_eq!(all, [PRESET_NAMES.as_slice(), &["loud"]].concat());
    let partial = within(hl.complete_command_argument("preset", "co", vec![]))
        .await
        .unwrap();
    assert_eq!(partial, ["codex"]);
}

#[tokio::test]
async fn a_switch_that_cannot_be_saved_still_switches_and_warns() {
    let home = Home::new();
    let hl = home.open_with("s1", ENABLE, false).await;
    let switched = preset(&hl, &["codex"]).await;
    assert!(has(&switched, "warning", "not saved"), "{switched:?}");
    assert_eq!(drawn(&hl).await, Some(expected("codex").await));
}

#[tokio::test]
async fn with_no_choice_the_native_look_is_listed_as_current() {
    let home = Home::new();
    let hl = home.open("s1", ENABLE).await;
    let listed = preset(&hl, &[]).await;
    assert_eq!(listed.len(), 1, "{listed:?}");
    let (level, text) = &listed[0];
    assert_eq!(level, "info");
    assert!(text.contains("mote (current)"), "{text}");
    assert!(!text.contains("no preset is on"), "{text}");
    assert!(!text.contains("quiet (current)"), "{text}");

    let again = preset(&hl, &["mote"]).await;
    assert!(
        has(&again, "info", "preset mote is already on"),
        "{again:?}"
    );
    assert_eq!(drawn(&hl).await, None, "still the native look");
}

#[tokio::test]
async fn preset_notices_wrap_onto_indented_rows_at_a_narrow_width() {
    const NOTICE: &str =
        "presets: mote (current), quiet, codex, claude-code. Switch with /preset <name>.";
    let wanted_words: Vec<&str> = NOTICE.split_whitespace().collect();
    for preset in ["codex", "claude-code"] {
        let loaded = load_with(preset).await;
        let component = loaded.ui_component("notice").expect("notice component");
        for width in [24usize, 40] {
            let notice = json!({ "text": NOTICE, "level": "info", "persist": false });
            let ctx =
                json!({ "width": width, "theme": "default-dark", "replay": false, "now_ms": 0 });
            let value = loaded
                .invoke_ui_component(&component, vec![notice, ctx], None)
                .await
                .expect("notice render");
            let rows = text_of(&parse_ui_lines(&value).expect("notice returns rows"));
            assert!(rows.len() > 1, "{preset} at {width} wraps: {rows:?}");
            for row in &rows {
                assert!(row.width() <= width, "{preset} at {width}: {row:?}");
            }
            // Nothing is lost: the words come back in order once the glyphs
            // that lead each row are dropped.
            let words: Vec<&str> = rows
                .iter()
                .flat_map(|row| row.split_whitespace())
                .filter(|word| word.chars().any(char::is_alphanumeric))
                .collect();
            assert_eq!(words, wanted_words, "{preset} at {width}: {rows:?}");
            assert!(
                rows.iter().skip(1).all(|row| row.starts_with(' ')),
                "{preset}: {rows:?}"
            );
        }
    }
}

/// `/plugins` in a session installs from git, says to reload, and the plugin
/// works after `/reload`.
#[tokio::test]
async fn plugins_command_installs_and_reload_enables_the_plugin() {
    let home = Home::new();
    let remote = home.path("remote");
    std::fs::create_dir_all(&remote).unwrap();
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(["-c", "user.name=T", "-c", "user.email=t@example.invalid"])
            .args(["-c", "commit.gpgsign=false", "-C"])
            .arg(&remote)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    home.file(
        "remote/init.lua",
        "return { setup = function(opts) mote.commands.register('greet', function() mote.ui.notify(opts.text()) end) end }",
    );
    git(&["add", "."]);
    git(&["commit", "-qm", "one"]);
    let init = format!(
        "return {{ {{ url = 'file://{}', opts = {{ text = function() return 'hello' end }} }} }}",
        remote.display()
    );
    let hl = home.open("s1", &init).await;
    let invoke = async |name: &str, args: &[&str]| {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let outcome = within(hl.invoke_command(name, args)).await;
        let host = hl.ui_host().unwrap();
        let texts: Vec<String> = host.take_notices().into_iter().map(|n| n.text).collect();
        (outcome, texts.join("\n"))
    };

    let (_, listed) = invoke("plugins", &[]).await;
    assert!(listed.contains("not installed"), "{listed}");
    assert!(invoke("plugins", &["bogus"]).await.0.is_err());
    let (outcome, installed) = invoke("plugins", &["install"]).await;
    assert_eq!(outcome.unwrap(), InvokeOutcome::Handled);
    assert!(installed.contains("  installed "), "{installed}");
    assert!(installed.contains("/reload"), "{installed}");
    assert_eq!(
        invoke("greet", &[]).await.0.unwrap(),
        InvokeOutcome::Unavailable
    );
    invoke("reload", &[]).await.0.unwrap();
    assert_eq!(invoke("greet", &[]).await.1, "hello");
}

/// The rows of a view of another plugin, with the choices of this look.
async fn plugin_rows(look: &str, plugin: &str, view: &str, width: usize) -> Vec<String> {
    let root = tempfile::tempdir().unwrap();
    let init = root.path().join("init.lua");
    let source = "return { { dir = DIR, plugins = { { 'mote.ui.presets', opts = { preset = 'LOOK' } }, 'PLUGIN' } },
        { name = 'me.jobs', setup = function()
            mote.extensions.export('dock_rows', function()
                return { { id = 'a', label = 'server', detail = 'npm run dev' } }
            end)
        end } }";
    let source = source
        .replace("DIR", &format!("{:?}", env!("CARGO_MANIFEST_DIR")))
        .replace("LOOK", look)
        .replace("PLUGIN", plugin);
    std::fs::write(&init, source).unwrap();
    let loaded = mote::extensions::host::load(Some(&init), Vec::new())
        .await
        .unwrap();
    let ctx = json!({ "width": width, "height": 24, "now_ms": 0, "focused": true, "data": { "turn": { "active": true } },
        "shown": { "title": "t", "active": true, "phase": "working", "step": 1 } });
    let drawn = loaded.refresh_view(plugin, view, vec![ctx], None).await;
    mote::terminal::frontend::views::parse_ui_lines(&drawn.unwrap().tree)
        .unwrap()
        .iter()
        .map(|line| line.plain_text())
        .filter(|row| !row.is_empty())
        .collect()
}

#[tokio::test]
async fn each_look_styles_the_working_row_and_the_dock() {
    for (look, working, dock) in [
        ("mote", " ⠋ working", " › server · npm run dev"),
        ("quiet", " ⠋ working", " › server · npm run dev"),
        (
            "codex",
            "• Working (ctrl+c to interrupt)",
            "› server · npm run dev",
        ),
        (
            "claude-code",
            "✻ Working… (ctrl+c to interrupt)",
            "❯ server · npm run dev",
        ),
    ] {
        let rows = plugin_rows(look, "mote.activity", "activity", 80).await;
        assert_eq!(rows, [working], "{look}");
        let rows = plugin_rows(look, "mote.dock", "dock", 80).await;
        assert_eq!(rows[0], dock, "{look}");
        let rows = plugin_rows(look, "mote.activity", "activity", 12).await;
        assert!(rows[0].chars().count() <= 12, "{look}: {rows:?}");
    }
}

/// A user's own look: a file beside `init.lua`, added with `opts.looks`. Its
/// options reach the plugins, and `/preset` lists it and switches to it.
#[tokio::test]
async fn a_copied_look_is_added_in_init_lua_and_switched_to() {
    let home = Home::new();
    let look = Path::new(env!("CARGO_MANIFEST_DIR")).join("plugins/presets/looks/codex.lua");
    let source = std::fs::read_to_string(look).unwrap();
    let changed = source.replace(
        "layout = \"blocks\",",
        "layout = \"blocks\", blocks = { mark = \"* \", explored = false },",
    );
    assert_ne!(source, changed);
    home.file("calm.lua", &changed);
    let hl = home
        .open("s1", "return { { dir = os.getenv(\"CARGO_MANIFEST_DIR\"), plugins = { \"mote.tools\", { \"mote.ui.presets\", opts = { looks = { calm = require(\"./calm.lua\") } } } } } }")
        .await;
    let listed = preset(&hl, &[]).await;
    assert!(has(&listed, "info", "calm"), "{listed:?}");
    let switched = preset(&hl, &["calm"]).await;
    assert!(has(&switched, "info", "preset: calm"), "{switched:?}");
    let rows = drawn(&hl).await.unwrap();
    assert_eq!(rows[0], "* Read src/lib.rs", "{rows:?}");
}

/// A look styles a plugin that the presets have never heard of, by its full
/// name, and nothing of it is left after a switch.
#[tokio::test]
async fn a_look_restyles_somebody_elses_plugin_until_the_next_switch() {
    let home = Home::new();
    home.file(
        "clock.lua",
        "local restyle = require('bundled.look')
        return { name = 'you.clock', setup = function()
            mote.ui.register_view({ id = 'clock', area = 'above-composer', render = function(ctx)
                local opts = restyle.options(mote, 'you.clock', { mark = 'plain' })
                return restyle.in_margin(mote, nil, ctx, function() return { lines = { opts.mark } } end)
            end })
        end }",
    );
    let hl = home
        .open(
            "s1",
            "return { { dir = os.getenv('CARGO_MANIFEST_DIR'), plugins = { { 'mote.ui.presets', opts = { looks = {
                fancy = function() return { margin = 3, ['you.clock'] = { mark = 'fancy' }, clock = { mark = 'no' } } end,
            } } } } }, './clock.lua' }",
        )
        .await;
    let clock = async || {
        let ctx = json!({ "width": 80, "height": 24, "now_ms": 0, "focused": false, "data": {} });
        let host = hl.ui_host().unwrap();
        let owner = host
            .owners()
            .into_iter()
            .find(|owner| owner.contains("clock"));
        let drawn = host
            .refresh_view(&owner.unwrap(), "clock", vec![ctx], None)
            .await;
        parse_ui_lines(&drawn.unwrap().tree).unwrap()[0].plain_text()
    };
    assert_eq!(clock().await, " plain");
    preset(&hl, &["fancy"]).await;
    assert_eq!(clock().await, "   fancy");
    preset(&hl, &["mote"]).await;
    assert_eq!(clock().await, " plain");
}
