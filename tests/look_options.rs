//! Messages and tool rows of the quiet look, and the options that change them.

use mote::contracts::{Entry, LiveEvent, Phase, Preview, Record, Reply, Snapshot};
use mote::extensions::assets::BundledSources;
use mote::extensions::host::{self, Loaded};
use mote::terminal::frontend::render::MessagePrefixes;
use mote::terminal::frontend::views::parse_ui_lines;
use mote::terminal::{Padding, StyledLine, TerminalCore, Token};
use serde_json::{Value, json};
use std::sync::Arc;

const UI_OWNERS: [&str; 3] = [
    "bundled.theme.default-dark",
    "bundled.theme.default-light",
    "bundled.theme.terminal",
];

fn bundled_ui() -> Vec<(String, String)> {
    BundledSources::embedded_only().specs_for(&UI_OWNERS)
}

async fn load_ui_files(
    init_prefix: &str,
    extra_specs: &str,
    files: &[(&str, &str)],
) -> Arc<Loaded> {
    let dir = tempfile::tempdir().unwrap();
    for (name, source) in files {
        std::fs::write(dir.path().join(name), source).unwrap();
    }
    // The bundled look these tests build on is quiet, unless a test names its own preset.
    let mut returned = String::new();
    if !extra_specs.contains("mote.ui.presets") {
        returned.push_str("{ dir = os.getenv(\"CARGO_MANIFEST_DIR\"), plugins = { \"mote.line\", \"mote.dashboard\", \"mote.tools\", { \"mote.ui.presets\", opts = { preset = \"quiet\" } } } },\n");
        returned.push_str("{ name = os.getenv(\"CARGO_MANIFEST_DIR\") .. \"/tests/fixtures/activity_views.lua\" },\n");
    }
    returned.push_str(extra_specs);
    for (name, _) in files {
        returned.push_str(&format!("{{ \"./{name}\" }},\n"));
    }
    let init = dir.path().join("init.lua");
    std::fs::write(&init, format!("{init_prefix}\nreturn {{\n{returned}}}\n")).unwrap();
    Arc::new(
        host::load_with_home(Some(&init), bundled_ui(), None)
            .await
            .expect("UI/theme fixture load"),
    )
}

async fn load_ui(plugins: &[(&str, &str)]) -> Arc<Loaded> {
    load_ui_files("", "", plugins).await
}

/// The quiet look, with the user's own options for tool calls.
async fn load_tools_opts(opts: &str) -> Arc<Loaded> {
    load_ui_files(
        "",
        &format!("{{ dir = os.getenv(\"CARGO_MANIFEST_DIR\"), plugins = {{ {{ \"mote.tools\", opts = {{ summary = {{ {opts} }} }} }}, {{ \"mote.ui.presets\", opts = {{ preset = \"quiet\" }} }} }} }},"),
        &[],
    )
    .await
}

async fn surface_value(loaded: &Loaded, surface: &str, arg: Value) -> Value {
    let component = loaded
        .ui_component(surface)
        .unwrap_or_else(|| panic!("{surface} hook registered"));
    loaded
        .invoke_ui_component(&component, vec![arg], None)
        .await
        .unwrap_or_else(|error| panic!("{surface} hook invocation failed: {error:?}"))
}

#[tokio::test]
async fn tool_options_win_over_those_of_the_look() {
    let loaded = load_tools_opts(
        r#"
            layouts = { shell = "one", codemode = "one" },
            diff_rows = 1,
            command_rows = 1,
            code_rows = 2,
            duration = false,
            done_todos = true,
        "#,
    )
    .await;

    let tool_lines = parse_ui_lines(
        &surface_value(
            &loaded,
            "tool_group",
            json!({
                "width": 100,
                "calls": [
                    { "kind": "edit", "name": "edit", "status": "success", "path": "a.rs",
                      "diff": [
                        { "number": 1, "sign": "+", "text": "first" },
                        { "number": 2, "sign": "+", "text": "second" }
                      ], "more": 0 },
                    { "kind": "shell", "name": "shell", "status": "success",
                      "command": "echo first\necho second", "elapsed_ms": 1234 },
                    { "kind": "codemode", "name": "codemode", "status": "success",
                      "code": "const first = 1;\nconst second = 2;\nconst third = 3;" },
                    { "kind": "todo", "name": "todo", "status": "success", "summary": "done" }
                ]
            }),
        )
        .await,
    )
    .unwrap();
    let rendered = tool_lines
        .iter()
        .map(StyledLine::plain_text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("first"), "{rendered}");
    assert!(
        rendered.contains("… +1 more lines"),
        "diff_rows=1: {rendered}"
    );
    assert!(
        rendered.contains("echo first …"),
        "command_rows=1: {rendered}"
    );
    assert!(!rendered.contains("echo second"), "{rendered}");
    assert!(rendered.contains("const first"), "{rendered}");
    assert!(rendered.contains("const second"), "code_rows=2: {rendered}");
    assert!(!rendered.contains("const third"), "{rendered}");
    assert!(rendered.contains("+1 more lines"), "{rendered}");
    assert!(
        rendered.contains("todo"),
        "done_todos=true keeps successful todo visible: {rendered}"
    );
    assert!(!rendered.contains("1.2s"), "duration=false: {rendered}");
}

