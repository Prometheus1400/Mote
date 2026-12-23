//! Phase 8C appearance boundary checks: embedded theme/style assets,
//! transactional theme/style registration and selection, structured std
//! style components with individual inheritance, the footer style seam, and
//! readable diagnostics/fallback without disturbing independent widgets,
//! editors, tools or custom views.

use std::path::Path;
use std::sync::Arc;

use serde_json::json;

use mote::contracts::{Phase, Snapshot};
use mote::extensions::assets::BundledSources;
use mote::extensions::host::{self, Loaded, ResolvedStyle};
use mote::terminal::frontend::composer::parse_composer_style;
use mote::terminal::frontend::ui::UiBridge;
use mote::terminal::frontend::views::parse_style_lines;
use mote::terminal::{Alignment, Attributes, Padding, Span, StyledLine, TerminalCore, Token};

const UI_OWNERS: [&str; 5] = [
    "bundled.status",
    "bundled.theme.default-dark",
    "bundled.theme.default-light",
    "bundled.theme.terminal",
    "bundled.style.default",
];

fn bundled_ui() -> Vec<(String, String)> {
    BundledSources::embedded_only().specs_for(&UI_OWNERS)
}

async fn load_ui(plugin: Option<(&str, &str)>) -> Arc<Loaded> {
    let mut specs = bundled_ui();
    if let Some((owner, source)) = plugin {
        specs.push((owner.to_string(), source.to_string()));
    }
    Arc::new(
        host::load_with_home(None, specs, None)
            .await
            .expect("style/theme fixture load"),
    )
}

async fn load_ui_with_init(init: &Path, plugin: Option<(&str, &str)>) -> Arc<Loaded> {
    let mut specs = bundled_ui();
    if let Some((owner, source)) = plugin {
        specs.push((owner.to_string(), source.to_string()));
    }
    Arc::new(
        host::load_with_home(Some(init), specs, None)
            .await
            .expect("style/theme init fixture load"),
    )
}

