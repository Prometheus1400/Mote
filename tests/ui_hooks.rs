//! Appearance boundary checks for embedded theme assets and independent UI
//! hooks: registration through ordinary plugin specs, precedence and same
//! owner replacement, inline init priority, setup rollback, invalid callback
//! output fallback and reload, independent themes and widgets, and typed
//! parsing of structured lines.

#[path = "support/presets.rs"]
mod presets;
use std::sync::Arc;

use serde_json::{Value, json};

use mote::contracts::{Entry, LiveEvent, Phase, Preview, Record, Reply, Snapshot};
use mote::extensions::assets::BundledSources;
use mote::extensions::host::{self, Loaded};
use mote::terminal::frontend::composer::{ComposerStyle, parse_composer_style};
use mote::terminal::frontend::render::MessagePrefixes;
use mote::terminal::frontend::session_port::SessionAppearance;
use mote::terminal::frontend::ui::UiBridge;
use mote::terminal::frontend::views::parse_ui_lines;
use mote::terminal::{Alignment, Attributes, Padding, Span, StyledLine, TerminalCore, Token};

const UI_OWNERS: [&str; 3] = [
    "bundled.theme.default-dark",
    "bundled.theme.default-light",
    "bundled.theme.terminal",
];

const SURFACES: [&str; 6] = [
    "composer", "messages", "tools", "status", "picker", "markdown",
];

/// The looks leave the footer to `mote.line`.
fn first_party_owner(surface: &str) -> &'static str {
    match surface {
        "status" => "mote.line",
        _ => "mote.ui.presets",
    }
}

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
        returned.push_str("{ dir = os.getenv(\"CARGO_MANIFEST_DIR\"), plugins = { \"mote.line\", { \"mote.ui.presets\", opts = { preset = \"quiet\" } } } },\n");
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

async fn load_default_ui_opts(opts: &str) -> Arc<Loaded> {
    load_ui_files(
        "",
        &format!("{{ dir = os.getenv(\"CARGO_MANIFEST_DIR\"), plugins = {{ \"mote.line\", {{ \"mote.ui.presets\", opts = {{ preset = \"quiet\", {opts} }} }} }} }},"),
        &[],
    )
    .await
}

fn active_core() -> TerminalCore {
    let mut core = TerminalCore::new(80, 24);
    core.on_attached(Snapshot {
        ended_undelivered: None,
        session: Some("appearance-fixture".to_string()),
        turn: Some(1),
        phase: Phase::Running,
        step: 2,
        attempt: 1,
        through: 0,
        confirmed_through: 0,
        pending_input: vec![mote::contracts::PendingInput {
            id: 1,
            kind: mote::contracts::PendingKind::FollowUp,
            text: "follow up".to_string(),
            held: false,
        }],
        partial_reply: String::new(),
        provisional_tool: None,
        calls: Vec::new(),
        effort: Default::default(),
    });
    core
}

fn frame_text(core: &TerminalCore) -> String {
    core.live_frame_styled()
        .iter()
        .map(StyledLine::plain_text)
        .collect::<Vec<_>>()
        .join("\n")
}

fn composed_frame_text(bridge: &UiBridge, core: &TerminalCore) -> String {
    bridge
        .compose_live_frame(core)
        .iter()
        .map(StyledLine::plain_text)
        .collect::<Vec<_>>()
        .join("\n")
}

