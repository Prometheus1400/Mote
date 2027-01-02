//! Appearance boundary checks for embedded theme assets and independent UI
//! hooks: registration through ordinary plugin specs, precedence and same
//! owner replacement, inline init priority, setup rollback, invalid callback
//! output fallback and reload, independent themes and widgets, and typed
//! parsing of structured lines.

use std::sync::Arc;

use serde_json::{Value, json};

use mote::contracts::{Phase, Snapshot};
use mote::extensions::assets::BundledSources;
use mote::extensions::host::{self, Loaded};
use mote::terminal::frontend::session_port::SessionAppearance;
use mote::terminal::frontend::ui::UiBridge;
use mote::terminal::frontend::views::parse_ui_lines;
use mote::terminal::{Alignment, Attributes, Padding, Span, StyledLine, TerminalCore, Token};

const UI_OWNERS: [&str; 3] = [
    "bundled.theme.default-dark",
    "bundled.theme.default-light",
    "bundled.theme.terminal",
];

const SURFACES: [host::UiSurface; 5] = [
    host::UiSurface::Composer,
    host::UiSurface::Messages,
    host::UiSurface::Tools,
    host::UiSurface::Status,
    host::UiSurface::Picker,
];

const LOOK: (&str, &str) = ("look.lua", include_str!("fixtures/look.lua"));

fn bundled_ui() -> Vec<(String, String)> {
    BundledSources::embedded_only().specs_for(&UI_OWNERS)
}

/// Loads `files` after a look that has a hook for each surface.
async fn load_ui_files(
    init_prefix: &str,
    extra_specs: &str,
    files: &[(&str, &str)],
) -> Arc<Loaded> {
    let dir = tempfile::tempdir().unwrap();
    let mut specs = String::new();
    for (index, (name, source)) in [&LOOK].into_iter().chain(files).enumerate() {
        std::fs::write(dir.path().join(name), source).unwrap();
        specs.push_str(&format!("\"./{name}\",\n"));
        if index == 0 {
            specs.push_str("{ name = os.getenv(\"CARGO_MANIFEST_DIR\") .. \"/tests/fixtures/activity_views.lua\" },\n");
            specs.push_str(extra_specs);
        }
    }
    let init = dir.path().join("init.lua");
    std::fs::write(&init, format!("{init_prefix}\nreturn {{\n{specs}}}\n")).unwrap();
    Arc::new(
        host::load_with_home(Some(&init), bundled_ui(), None)
            .await
            .expect("UI/theme fixture load"),
    )
}

async fn load_ui(plugins: &[(&str, &str)]) -> Arc<Loaded> {
    load_ui_files("", "", plugins).await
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
            kind: mote::contracts::PendingKind::FollowUp { held: false },
            text: "follow up".to_string(),
            chips: Vec::new(),
        }],
        partial_reply: String::new(),
        partial_thinking: String::new(),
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

async fn surface_value(loaded: &Loaded, surface: host::UiSurface, arg: Value) -> Value {
    let component = loaded
        .ui_component(surface)
        .unwrap_or_else(|| panic!("{} hook registered", surface));
    loaded
        .invoke_ui_component(&component, vec![arg], None)
        .await
        .unwrap_or_else(|error| panic!("{surface} hook invocation failed: {error:?}"))
}