fn active_core() -> TerminalCore {
    let mut core = TerminalCore::new(80, 24);
    core.on_attached(Snapshot {
        session: Some("appearance-fixture".to_string()),
        turn: Some(1),
        phase: Phase::Running,
        step: 2,
        attempt: 1,
        through: 0,
        confirmed_through: 0,
        pending_input: vec!["follow up".to_string()],
        partial_reply: String::new(),
        provisional_tool: None,
        calls: Vec::new(),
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

#[tokio::test]
async fn embedded_ui_assets_define_themes_and_default_style_without_disk() {
    let sources = BundledSources::embedded_only();
    assert!(sources.is_embedded_only());
    for owner in [
        "bundled.theme.default-dark",
        "bundled.theme.default-light",
        "bundled.theme.terminal",
        "bundled.style.default",
    ] {
        let source = sources.source_for(owner).expect("embedded UI asset");
        assert!(!source.trim().is_empty(), "{owner}");
    }
    let loaded = load_ui(None).await;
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
    assert_eq!(loaded.selected_style(), None);

    let default = loaded.resolve_style("default").expect("bundled default");
    assert_eq!(default.root, "default");
    for component in [
        "composer", "messages", "tools", "status", "picker", "markdown",
    ] {
        assert!(default.components.contains_key(component), "{component}");
    }
    let composer = loaded
        .invoke_style_component(
            default.components.get("composer").unwrap(),
            vec![json!({ "marker": "›" })],
            None,
        )
        .await
        .unwrap();
    let composer = parse_composer_style(&composer).unwrap();
    match composer {
        mote::terminal::frontend::composer::ComposerStyle::Structured(config) => {
            assert_eq!(config.prompt, "›");
            assert_eq!(config.tokens.prompt, "composer.prompt");
        }
        other => panic!("default composer should be structured: {other:?}"),
    }
}

#[tokio::test]
async fn plugin_only_host_without_styles_keeps_plain_ui_without_warnings() {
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
    assert!(!loaded.has_registered_styles());
    let mut core = active_core();
    let mut bridge = UiBridge::new();
    bridge.sync_host(Some(loaded.clone()), &mut core);
    assert!(bridge.refresh(&mut core).await);
    let text = frame_text(&core);
    assert!(text.contains("running"), "{text}");
    assert!(!text.contains("style unavailable"), "{text}");
    assert!(!text.contains("⚠"), "{text}");
    assert!(
        loaded.live_diagnostics().is_empty(),
        "{:?}",
        loaded.live_diagnostics()
    );
}

#[tokio::test]
async fn init_luau_can_register_and_select_theme_and_style_before_plugins_commit() {
    let dir = tempfile::tempdir().unwrap();
    let init = dir.path().join("init.luau");
    std::fs::write(
        &init,
        r#"
mote.theme("terminal")
mote.register_style("init-style", {
    extends = "default",
    picker = function(ctx) return { text = "init picker", token = "accent" } end,
})
mote.style("late-style")
"#,
    )
    .unwrap();
    let loaded = load_ui_with_init(
        &init,
        Some((
            "test.late-style",
            r#"return { setup = function()
                mote.register_style("late-style", {
                    extends = "default",
                    status = function(ctx)
                        return { text = "late footer " .. tostring(ctx.theme), token = "accent" }
                    end,
                })
            end }"#,
        )),
    )
    .await;
    assert_eq!(loaded.selected_theme().as_deref(), Some("terminal"));
    assert_eq!(loaded.selected_style().as_deref(), Some("late-style"));
    let late = loaded.resolve_style("late-style").unwrap();
    assert_eq!(late.root, "default");
    assert_eq!(late.components.len(), 6, "all default components inherited");
    let init_style = loaded.resolve_style("init-style").unwrap();
    let picker = loaded
        .invoke_style_component(init_style.components.get("picker").unwrap(), vec![], None)
        .await
        .unwrap();
    assert_eq!(
        parse_style_lines(&picker).unwrap()[0].plain_text(),
        "init picker"
    );

    let mut core = active_core();
    let mut bridge = UiBridge::new();
    bridge.set_theme("terminal");
    bridge.sync_host(Some(loaded.clone()), &mut core);
    bridge.refresh(&mut core).await;
    let text = composed_frame_text(&bridge, &core);
    assert!(text.contains("late footer terminal"), "{text}");
}

#[tokio::test]
async fn substantially_different_style_outputs_typed_lines_and_inherits_individually() {
    let loaded = load_ui(Some((
        "test.blade-style",
        r#"return { setup = function()
            mote.register_style("blade", {
                extends = "default",
                composer = function(ctx)
                    return {
                        spans = {
                            { text = "blade composer", token = "accent", attributes = { bold = true } },
                        },
                        alignment = "center",
                        padding = { left = 1, right = 2 },
                        background = "composer.border",
                    }
                end,
                messages = function(ctx)
                    return { lines = {
                        { text = "user", token = "message.user" },
                        { type = "blank" },
                        { spans = {
                            { text = tostring(ctx.role) .. ":", token = "message.user" },
                            { text = tostring(ctx.text), token = "message.assistant" },
                        } },
                    } }
                end,
                status = function(ctx)
                    return {
                        spans = {
                            { text = "BLADE[" .. tostring(ctx.theme) .. "] ", token = "accent" },
                            { text = "typed footer", token = "text.muted" },
                        },
                        alignment = "right",
                        padding = { left = 2, right = 1 },
                        background = "surface",
                    }
                end,
            })
            mote.style("blade")
        end }"#,
    )))
    .await;
    let blade = loaded.resolve_style("blade").unwrap();
    assert_eq!(blade.root, "default");
    assert_eq!(blade.components.len(), 6);

    let composer_value = loaded
        .invoke_style_component(
            blade.components.get("composer").unwrap(),
            vec![json!({ "marker": ">" })],
            None,
        )
        .await
        .unwrap();
    let composer = parse_style_lines(&composer_value).unwrap();
    assert_eq!(composer.len(), 1);
    assert_eq!(composer[0].alignment, Alignment::Center);
    assert_eq!(composer[0].padding, Padding::horizontal(1, 2));
    assert_eq!(composer[0].background, Some(Token::new("composer.border")));
    assert!(composer[0].spans[0].attributes.bold);
    assert_eq!(composer[0].spans[0].token, Token::new("accent"));

    let messages_value = loaded
        .invoke_style_component(
            blade.components.get("messages").unwrap(),
            vec![json!({ "role": "assistant", "text": "hello" })],
            None,
        )
        .await
        .unwrap();
    let messages = parse_style_lines(&messages_value).unwrap();
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[1].plain_text(), "");
    assert_eq!(messages[2].plain_text(), "assistant:hello");
    assert_eq!(messages[2].spans[1].token, Token::new("message.assistant"));

    // Markdown/tools/picker remain inherited from `default` unchanged.
    let inherited = default_tools_line(&loaded, &blade).await;
    assert_eq!(inherited.plain_text(), "⠹ grep src/main.rs · 2 lines");
    assert_eq!(inherited.spans[0].token, Token::new("tool.running"));
    assert_eq!(inherited.spans[1].token, Token::new("tool.name"));
    assert_eq!(inherited.spans[3].token, Token::new("tool.argument"));
    for (status, glyph, token) in [
        ("success", "✓", "tool.success"),
        ("error", "✗", "tool.error"),
        ("interrupted", "⊘", "text.muted"),
        ("unresolved", "?", "text.muted"),
    ] {
        let value = loaded
            .invoke_style_component(
                blade.components.get("tools").unwrap(),
                vec![json!({
                    "name": "shell",
                    "status": status,
                    "argument": "cargo test",
                    "exit": "exit 0",
                    "summary": "distinct summary",
                    "nested": false,
                })],
                None,
            )
            .await
            .unwrap();
        let line = parse_style_lines(&value).unwrap().remove(0);
        assert!(
            line.plain_text()
                .starts_with(&format!("{glyph} shell cargo test · exit 0")),
            "{status}: {}",
            line.plain_text()
        );
        assert_eq!(line.spans[0].token, Token::new(token));
    }

    let mut core = active_core();
    let mut bridge = UiBridge::new();
    bridge.set_theme("terminal");
    bridge.sync_host(Some(loaded.clone()), &mut core);
    bridge.refresh(&mut core).await;
    let frame = bridge.compose_live_frame(&core);
    let footer = frame
        .iter()
        .find(|line| line.plain_text().contains("BLADE[terminal]"))
        .expect("styled footer rendered");
    assert_eq!(footer.alignment, Alignment::Right);
    assert_eq!(footer.padding, Padding::horizontal(2, 1));
    assert_eq!(footer.background, Some(Token::new("surface")));
    assert_eq!(footer.spans[0].token, Token::new("accent"));
    assert_eq!(footer.spans[1].token, Token::new("text.muted"));
}