fn diagnostics_text(loaded: &Loaded) -> String {
    loaded
        .live_diagnostics()
        .iter()
        .map(|diagnostic| {
            format!(
                "{}: {}",
                diagnostic
                    .owner
                    .clone()
                    .unwrap_or_else(|| "<none>".to_string()),
                diagnostic.message
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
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
async fn embedded_ui_assets_define_themes_and_default_hooks_without_disk() {
    let sources = BundledSources::embedded_only();
    assert!(sources.is_embedded_only());
    for owner in [
        "bundled.theme.default-dark",
        "bundled.theme.default-light",
        "bundled.theme.terminal",
    ] {
        let source = sources.source_for(owner).expect("embedded UI asset");
        assert!(!source.trim().is_empty(), "{owner}");
    }
    let loaded = load_ui(&[]).await;
    let themes = loaded.theme_definitions();
    for name in ["default-dark", "default-light", "terminal"] {
        let definition = themes.get(name).unwrap_or_else(|| panic!("{name}"));
        assert!(
            definition
                .get("colors")
                .is_some_and(|value| value.is_object())
        );
    }
    assert_eq!(
        themes
            .get("terminal")
            .and_then(|value| value.pointer("/colors/accent"))
            .and_then(|value| value.as_str()),
        Some("cyan")
    );
    assert_eq!(loaded.selected_theme(), None);
    assert!(loaded.ui_revision() >= SURFACES.len() as u64);

    for surface in SURFACES {
        let component = loaded
            .ui_component(surface)
            .unwrap_or_else(|| panic!("bundled {surface} hook"));
        assert_eq!(component.owner(), Some(first_party_owner(surface)));
    }
    let composer = surface_value(&loaded, "composer", json!({ "marker": "›" })).await;
    let composer = parse_composer_style(&composer).unwrap();
    match composer {
        ComposerStyle::Structured(config) => {
            assert_eq!(config.prompt, "");
            assert_eq!(config.tokens.prompt, "composer.prompt");
        }
        other => panic!("default composer should be structured: {other:?}"),
    }
}

#[tokio::test]
async fn bundled_preset_options_change_composer_startup_and_tool_rendering() {
    let loaded = load_default_ui_opts(
        r#"
            composer = { max_rows = 3 },
            startup = { enabled = false },
            tools = {
                diff_rows = 1,
                command_rows = 1,
                code_rows = 2,
                show_duration = false,
                hide_successful_todos = false,
            }
        "#,
    )
    .await;

    assert!(loaded.ui_component("startup").is_none());
    let composer = surface_value(&loaded, "composer", json!({})).await;
    let ComposerStyle::Structured(composer) = parse_composer_style(&composer).unwrap() else {
        panic!("bundled composer remains structured");
    };
    assert_eq!(composer.max_rows, 3);
    assert_eq!(composer.cursor, "▏");
    assert!(composer.cursor_blink);
    assert_eq!(composer.padding, Padding::new(1, 1, 1, 1));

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
        "hide_successful_todos=false keeps successful todo visible: {rendered}"
    );
    assert!(
        !rendered.contains("1.2s"),
        "show_duration=false: {rendered}"
    );
}

#[tokio::test]
async fn bundled_preset_tool_layout_overrides_are_per_tool() {
    let loaded = load_default_ui_opts(
        r#"tools = {
            shell = { layout = "individual", icon = ">" },
            read = { layout = "summary" },
        }"#,
    )
    .await;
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
    // `individual` puts each shell command on its own row; a summary layout
    // would put both on one row.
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
        preview: Preview::Text("First\n\nSecond".to_string()),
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
        preview: Preview::Text("First\n\nSecond more\n\nThird".to_string()),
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
async fn plugin_only_host_without_ui_hooks_keeps_plain_ui_without_warnings() {
    let loaded = Arc::new(
        host::load_with_home(
            None,
            vec![(
                "test.plain-plugin".to_string(),
                "return { setup = function() end }".to_string(),
            )],
            None,
        )
        .await
        .unwrap(),
    );
    for surface in SURFACES {
        assert!(loaded.ui_component(surface).is_none(), "{surface}");
    }
    let mut core = active_core();
    let mut bridge = UiBridge::new();
    bridge.sync_host(Some(loaded.clone()), &mut core);
    assert!(bridge.refresh(&mut core).await);
    let text = frame_text(&core);
    assert!(core.active_turn().is_some(), "the turn is running");
    assert!(!text.contains("ui status unavailable"), "{text}");
    assert!(!text.contains("ui: "), "{text}");
    assert!(!text.contains("⚠"), "{text}");
    assert!(
        loaded.live_diagnostics().is_empty(),
        "{:?}",
        loaded.live_diagnostics()
    );
}

#[tokio::test]
async fn each_surface_can_be_replaced_independently_by_a_plugin() {
    for surface in SURFACES {
        let source = format!(
            "return {{ setup = function()\n\
             mote.register_ui_{surface}(function(_ctx) return \"override-{surface}\" end)\n\
             end }}"
        );
        let loaded = load_ui(&[("single.lua", &source)]).await;
        assert_eq!(
            loaded
                .ui_component(surface)
                .unwrap_or_else(|| panic!("{surface} override registered"))
                .owner(),
            Some("./single.lua"),
            "{surface}"
        );
        for other in SURFACES {
            if other == surface {
                continue;
            }
            assert_eq!(
                loaded.ui_component(other).unwrap().owner(),
                Some(first_party_owner(other)),
                "{surface} override must leave {other} bundled"
            );
        }
        let value = surface_value(&loaded, surface, json!({})).await;
        assert_eq!(value, json!(format!("override-{surface}")));
        assert!(loaded.live_diagnostics().is_empty(), "{surface}");
    }
}

#[tokio::test]
async fn plugins_compose_in_spec_order_and_same_owner_last_wins() {
    let loaded = load_ui(&[
        (
            "first.lua",
            r##"return { setup = function()
                mote.register_ui_status(function(_ctx) return "first footer" end)
                mote.register_ui_tools(function(_ctx) return "first tools" end)
                mote.register_ui_messages(function(_ctx) return "first messages" end)
            end }"##,
        ),
        (
            "last.lua",
            r##"return { setup = function()
                mote.register_ui_tools(function(_ctx) return "stale tools" end)
                mote.register_ui_status(function(_ctx) return { spans = {
                    { text = "last footer theme=" .. tostring(_ctx.theme), token = "accent" },
                } } end)
                mote.register_ui_tools(function(_ctx) return "last tools" end)
            end }"##,
        ),
    ])
    .await;
    assert_eq!(
        loaded.ui_component("status").unwrap().owner(),
        Some("./last.lua")
    );
    assert_eq!(
        loaded.ui_component("tools").unwrap().owner(),
        Some("./last.lua")
    );
    assert_eq!(
        loaded.ui_component("messages").unwrap().owner(),
        Some("./first.lua")
    );
    assert_eq!(
        parse_ui_lines(&surface_value(&loaded, "tools", json!({})).await)
            .unwrap()
            .last()
            .unwrap()
            .plain_text(),
        "last tools",
        "the same owner's last registration wins"
    );
    assert_eq!(
        parse_ui_lines(&surface_value(&loaded, "messages", json!({})).await)
            .unwrap()
            .last()
            .unwrap()
            .plain_text(),
        "first messages"
    );
    assert_eq!(
        loaded.ui_component("markdown").unwrap().owner(),
        Some("mote.ui.presets")
    );

    let mut core = active_core();
    let mut bridge = UiBridge::new();
    bridge.set_theme("terminal");
    bridge.sync_host(Some(loaded.clone()), &mut core);
    bridge.refresh(&mut core).await;
    let text = composed_frame_text(&bridge, &core);
    assert!(text.contains("last footer theme=terminal"), "{text}");
    assert!(!text.contains("first footer"), "{text}");
}

#[tokio::test]
async fn inline_init_hooks_keep_priority_over_later_plugins() {
    let loaded = load_ui_files(
        r#"
mote.ui.set_theme("terminal")
mote.register_ui_picker(function(_ctx) return { text = "init picker", token = "accent" } end)
mote.register_ui_status(function(ctx)
    return { spans = { { text = "init footer " .. tostring(ctx.theme), token = "accent" } } }
end)
"#,
        r#"
        {
            setup = function()
                mote.register_ui_picker({ title = "inline setup picker" })
                mote.register_ui_status(function(_ctx)
                    return { spans = { { text = "inline setup footer", token = "accent" } } }
                end)
                mote.register_ui_tools(function(_ctx) return "inline setup tools" end)
            end,
        },
"#,
        &[(
            "late.lua",
            r#"return { setup = function()
                mote.register_ui_picker({ title = "late picker" })
                mote.register_ui_status(function(_ctx) return { text = "late footer", token = "accent" } end)
                mote.register_ui_tools(function(_ctx) return "late tools" end)
            end }"#,
        )],
    )
    .await;
    assert_eq!(loaded.selected_theme().as_deref(), Some("terminal"));
    assert_eq!(loaded.ui_component("picker").unwrap().owner(), Some("init"));
    assert_eq!(loaded.ui_component("status").unwrap().owner(), Some("init"));
    assert_eq!(
        loaded.ui_component("tools").unwrap().owner(),
        Some("./late.lua")
    );
    assert_eq!(
        parse_ui_lines(&surface_value(&loaded, "picker", json!({})).await).unwrap()[0].plain_text(),
        "init picker"
    );
    assert_eq!(
        parse_ui_lines(&surface_value(&loaded, "tools", json!({})).await)
            .unwrap()
            .last()
            .unwrap()
            .plain_text(),
        "late tools"
    );

    let mut core = active_core();
    let mut bridge = UiBridge::new();
    bridge.set_theme("terminal");
    bridge.sync_host(Some(loaded.clone()), &mut core);
    bridge.refresh(&mut core).await;
    let text = composed_frame_text(&bridge, &core);
    assert!(text.contains("init footer terminal"), "{text}");
    assert!(!text.contains("inline setup footer"), "{text}");
    assert!(!text.contains("late footer"), "{text}");
    assert!(loaded.live_diagnostics().is_empty(), "{text}");
}