#[tokio::test]
async fn embedded_themes_load_beside_a_look_with_every_hook() {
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
        assert_eq!(component.owner(), Some("./look.lua"));
    }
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
             mote.ui.register_{surface}(function(_ctx) return \"override-{surface}\" end)\n\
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
                Some("./look.lua"),
                "{surface} override must leave {other} alone"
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
                mote.ui.register_status(function(_ctx) return "first footer" end)
                mote.ui.register_tools(function(_ctx) return "first tools" end)
                mote.ui.register_messages(function(_ctx) return "first messages" end)
            end }"##,
        ),
        (
            "last.lua",
            r##"return { setup = function()
                mote.ui.register_tools(function(_ctx) return "stale tools" end)
                mote.ui.register_status(function(_ctx) return { spans = {
                    { text = "last footer theme=" .. tostring(_ctx.theme), token = "accent" },
                } } end)
                mote.ui.register_tools(function(_ctx) return "last tools" end)
            end }"##,
        ),
    ])
    .await;
    assert_eq!(
        loaded
            .ui_component(host::UiSurface::Status)
            .unwrap()
            .owner(),
        Some("./last.lua")
    );
    assert_eq!(
        loaded.ui_component(host::UiSurface::Tools).unwrap().owner(),
        Some("./last.lua")
    );
    assert_eq!(
        loaded
            .ui_component(host::UiSurface::Messages)
            .unwrap()
            .owner(),
        Some("./first.lua")
    );
    assert_eq!(
        parse_ui_lines(&surface_value(&loaded, host::UiSurface::Tools, json!({})).await)
            .unwrap()
            .last()
            .unwrap()
            .plain_text(),
        "last tools",
        "the same owner's last registration wins"
    );
    assert_eq!(
        parse_ui_lines(&surface_value(&loaded, host::UiSurface::Messages, json!({})).await)
            .unwrap()
            .last()
            .unwrap()
            .plain_text(),
        "first messages"
    );
    assert_eq!(
        loaded
            .ui_component(host::UiSurface::Picker)
            .unwrap()
            .owner(),
        Some("./look.lua")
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
mote.ui.register_picker(function(_ctx) return { text = "init picker", token = "accent" } end)
mote.ui.register_status(function(ctx)
    return { spans = { { text = "init footer " .. tostring(ctx.theme), token = "accent" } } }
end)
"#,
        r#"
        {
            setup = function()
                mote.ui.register_picker({ title = "inline setup picker" })
                mote.ui.register_status(function(_ctx)
                    return { spans = { { text = "inline setup footer", token = "accent" } } }
                end)
                mote.ui.register_tools(function(_ctx) return "inline setup tools" end)
            end,
        },
"#,
        &[(
            "late.lua",
            r#"return { setup = function()
                mote.ui.register_picker({ title = "late picker" })
                mote.ui.register_status(function(_ctx) return { text = "late footer", token = "accent" } end)
                mote.ui.register_tools(function(_ctx) return "late tools" end)
            end }"#,
        )],
    )
    .await;
    assert_eq!(loaded.selected_theme().as_deref(), Some("terminal"));
    assert_eq!(
        loaded
            .ui_component(host::UiSurface::Picker)
            .unwrap()
            .owner(),
        Some("init")
    );
    assert_eq!(
        loaded
            .ui_component(host::UiSurface::Status)
            .unwrap()
            .owner(),
        Some("init")
    );
    assert_eq!(
        loaded.ui_component(host::UiSurface::Tools).unwrap().owner(),
        Some("./late.lua")
    );
    assert_eq!(
        parse_ui_lines(&surface_value(&loaded, host::UiSurface::Picker, json!({})).await).unwrap()
            [0]
        .plain_text(),
        "init picker"
    );
    assert_eq!(
        parse_ui_lines(&surface_value(&loaded, host::UiSurface::Tools, json!({})).await)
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
async fn a_spec_can_disable_a_look() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(LOOK.0), LOOK.1).unwrap();
    let init = dir.path().join("init.lua");
    std::fs::write(
        &init,
        r#"
return {
    { "./look.lua", enabled = false },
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
                mote.ui.register_theme("good-theme", { colors = { accent = "#123456" } })
                mote.ui.register_status(function(_ctx) return { text = "good footer" } end)
            end }"##,
        ),
        (
            "rollback.lua",
            r##"return { setup = function()
                mote.ui.register_status(function(_ctx) return { text = "transient footer" } end)
                mote.ui.register_theme("transient-theme", { colors = { accent = "#abcdef" } })
                error("boom")
            end }"##,
        ),
    ])
    .await;
    assert_eq!(
        loaded
            .ui_component(host::UiSurface::Status)
            .unwrap()
            .owner(),
        Some("./good.lua")
    );
    assert!(!loaded.theme_definitions().contains_key("transient-theme"));
    assert!(loaded.theme_definitions().contains_key("good-theme"));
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
            mote.ui.register_status(function(ctx)
                if ctx.pending_input ~= nil or ctx.partial_reply ~= nil then
                    error("sensitive prompt data reached status hook")
                end
                calls = calls + 1
                local token = ctx.theme == "default-light" and "success" or "accent"
                return { spans = {
                    { text = "footer theme=" .. tostring(ctx.theme) .. " calls=" .. calls, token = token },
                } }
            end)
            mote.ui.register_editor(function(_input)
                return { handled = true, ops = {} }
            end)
            mote.tools.register("custom-tool", function(_call) return "ok" end)
            mote.ui.register_view({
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
    assert!(dark.contains("⠋"), "spinner widget survived:\n{dark}");
    assert!(
        dark.contains("↳ 1. follow up"),
        "queue widget survived:\n{dark}"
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
            mote.ui.register_status(function(_ctx) return { spans = "not an array" } end)
            mote.ui.register_editor(function(_input)
                return { handled = true, ops = {} }
            end)
            mote.ui.register_view({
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
            mote.ui.register_status(function(_ctx) return { text = "recovered footer", token = "success" } end)
            mote.ui.register_view({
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

/// A reload stops what the old plugins are drawing. That is not their failure,
/// so nobody is told about it.
#[tokio::test]
async fn a_drawing_that_a_reload_stops_is_not_a_failure() {
    let loaded = load_ui(&[(
        "slow.lua",
        r##"return { setup = function()
            local started = 0
            mote.extensions.export("started", function() return started end)
            local function slow() started = started + 1; mote.promise():wait(60000) end
            mote.ui.register_status(slow)
            mote.ui.register_layout(slow)
            mote.ui.register_shown(slow)
            mote.ui.register_view({ id = "slow", area = "above-composer", render = slow })
        end }"##,
    )])
    .await;
    let mut core = active_core();
    let mut bridge = UiBridge::new();
    bridge.sync_host(Some(loaded.clone()), &mut core);
    let reload = async {
        // Each surface is asked after the one before it.
        for _ in 0..200 {
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
            loaded.host.bump_generation();
        }
    };
    tokio::select! {
        _ = bridge.refresh(&mut core) => {}
        _ = reload => panic!("the refresh never ended"),
    }
    assert_eq!(diagnostics_text(&loaded), "");
    assert_eq!(core.take_notice_effects().len(), 0);
}

#[test]
fn structured_ui_lines_parse_strictly_into_typed_components() {
    let lines = parse_ui_lines(&json!({
        "lines": [
            "plain\nline two",
            { "type": "blank" },
            {
                "spans": [
                    { "text": "bold", "token": "accent", "attributes": { "bold": true, "underline": true }, "background": "composer.border" },
                    { "text": " plain" },
                ],
                "alignment": "center",
                "padding": { "left": 2, "right": 3 },
                "background": "surface",
            },
            { "text": "label", "status": "running", "token": "tool.running" },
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
        parse_ui_lines(&json!(true)).unwrap_err().to_string(),
        "ui component returned a boolean"
    );
    assert_eq!(
        parse_ui_lines(&serde_json::Value::Null)
            .unwrap_err()
            .to_string(),
        "ui component returned nil"
    );
    assert_eq!(
        parse_ui_lines(&json!({ "spans": "bad" }))
            .unwrap_err()
            .to_string(),
        "styled line 'spans' must be an array"
    );
    assert_eq!(
        parse_ui_lines(&json!({ "spans": [{ "token": "accent" }] }))
            .unwrap_err()
            .to_string(),
        "styled line span 0 needs text or a string"
    );
    assert!(
        parse_ui_lines(&json!({ "unexpected": 1 }))
            .unwrap_err()
            .to_string()
            .contains("unknown field \"unexpected\"")
    );
}

#[tokio::test]
async fn public_ui_hooks_accept_callbacks_and_static_tables() {
    let loaded = load_ui(&[(
        "api.lua",
        r#"return { setup = function()
            assert(type(mote.ui) == "table", "mote.ui table")
            for _, name in ipairs({"composer", "messages", "agent_message", "tools", "tool_group",
                                   "startup", "status", "picker", "markdown", "transcript",
                                   "notice", "shown", "layout"}) do
                assert(type(mote.ui["register_" .. name]) == "function", "mote.ui.register_" .. name)
            end
            mote.ui.register_markdown(function(_ctx) return "markdown from callback" end)
            mote.ui.register_composer({ prompt = "custom-prompt" })
        end }"#,
    )])
    .await;
    assert!(
        loaded.live_diagnostics().is_empty(),
        "{}",
        diagnostics_text(&loaded)
    );
    assert_eq!(
        loaded
            .ui_component(host::UiSurface::Markdown)
            .unwrap()
            .owner(),
        Some("./api.lua")
    );
    assert_eq!(
        parse_ui_lines(&surface_value(&loaded, host::UiSurface::Markdown, json!({})).await)
            .unwrap()[0]
            .plain_text(),
        "markdown from callback"
    );
    assert_eq!(
        loaded
            .ui_component(host::UiSurface::Composer)
            .unwrap()
            .owner(),
        Some("./api.lua")
    );
    assert_eq!(
        surface_value(&loaded, host::UiSurface::Composer, json!({})).await,
        json!({ "prompt": "custom-prompt" })
    );
}

#[tokio::test]
async fn fixed_surfaces_round_trip_while_tool_names_and_view_areas_stay_open() {
    for surface in host::UiSurface::ALL {
        assert_eq!(host::UiSurface::parse(surface.as_str()), Some(surface));
        assert_eq!(
            format!("register_{}", surface.as_str()),
            format!("register_{}", surface)
        );
    }
    assert_eq!(host::UiSurface::parse("custom-detail"), None);

    let loaded = load_ui(&[(
        "open-names.lua",
        r#"return { setup = function()
            mote.ui.register_tool_detail("custom/tool", function() return "detail" end)
            mote.ui.register_view({ id = "raw-area", area = "custom/plugin-area", render = function() return "view" end })
        end }"#,
    )])
    .await;
    let details = loaded.tool_detail_components("custom/tool");
    assert_eq!(details.len(), 1);
    assert_eq!(details[0].owner(), Some("./open-names.lua"));
    assert_eq!(loaded.tool_detail_components("custom").len(), 0);
    assert_eq!(
        loaded
            .view_registrations()
            .iter()
            .find(|view| view.view_id == "raw-area")
            .map(|view| view.area.as_str()),
        Some("custom/plugin-area")
    );
}

/// A status hook gets the count, or why there is none.
#[tokio::test]
async fn status_hook_sees_why_the_context_is_unknown() {
    let loaded = load_ui(&[(
        "context.lua",
        r#"return { setup = function()
            mote.ui.register_status(function(ctx)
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