#[tokio::test]
async fn tool_layouts_and_icons_are_per_tool() {
    let loaded = load_tools_opts(r#"icons = { shell = ">" }, layouts = { shell = "one" }"#).await;
    let lines = parse_ui_lines(
        &surface_value(
            &loaded,
            "tool_group",
            json!({
                "width": 100,
                "calls": [
                    { "kind": "shell", "name": "shell", "status": "success", "command": "echo one" },
                    { "kind": "shell", "name": "shell", "status": "success", "command": "echo two" },
                    { "kind": "read", "name": "read", "status": "success", "path": "a.txt" }
                ]
            }),
        )
        .await,
    )
    .unwrap();
    let rows: Vec<String> = lines.iter().map(StyledLine::plain_text).collect();
    let rendered = rows.join("\n");
    assert!(
        rendered.contains("> shell"),
        "per-tool icon override: {rendered}"
    );
    // "one" gives each shell command its own preview; otherwise two commands
    // share a row.
    assert!(
        rows.iter()
            .any(|row| row.contains("echo one") && !row.contains("echo two")),
        "shell echo one has its own row: {rendered}"
    );
    assert!(
        rows.iter()
            .any(|row| row.contains("echo two") && !row.contains("echo one")),
        "shell echo two has its own row: {rendered}"
    );
}

#[tokio::test]
async fn default_messages_separate_roles_once_during_streaming_and_keep_tools_grouped() {
    let loaded = load_ui(&[]).await;
    let user = parse_ui_lines(&surface_value(&loaded, "messages", json!({ "role": "user" })).await)
        .unwrap();
    let assistant =
        parse_ui_lines(&surface_value(&loaded, "messages", json!({ "role": "assistant" })).await)
            .unwrap();
    assert_eq!(user.len(), 1);
    assert_eq!(user[0].plain_text(), "");
    assert_eq!(
        user[0].background,
        Some(Token::new("message.userBackground"))
    );
    assert_eq!(user[0].padding, Padding::new(1, 1, 1, 1));
    // The separator before the assistant block is Rust's, not the hook's.
    assert_eq!(assistant.len(), 1);
    assert_eq!(assistant[0].plain_text(), " ");
    assert_eq!(assistant[0].spans[0].token, Token::new("message.assistant"));
    assert_eq!(user[0].spans[0].token, Token::new("message.user"));
    assert_eq!(assistant[0].background, None);
    assert_eq!(assistant[0].padding, Padding::default());

    let tools = parse_ui_lines(
        &surface_value(
            &loaded,
            "tools",
            json!({
                "name": "shell",
                "label": "shell",
                "kind": "shell",
                "server": "",
                "status": "success",
                "argument": "cargo test",
                "summary": "ok",
                "nested": true,
            }),
        )
        .await,
    )
    .unwrap();
    // One compact tool line; the separator before it is Rust's.
    assert_eq!(tools.len(), 1, "{tools:?}");
    assert!(
        tools[0].plain_text().starts_with("▸ shell"),
        "{:?}",
        tools[0].plain_text()
    );
    assert_eq!(tools[0].background, None);
    assert_eq!(tools[0].padding, Padding::new(0, 0, 0, 1));

    let mut core = TerminalCore::new(40, 12);
    assert!(core.set_message_prefixes(MessagePrefixes {
        user,
        assistant,
        ..MessagePrefixes::default()
    }));
    let _ = core.on_attached(Snapshot {
        ended_undelivered: None,
        session: Some("default-spacing".to_string()),
        turn: None,
        phase: Phase::Idle,
        step: 0,
        attempt: 0,
        through: 0,
        confirmed_through: 0,
        pending_input: Vec::new(),
        partial_reply: String::new(),
        partial_thinking: String::new(),
        provisional_tool: None,
        calls: Vec::new(),
        effort: Default::default(),
    });
    let plain = |lines: &[StyledLine]| lines.iter().map(StyledLine::plain_text).collect::<Vec<_>>();

    let _ = core.on_live(LiveEvent::Accepted {
        turn: 0,
        record: Record {
            pos: 1,
            entry: Entry::User("hello".to_string()),
        },
    });
    let user = core.take_styled_commit().expect("user band committed");
    assert_eq!(plain(&user), ["", "hello", ""]);
    assert!(user.iter().all(|line| {
        line.background == Some(Token::new("message.userBackground"))
            && line.padding == Padding::new(0, 1, 0, 1)
    }));

    let _ = core.on_live(LiveEvent::Preview {
        turn: 1,
        step: 1,
        attempt: 1,
        preview: Preview::Text("First\n\nSecond".to_string()).into(),
    });
    let first = core.take_styled_commit().expect("first block committed");
    assert_eq!(plain(&first), ["", " First"]);
    let first_styled = core.take_styled_live().expect("open block previewed");
    let first_live = plain(&first_styled);
    assert!(
        first_live.contains(&" Second".to_string()),
        "{first_live:?}"
    );
    // Two unpainted blank rows in a row would repeat the separator. The
    // composer's tinted padding row is painted, so it does not count.
    let unpainted = |line: &StyledLine| line.plain_text().is_empty() && line.background.is_none();
    assert!(
        first_styled
            .windows(2)
            .all(|pair| !pair.iter().all(unpainted)),
        "streaming does not repeat the leading separator: {first_live:?}"
    );
    assert!(!first_live.iter().any(|line| line.contains("First")));

    let _ = core.on_live(LiveEvent::Preview {
        turn: 1,
        step: 1,
        attempt: 1,
        preview: Preview::Text("First\n\nSecond more\n\nThird".to_string()).into(),
    });
    let second = core.take_styled_commit().expect("second block committed");
    assert_eq!(plain(&second), ["", " Second more"]);
    let second_styled = core.take_styled_live().expect("next block previewed");
    let second_live = plain(&second_styled);
    assert!(
        second_live.contains(&" Third".to_string()),
        "{second_live:?}"
    );
    assert!(
        second_styled
            .windows(2)
            .all(|pair| !pair.iter().all(unpainted)),
        "streaming does not repeat a separator: {second_live:?}"
    );
    assert!(!second_live.iter().any(|line| line.contains("Second more")));

    let _ = core.on_live(LiveEvent::Accepted {
        turn: 1,
        record: Record {
            pos: 2,
            entry: Entry::Assistant(Reply {
                thinking: String::new(),
                sources: Vec::new(),
                effort: None,
                replay: None,
                usage: None,
                metadata: None,
                text: "First\n\nSecond more\n\nThird final".to_string(),
                calls: Vec::new(),
            }),
        },
    });
    let suffix = core
        .take_styled_commit()
        .expect("accepted suffix committed");
    assert_eq!(plain(&suffix), ["", " Third final"]);
    let mut emitted = plain(&first);
    emitted.extend(plain(&second));
    emitted.extend(plain(&suffix));
    assert_eq!(
        emitted,
        ["", " First", "", " Second more", "", " Third final"]
    );
    assert!(
        emitted
            .windows(2)
            .all(|pair| !pair.iter().all(String::is_empty)),
        "each gap is emitted exactly once: {emitted:?}"
    );
}

#[tokio::test]
async fn the_dashboard_shows_the_facts_and_a_hint_that_fits() {
    let loaded = load_ui(&[]).await;
    let rows = async |ctx: Value| -> Vec<String> {
        let value = surface_value(&loaded, "startup", ctx).await;
        let rows = parse_ui_lines(&value).unwrap();
        rows.iter().map(StyledLine::plain_text).collect()
    };
    let mut ctx = json!({
        "width": 40, "height": 24, "version": "1.2", "cwd": "~/mote",
        "model": "scripted", "provider": "fixture",
    });
    assert_eq!(
        rows(ctx.clone()).await,
        [
            "Mote 1.2",
            "cwd    ~/mote",
            "model  scripted · fixture",
            "/model choose model   /help commands",
        ]
    );
    ctx["width"] = json!(24);
    let narrow = rows(ctx.clone()).await;
    assert_eq!(narrow[3..], ["/model choose model", "/help commands"]);
    assert!(
        narrow.iter().all(|row| row.chars().count() <= 24),
        "{narrow:?}"
    );
    ctx.as_object_mut().unwrap().remove("model");
    let without = rows(ctx).await;
    assert_eq!(
        without[2..],
        [
            "model  none connected",
            "/login connect a model",
            "/help commands"
        ]
    );
}