#[tokio::test]
async fn ordinary_plugin_spec_can_disable_bundled_ui_hooks() {
    let dir = tempfile::tempdir().unwrap();
    let init = dir.path().join("init.lua");
    std::fs::write(
        &init,
        r#"
return {
    { dir = os.getenv("CARGO_MANIFEST_DIR"), plugins = { { "mote.ui.presets", enabled = false } } },
}
"#,
    )
    .unwrap();
    let loaded = Arc::new(
        host::load_with_home(Some(&init), bundled_ui(), None)
            .await
            .expect("UI/theme disable fixture load"),
    );
    for surface in SURFACES {
        assert!(
            loaded.ui_component(surface).is_none(),
            "disabled bundled hooks must not register {surface}"
        );
    }
    let themes = loaded.theme_definitions();
    for name in ["default-dark", "default-light", "terminal"] {
        assert!(themes.contains_key(name), "{name}");
    }
    assert!(loaded.live_diagnostics().is_empty());

    let mut core = active_core();
    let mut bridge = UiBridge::new();
    bridge.sync_host(Some(loaded.clone()), &mut core);
    assert!(bridge.refresh(&mut core).await);
    let text = composed_frame_text(&bridge, &core);
    assert!(core.active_turn().is_some(), "the turn is running");
    assert!(!text.contains("ui status unavailable"), "{text}");
    assert!(!text.contains("ui: "), "{text}");
}