async fn default_tools_line(loaded: &Loaded, style: &ResolvedStyle) -> StyledLine {
    let value = loaded
        .invoke_style_component(
            style.components.get("tools").unwrap(),
            vec![json!({
                "name": "grep",
                "status": "running",
                "argument": "src/main.rs",
                "summary": "2 lines",
                "nested": false,
            })],
            None,
        )
        .await
        .unwrap();
    parse_style_lines(&value).unwrap().remove(0)
}

#[tokio::test]
async fn footer_override_preserves_widgets_editor_tool_view_and_switches_theme() {
    let loaded = load_ui(Some((
        "test.footer-style",
        r#"return { setup = function()
            local calls = 0
            mote.register_style("footer-only", {
                extends = "default",
                status = function(ctx)
                    if ctx.pending_input ~= nil or ctx.partial_reply ~= nil then
                        error("sensitive prompt data reached status style")
                    end
                    calls = calls + 1
                    local token = ctx.theme == "default-light" and "success" or "accent"
                    return { spans = {
                        { text = "footer theme=" .. tostring(ctx.theme) .. " calls=" .. calls, token = token },
                    } }
                end,
            })
            mote.style("footer-only")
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
        end }"#,
    )))
    .await;
    assert_eq!(
        loaded
            .selected_editor()
            .map(|editor| editor.owner)
            .as_deref(),
        Some("test.footer-style")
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
        dark.contains("⧗ 1. follow up"),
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

    // Redraws and spinner ticks with identical footer inputs reuse both the
    // resolved style and the previous callback output.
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
        Some("test.footer-style")
    );
}