#[tokio::test]
async fn failed_plugin_setup_discards_its_ui_hooks_and_reports_owner() {
    let loaded = load_ui(&[
        (
            "good.lua",
            r##"return { setup = function()
                mote.register_theme("good-theme", { colors = { accent = "#123456" } })
                mote.register_ui_status(function(_ctx) return { text = "good footer" } end)
            end }"##,
        ),
        (
            "rollback.lua",
            r##"return { setup = function()
                mote.register_ui_status(function(_ctx) return { text = "transient footer" } end)
                mote.register_theme("transient-theme", { colors = { accent = "#abcdef" } })
                error("boom")
            end }"##,
        ),
    ])
    .await;
    assert_eq!(
        loaded.ui_component("status").unwrap().owner(),
        Some("./good.lua")
    );
    assert!(loaded.theme_definitions().get("transient-theme").is_none());
    assert!(loaded.theme_definitions().get("good-theme").is_some());
    let diagnostics = diagnostics_text(&loaded);
    assert!(diagnostics.contains("./rollback.lua"), "{diagnostics}");
    assert!(diagnostics.contains("boom"), "{diagnostics}");

    let mut core = active_core();
    let mut bridge = UiBridge::new();
    bridge.set_theme("terminal");
    bridge.sync_host(Some(loaded.clone()), &mut core);
    bridge.refresh(&mut core).await;
    let text = composed_frame_text(&bridge, &core);
    assert!(text.contains("good footer"), "{text}");
    assert!(!text.contains("transient footer"), "{text}");
}

#[tokio::test]
async fn status_hook_override_preserves_widgets_editor_tool_views_and_theme_switching() {
    let loaded = load_ui(&[(
        "footer.lua",
        r##"return { setup = function()
            local calls = 0
            mote.register_ui_status(function(ctx)
                if ctx.pending_input ~= nil or ctx.partial_reply ~= nil then
                    error("sensitive prompt data reached status hook")
                end
                calls = calls + 1
                local token = ctx.theme == "default-light" and "success" or "accent"
                return { spans = {
                    { text = "footer theme=" .. tostring(ctx.theme) .. " calls=" .. calls, token = token },
                } }
            end)
            mote.register_editor(function(_input)
                return { handled = true, ops = {} }
            end)
            mote.register_tool("custom-tool", function(_call) return "ok" end)
            mote.register_view({
                id = "custom-tool-view",
                area = "above-composer",
                focusable = false,
                render = function(arg)
                    return { lines = { "custom-tool-view theme=" .. tostring(arg.theme) } }
                end,
            })
        end }"##,
    )])
    .await;
    assert_eq!(
        loaded
            .selected_editor()
            .map(|editor| editor.owner)
            .as_deref(),
        Some("./footer.lua")
    );
    assert!(
        loaded
            .tool_definitions()
            .iter()
            .any(|tool| tool.name == "custom-tool")
    );

    let mut core = active_core();
    let mut bridge = UiBridge::new();
    bridge.set_theme("default-dark");
    bridge.sync_host(Some(loaded.clone()), &mut core);
    assert!(bridge.refresh(&mut core).await);
    let dark = composed_frame_text(&bridge, &core);
    assert!(
        dark.contains("⠋"),
        "bundled spinner widget survived:\n{dark}"
    );
    assert!(
        dark.contains("↳ 1. follow up"),
        "bundled queue widget survived:\n{dark}"
    );
    assert!(
        dark.contains("custom-tool-view theme=default-dark"),
        "{dark}"
    );
    assert!(dark.contains("footer theme=default-dark calls=1"), "{dark}");
    let dark_lines = bridge.compose_live_frame(&core);
    let dark_footer = dark_lines
        .iter()
        .find(|line| line.plain_text().contains("footer theme="))
        .unwrap();
    assert_eq!(dark_footer.spans[0].token, Token::new("accent"));

    // Redraws with identical footer inputs reuse the previous callback output.
    bridge.mark_dirty();
    assert!(bridge.refresh(&mut core).await);
    let stable = composed_frame_text(&bridge, &core);
    assert!(
        stable.contains("footer theme=default-dark calls=1"),
        "{stable}"
    );
    assert!(stable.contains("⠋"), "{stable}");

    bridge.set_theme("default-light");
    assert!(
        bridge.refresh(&mut core).await,
        "theme change invalidates frame"
    );
    let light = composed_frame_text(&bridge, &core);
    assert!(light.contains("⠋"), "{light}");
    assert!(
        light.contains("custom-tool-view theme=default-light"),
        "{light}"
    );
    assert!(
        light.contains("footer theme=default-light calls=2"),
        "{light}"
    );
    assert!(!light.contains("default-dark"), "{light}");
    let light_lines = bridge.compose_live_frame(&core);
    let light_footer = light_lines
        .iter()
        .find(|line| line.plain_text().contains("footer theme="))
        .unwrap();
    assert_eq!(light_footer.spans[0].token, Token::new("success"));
    assert_eq!(
        loaded
            .selected_editor()
            .map(|editor| editor.owner)
            .as_deref(),
        Some("./footer.lua")
    );
}