#[tokio::test]
async fn invalid_style_output_falls_back_with_diagnostic_and_reload_recovers() {
    let broken = load_ui(Some((
        "test.broken-style",
        r#"return { setup = function()
            mote.register_style("broken", {
                extends = "default",
                status = function(_ctx) return { spans = "not an array" } end,
            })
            mote.style("broken")
            mote.register_editor(function(_input)
                return { handled = true, ops = {} }
            end)
            mote.register_view({
                id = "independent-widget",
                area = "above-composer",
                render = function(_arg) return { lines = { "independent widget" } } end,
            })
        end }"#,
    )))
    .await;
    let mut core = active_core();
    let mut bridge = UiBridge::new();
    bridge.set_theme("default-dark");
    bridge.sync_host(Some(broken.clone()), &mut core);
    bridge.refresh(&mut core).await;
    let text = composed_frame_text(&bridge, &core);
    assert!(text.contains("style unavailable"), "{text}");
    assert!(text.contains("independent widget"), "{text}");
    assert!(text.contains("⠋"), "{text}");
    let diagnostics = diagnostics_text(&broken);
    assert_eq!(
        diagnostics.matches("returned invalid data").count(),
        1,
        "{diagnostics}"
    );
    assert!(diagnostics.contains("test.broken-style"), "{diagnostics}");
    assert!(
        diagnostics.contains("'spans' must be an array"),
        "{diagnostics}"
    );
    assert_eq!(
        broken
            .selected_editor()
            .map(|editor| editor.owner)
            .as_deref(),
        Some("test.broken-style")
    );
    // Survives another refresh without duplicating the same diagnostic.
    bridge.mark_dirty();
    bridge.refresh(&mut core).await;
    assert_eq!(
        diagnostics_text(&broken)
            .matches("returned invalid data")
            .count(),
        1
    );

    let recovered = load_ui(Some((
        "test.recovered-style",
        r#"return { setup = function()
            mote.register_style("broken", {
                extends = "default",
                status = function(_ctx) return { text = "recovered footer", token = "success" } end,
            })
            mote.style("broken")
            mote.register_view({
                id = "independent-widget",
                area = "above-composer",
                render = function(_arg) return { lines = { "recovered widget" } } end,
            })
        end }"#,
    )))
    .await;
    bridge.sync_host(Some(recovered.clone()), &mut core);
    bridge.refresh(&mut core).await;
    let text = composed_frame_text(&bridge, &core);
    assert!(text.contains("recovered footer"), "{text}");
    assert!(text.contains("recovered widget"), "{text}");
    assert!(!text.contains("style unavailable"), "{text}");
    assert!(!diagnostics_text(&recovered).contains("status failed"));
}