#[tokio::test]
async fn invalid_hook_output_falls_back_with_diagnostic_and_reload_recovers() {
    let broken = load_ui(&[(
        "broken.lua",
        r##"return { setup = function()
            mote.register_ui_status(function(_ctx) return { spans = "not an array" } end)
            mote.register_editor(function(_input)
                return { handled = true, ops = {} }
            end)
            mote.register_view({
                id = "independent-widget",
                area = "above-composer",
                render = function(_arg) return { lines = { "independent widget" } } end,
            })
        end }"##,
    )])
    .await;
    let mut core = active_core();
    let mut bridge = UiBridge::new();
    bridge.set_theme("default-dark");
    bridge.sync_host(Some(broken.clone()), &mut core);
    bridge.refresh(&mut core).await;
    let text = composed_frame_text(&bridge, &core);
    assert!(
        text.contains("ui status unavailable — showing plain status"),
        "{text}"
    );
    assert!(text.contains("independent widget"), "{text}");
    assert!(text.contains("⠋"), "{text}");
    let diagnostics = diagnostics_text(&broken);
    assert_eq!(
        diagnostics
            .matches("ui.status callback returned invalid data")
            .count(),
        1,
        "{diagnostics}"
    );
    assert!(diagnostics.contains("./broken.lua"), "{diagnostics}");
    assert!(
        diagnostics.contains("styled line 'spans' must be an array"),
        "{diagnostics}"
    );
    assert_eq!(
        broken
            .selected_editor()
            .map(|editor| editor.owner)
            .as_deref(),
        Some("./broken.lua")
    );
    // Survives another refresh without duplicating the same diagnostic.
    bridge.mark_dirty();
    bridge.refresh(&mut core).await;
    assert_eq!(
        diagnostics_text(&broken)
            .matches("ui.status callback returned invalid data")
            .count(),
        1
    );

    let recovered = load_ui(&[(
        "recovered.lua",
        r##"return { setup = function()
            mote.register_ui_status(function(_ctx) return { text = "recovered footer", token = "success" } end)
            mote.register_view({
                id = "independent-widget",
                area = "above-composer",
                render = function(_arg) return { lines = { "recovered widget" } } end,
            })
        end }"##,
    )])
    .await;
    bridge.sync_host(Some(recovered.clone()), &mut core);
    bridge.refresh(&mut core).await;
    let text = composed_frame_text(&bridge, &core);
    assert!(text.contains("recovered footer"), "{text}");
    assert!(text.contains("recovered widget"), "{text}");
    assert!(!text.contains("ui status unavailable"), "{text}");
    assert!(!diagnostics_text(&recovered).contains("ui.status callback failed"));
    assert!(!diagnostics_text(&recovered).contains("invalid data"));
}

#[test]
fn structured_ui_lines_parse_strictly_into_typed_components() {
    let lines = parse_ui_lines(&json!({
        "lines": [
            "plain\nline two",
            { "type": "spacer" },
            {
                "spans": [
                    { "text": "bold", "token": "accent", "attributes": { "bold": true, "underline": true }, "background": "composer.border" },
                    { "text": " plain" },
                ],
                "alignment": "center",
                "padding": { "left": 2, "right": 3 },
                "background": "surface",
            },
            { "label": "label", "status": "running", "token": "tool.running" },
        ]
    }))
    .unwrap();
    assert_eq!(lines.len(), 5);
    assert_eq!(lines[0], StyledLine::plain("plain"));
    assert_eq!(lines[1], StyledLine::plain("line two"));
    assert_eq!(lines[2], StyledLine::plain(""));
    assert_eq!(lines[3].alignment, Alignment::Center);
    assert_eq!(lines[3].padding, Padding::horizontal(2, 3));
    assert_eq!(lines[3].background, Some(Token::new("surface")));
    assert_eq!(
        lines[3].spans,
        vec![
            Span::new("bold", Token::new("accent"))
                .with_attributes(Attributes {
                    bold: true,
                    underline: true,
                    ..Attributes::NONE
                })
                .with_background("composer.border"),
            Span::new(" plain", Token::default()),
        ]
    );
    assert_eq!(lines[4].plain_text(), "label  running");
    assert_eq!(lines[4].spans[0].token, Token::new("tool.running"));

    assert_eq!(
        parse_ui_lines(&json!(true)).unwrap_err(),
        "ui component returned a boolean"
    );
    assert_eq!(
        parse_ui_lines(&serde_json::Value::Null).unwrap_err(),
        "ui component returned nil"
    );
    assert_eq!(
        parse_ui_lines(&json!({ "spans": "bad" })).unwrap_err(),
        "styled line 'spans' must be an array"
    );
    assert_eq!(
        parse_ui_lines(&json!({ "spans": [{ "token": "accent" }] })).unwrap_err(),
        "styled line span 0 needs text or a string"
    );
    assert!(
        parse_ui_lines(&json!({ "unexpected": 1 }))
            .unwrap_err()
            .contains("needs spans, text, label, title, heading, lines or blank")
    );
}

#[tokio::test]
async fn public_ui_hooks_accept_callbacks_and_static_tables() {
    let loaded = load_ui(&[(
        "api.lua",
        r#"return { setup = function()
            assert(type(mote.ui) == "table", "mote.ui table")
            for _, name in ipairs({"composer", "messages", "tools", "status", "picker", "markdown"}) do
                assert(type(mote["register_ui_" .. name]) == "function", "mote.register_ui_" .. name)
            end
            mote.register_ui_markdown(function(_ctx) return "markdown from callback" end)
            mote.register_ui_composer({ prompt = "custom-prompt" })
        end }"#,
    )])
    .await;
    assert!(
        loaded.live_diagnostics().is_empty(),
        "{}",
        diagnostics_text(&loaded)
    );
    assert_eq!(
        loaded.ui_component("markdown").unwrap().owner(),
        Some("./api.lua")
    );
    assert_eq!(
        parse_ui_lines(&surface_value(&loaded, "markdown", json!({})).await).unwrap()[0]
            .plain_text(),
        "markdown from callback"
    );
    assert_eq!(
        loaded.ui_component("composer").unwrap().owner(),
        Some("./api.lua")
    );
    assert_eq!(
        surface_value(&loaded, "composer", json!({})).await,
        json!({ "prompt": "custom-prompt" })
    );
}

/// A status hook gets the count, or why there is none.
#[tokio::test]
async fn status_hook_sees_why_the_context_is_unknown() {
    let loaded = load_ui(&[(
        "context.lua",
        r#"return { setup = function()
            mote.register_ui_status(function(ctx)
                return { lines = { tostring(ctx.context_used) .. " " .. tostring(ctx.context_unknown) } }
            end)
        end }"#,
    )])
    .await;
    let mut core = active_core();
    let mut bridge = UiBridge::new();
    bridge.sync_host(Some(loaded.clone()), &mut core);
    for (used, unknown, shown) in [
        (Some(42), None, "42 nil"),
        (None, Some("compacted"), "nil compacted"),
    ] {
        bridge.set_appearance(SessionAppearance {
            context_used: used,
            context_unknown: unknown,
            ..SessionAppearance::default()
        });
        bridge.refresh(&mut core).await;
        let composed = composed_frame_text(&bridge, &core);
        assert!(composed.contains(shown), "{composed}");
    }
}