#[tokio::test]
async fn missing_parents_cycles_and_missing_style_are_readable_diagnostics() {
    let loaded = load_ui(Some((
        "test.orphan-style",
        r#"return { setup = function()
            mote.register_style("loop-a", { extends = "loop-b" })
            mote.register_style("loop-b", { extends = "loop-a" })
            mote.register_style("orphan", {
                extends = "missing-parent",
                status = function(_ctx) return { text = "never" } end,
            })
            mote.style("orphan")
        end }"#,
    )))
    .await;
    assert_eq!(
        loaded.resolve_style("loop-a").unwrap_err(),
        "style 'loop-a' has an inheritance cycle at 'loop-a'"
    );
    assert_eq!(
        loaded.resolve_style("orphan").unwrap_err(),
        "style 'orphan' extends unknown style 'missing-parent'"
    );
    assert_eq!(
        loaded.resolve_style("absent").unwrap_err(),
        "style 'absent' is not registered"
    );

    let mut core = active_core();
    let mut bridge = UiBridge::new();
    bridge.set_theme("terminal");
    bridge.sync_host(Some(loaded.clone()), &mut core);
    bridge.refresh(&mut core).await;
    let text = composed_frame_text(&bridge, &core);
    assert!(text.contains("style unavailable"), "{text}");
    let diagnostics = diagnostics_text(&loaded);
    assert!(
        diagnostics.contains("style 'orphan' could not be loaded"),
        "{diagnostics}"
    );
    assert!(
        diagnostics.contains("extends unknown style 'missing-parent'"),
        "{diagnostics}"
    );
}

#[tokio::test]
async fn failed_style_or_theme_registration_rolls_back_without_losing_good_plugins() {
    let mut specs = bundled_ui();
    specs.push((
        "test.good-plugin".into(),
        r##"return { setup = function()
            mote.register_theme("good-theme", { colors = { accent = "#123456" } })
            mote.register_style("good", {
                extends = "default",
                status = function(_ctx) return { text = "good footer" } end,
            })
            mote.style("good")
        end }"##
            .into(),
    ));
    specs.push((
        "test.rollback-plugin".into(),
        r##"return { setup = function()
            mote.register_style("transient", { extends = "default" })
            mote.register_theme("transient-theme", { colors = { accent = "#abcdef" } })
            mote.register_style("invalid-component", {
                extends = "default",
                not_a_component = function() return {} end,
            })
        end }"##
            .into(),
    ));
    let loaded = Arc::new(host::load_with_home(None, specs, None).await.unwrap());
    assert!(loaded.resolve_style("transient").is_err());
    assert!(loaded.resolve_style("invalid-component").is_err());
    assert!(loaded.theme_definitions().get("transient-theme").is_none());
    assert!(loaded.theme_definitions().get("good-theme").is_some());
    assert_eq!(loaded.selected_style().as_deref(), Some("good"));
    let diagnostics = diagnostics_text(&loaded);
    assert!(
        diagnostics.contains("test.rollback-plugin"),
        "{diagnostics}"
    );
    assert!(
        diagnostics.contains("register_style: unknown component 'not_a_component'"),
        "{diagnostics}"
    );

    let mut core = active_core();
    let mut bridge = UiBridge::new();
    bridge.set_theme("terminal");
    bridge.sync_host(Some(loaded.clone()), &mut core);
    bridge.refresh(&mut core).await;
    assert!(composed_frame_text(&bridge, &core).contains("good footer"));
}

#[test]
fn structured_style_lines_parse_strictly_into_typed_components() {
    let lines = parse_style_lines(&json!({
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
        parse_style_lines(&json!(true)).unwrap_err(),
        "style component returned a boolean"
    );
    assert_eq!(
        parse_style_lines(&serde_json::Value::Null).unwrap_err(),
        "style component returned nil"
    );
    assert_eq!(
        parse_style_lines(&json!({ "spans": "bad" })).unwrap_err(),
        "styled line 'spans' must be an array"
    );
    assert_eq!(
        parse_style_lines(&json!({ "spans": [{ "token": "accent" }] })).unwrap_err(),
        "styled line span 0 needs text or a string"
    );
    assert!(
        parse_style_lines(&json!({ "unexpected": 1 }))
            .unwrap_err()
            .contains("needs spans, text, label, title, heading, lines or blank")
    );
}
