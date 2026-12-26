//! Phase 8B terminal appearance: semantic theme resolution, inheritance,
//! preference precedence and persistence, `/theme` live preview/cancel/save,
//! and capability-aware palette output through the real Ratatui sink.
//! Every run is offline with scripted ports and explicit temporary roots;
//! no provider, model, ambient preference or environment capability is used.

use std::io::{self, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;

use mote::contracts::{Entry, LiveEvent, Page, Phase, Pos, Record, ResultOf, Snapshot};
use mote::extensions::assets::BundledSources;
use mote::extensions::host::{self, Loaded};
use mote::paths::AppPaths;
use mote::terminal::frontend::render::markdown::{
    MarkdownStream, MarkdownStyle, parse_style_choices, render,
};
use mote::terminal::frontend::theme::{
    BUNDLED_THEME_NAMES, ColorCapability, DEFAULT_THEME, SEMANTIC_TOKENS, ThemeCatalog,
    ThemePicker, ThemeSession, load_preference, preference_path, save_preference,
};
use mote::terminal::frontend::views::parse_ui_lines;
use mote::terminal::{
    Attached, Attributes, CaptureSink, Color, InputEvent, LoopConfig, ManualClock, OutputSink,
    Padding, Palette, QueueInput, RatatuiSink, ResolvedStyle, SessionPort, SharedQueueInput,
    TerminalCore, Token, TraceEntry, WriteKind, run_terminal_with_theme, tokens,
};

const THEME_OWNERS: [&str; 6] = [
    "bundled.theme.default-dark",
    "bundled.theme.default-light",
    "bundled.theme.terminal",
    "bundled.theme.catppuccin",
    "bundled.theme.tokyo-night",
    "bundled.theme.rose-pine",
];

fn bundled_specs(extra: Option<(&str, &str)>) -> Vec<(String, String)> {
    let mut specs = BundledSources::embedded_only().specs_for(&THEME_OWNERS);
    if let Some((owner, source)) = extra {
        specs.push((owner.to_string(), source.to_string()));
    }
    specs
}

async fn load_themes(extra: Option<(&str, &str)>) -> Arc<Loaded> {
    Arc::new(
        host::load_with_home(None, bundled_specs(extra), None)
            .await
            .expect("bundled theme assets load offline"),
    )
}

async fn load_default_ui() -> Arc<Loaded> {
    let mut specs = bundled_specs(None);
    specs.extend(
        BundledSources::embedded_only().specs_for(&["bundled.status", "bundled.preset.default"]),
    );
    Arc::new(
        host::load_with_home(None, specs, None)
            .await
            .expect("bundled theme and default UI assets load offline"),
    )
}

fn resolve_style(
    definitions: std::collections::BTreeMap<String, serde_json::Value>,
    name: &str,
    capability: ColorCapability,
    token: &str,
) -> ResolvedStyle {
    let session = ThemeSession::load(definitions, Some(name.to_string()), None, capability);
    assert_eq!(session.active(), name);
    session.palette().resolve(&Token::new(token)).clone()
}

fn bundled_markdown_colors() -> [(&'static str, Color, Color); 14] {
    [
        (
            "catppuccin-latte",
            hex_color("#4c4f69"),
            hex_color("#fe640b"),
        ),
        (
            "catppuccin-frappe",
            hex_color("#c6d0f5"),
            hex_color("#ef9f76"),
        ),
        (
            "catppuccin-macchiato",
            hex_color("#cad3f5"),
            hex_color("#f5a97f"),
        ),
        (
            "catppuccin-mocha",
            hex_color("#cdd6f4"),
            hex_color("#fab387"),
        ),
        ("tokyo-night", hex_color("#c0caf5"), hex_color("#7dcfff")),
        (
            "tokyo-night-storm",
            hex_color("#c0caf5"),
            hex_color("#7dcfff"),
        ),
        (
            "tokyo-night-moon",
            hex_color("#c8d3f5"),
            hex_color("#86e1fc"),
        ),
        (
            "tokyo-night-day",
            hex_color("#3760bf"),
            hex_color("#007197"),
        ),
        ("rose-pine-main", hex_color("#e0def4"), hex_color("#9ccfd8")),
        ("rose-pine-moon", hex_color("#e0def4"), hex_color("#9ccfd8")),
        ("rose-pine-dawn", hex_color("#464261"), hex_color("#56949f")),
        ("terminal", Color::Default, Color::Indexed(2)),
        ("default-dark", hex_color("#cdd6f4"), hex_color("#fab387")),
        ("default-light", hex_color("#1f2328"), hex_color("#8250df")),
    ]
}

#[tokio::test]
async fn bundled_themes_cover_every_semantic_token_and_terminal_theme_uses_ansi() {
    let loaded = load_themes(None).await;
    let definitions = loaded.theme_definitions();
    assert_eq!(BUNDLED_THEME_NAMES.len(), 14);
    for name in BUNDLED_THEME_NAMES {
        assert!(definitions.contains_key(name), "{name} bundled");
        let mut catalog = ThemeCatalog::new(definitions.clone());
        let styles = catalog
            .resolve(name)
            .unwrap_or_else(|error| panic!("{name} resolves: {error}"));
        for token in SEMANTIC_TOKENS {
            assert!(styles.contains_key(token), "{name} misses {token}");
        }
        assert!(catalog.diagnostics().is_empty());
    }

    let dark = resolve_style(
        definitions.clone(),
        "default-dark",
        ColorCapability::TrueColor,
        tokens::ACCENT,
    );
    assert_eq!(dark.foreground, Color::Rgb(0xcb, 0xa6, 0xf7));

    let light = resolve_style(
        definitions.clone(),
        "default-light",
        ColorCapability::TrueColor,
        tokens::TEXT_PRIMARY,
    );
    assert_eq!(light.foreground, Color::Rgb(0x1f, 0x23, 0x28));

    let terminal = resolve_style(
        definitions.clone(),
        "terminal",
        ColorCapability::Ansi16,
        tokens::ACCENT,
    );
    assert_eq!(terminal.foreground, Color::Indexed(6));
    let default_text = resolve_style(
        definitions.clone(),
        "terminal",
        ColorCapability::TrueColor,
        tokens::TEXT_PRIMARY,
    );
    assert_eq!(default_text.foreground, Color::Default);
    assert_eq!(default_text.background, Color::Default);

    let added_bg = resolve_style(
        definitions,
        "default-dark",
        ColorCapability::TrueColor,
        tokens::DIFF_ADDED_BACKGROUND,
    );
    assert_eq!(added_bg.background, Color::Rgb(0x20, 0x30, 0x2a));
    assert_eq!(added_bg.foreground, Color::Default);
}

#[tokio::test]
async fn bundled_themes_expose_distinct_tool_tokens_and_stronger_inline_diff_emphasis() {
    let loaded = load_themes(None).await;
    let definitions = loaded.theme_definitions();
    let tool_tokens = [
        tokens::TOOL_READ,
        tokens::TOOL_SHELL,
        tokens::TOOL_EDIT,
        tokens::TOOL_WRITE,
        tokens::TOOL_CODEMODE,
    ];
    for name in BUNDLED_THEME_NAMES {
        let session = ThemeSession::load(
            definitions.clone(),
            Some(name.to_string()),
            None,
            ColorCapability::TrueColor,
        );
        let palette = session.palette();
        let resolve = |token: &str| palette.resolve(&Token::new(token));
        let tool_foregrounds: Vec<_> = tool_tokens
            .iter()
            .map(|token| resolve(token).foreground.clone())
            .collect();
        assert!(
            tool_foregrounds
                .iter()
                .all(|color| *color != Color::Default),
            "{name} tool tokens need explicit foregrounds"
        );
        for (index, foreground) in tool_foregrounds.iter().enumerate() {
            assert!(
                !tool_foregrounds[..index].contains(foreground),
                "{name} tool tokens must be distinct: {tool_foregrounds:?}"
            );
        }
        for (base, emphasis) in [
            (tokens::DIFF_ADDED_BACKGROUND, tokens::DIFF_ADDED_EMPHASIS),
            (
                tokens::DIFF_REMOVED_BACKGROUND,
                tokens::DIFF_REMOVED_EMPHASIS,
            ),
        ] {
            let base_style = resolve(base);
            let emphasis_style = resolve(emphasis);
            assert_eq!(
                emphasis_style.foreground,
                Color::Default,
                "{name} {emphasis}"
            );
            if name == "terminal" {
                assert_eq!(
                    emphasis_style.background,
                    Color::Default,
                    "{name} {emphasis}"
                );
                continue;
            }
            let base_luminance = relative_luminance(base_style.background);
            let emphasis_luminance = relative_luminance(emphasis_style.background);
            assert_ne!(
                emphasis_style.background, base_style.background,
                "{name} {emphasis}"
            );
            if base_luminance < 0.5 {
                assert!(
                    emphasis_luminance > base_luminance,
                    "{name} {emphasis} stronger dark background: {base_luminance:.3} -> {emphasis_luminance:.3}"
                );
            } else {
                assert!(
                    emphasis_luminance < base_luminance,
                    "{name} {emphasis} stronger light background: {base_luminance:.3} -> {emphasis_luminance:.3}"
                );
            }
            let ratio = contrast_ratio(
                resolve(tokens::TEXT_PRIMARY).foreground,
                emphasis_style.background,
            );
            assert!(
                ratio >= 3.0,
                "{name} text.primary on {emphasis}: {ratio:.2} < 3.0"
            );
        }
    }

    let catppuccin = [
        (
            "catppuccin-latte",
            ["#7287fd", "#fe640b", "#8839ef", "#40a02b", "#df8e1d"],
        ),
        (
            "catppuccin-frappe",
            ["#babbf1", "#ef9f76", "#ca9ee6", "#a6d189", "#e5c890"],
        ),
        (
            "catppuccin-macchiato",
            ["#b7bdf8", "#f5a97f", "#c6a0f6", "#a6da95", "#eed49f"],
        ),
        (
            "catppuccin-mocha",
            ["#b4befe", "#fab387", "#cba6f7", "#a6e3a1", "#f9e2af"],
        ),
    ];
    for (name, expected) in catppuccin {
        let session = ThemeSession::load(
            definitions.clone(),
            Some(name.to_string()),
            None,
            ColorCapability::TrueColor,
        );
        let palette = session.palette();
        let actual = tool_tokens.map(|token| palette.resolve(&Token::new(token)).foreground);
        let expected = expected.map(hex_color);
        assert_eq!(actual, expected, "{name} Catppuccin tool tokens");
    }

    let custom = std::collections::BTreeMap::from([(
        "custom-tools".to_string(),
        json!({"colors": {
            "tool.read": "#123456",
            "diff.addedEmphasis": "#010203",
        }}),
    )]);
    let session = ThemeSession::load(
        custom,
        Some("custom-tools".to_string()),
        None,
        ColorCapability::TrueColor,
    );
    assert_eq!(
        session
            .palette()
            .resolve(&Token::new(tokens::TOOL_READ))
            .foreground,
        hex_color("#123456")
    );
    assert_eq!(
        session
            .palette()
            .resolve(&Token::new(tokens::DIFF_ADDED_EMPHASIS))
            .background,
        hex_color("#010203")
    );
    assert_eq!(
        session.palette().resolve(&Token::new(tokens::TOOL_SHELL)),
        ResolvedStyle::default(),
        "custom themes keep missing-token fallback"
    );
}

#[tokio::test]
async fn bundled_themes_separate_inline_code_from_neutral_fenced_code() {
    let loaded = load_themes(None).await;
    let definitions = loaded.theme_definitions();
    for (name, block_color, inline_color) in bundled_markdown_colors() {
        let mut catalog = ThemeCatalog::new(definitions.clone());
        let styles = catalog
            .resolve(name)
            .unwrap_or_else(|error| panic!("{name} resolves: {error}"));
        assert!(
            styles.contains_key(tokens::MARKDOWN_INLINE_CODE),
            "{name} explicitly defines markdown.inlineCode"
        );
        let session = ThemeSession::load(
            definitions.clone(),
            Some(name.to_string()),
            None,
            ColorCapability::TrueColor,
        );
        let palette = session.palette();
        let block = palette.resolve(&Token::new(tokens::MARKDOWN_CODE));
        let inline = palette.resolve(&Token::new(tokens::MARKDOWN_INLINE_CODE));
        assert_eq!(block.foreground, block_color, "{name} markdown.code");
        assert_eq!(
            inline.foreground, inline_color,
            "{name} markdown.inlineCode"
        );
        assert_ne!(
            inline.foreground, block.foreground,
            "{name} inline code must separate from fenced code"
        );
        if name == "terminal" {
            continue;
        }
        let background = palette
            .resolve(&Token::new("message.userBackground"))
            .background;
        let ratio = contrast_ratio(inline.foreground.clone(), background);
        if name == "catppuccin-latte" {
            assert!(
                ratio >= 2.4,
                "{name} exact Pi peach inline contrast {ratio:.2}"
            );
        } else {
            assert!(ratio >= 3.0, "{name} inline code contrast {ratio:.2} < 3.0");
        }
    }
}

#[test]
fn user_themes_without_inline_code_fall_back_to_fenced_code() {
    let definitions = std::collections::BTreeMap::from([
        (
            "custom-fallback".to_string(),
            json!({"colors": {"markdown.code": "#123456"}}),
        ),
        (
            "custom-explicit".to_string(),
            json!({"colors": {
                "markdown.code": "#123456",
                "markdown.inlineCode": "#654321",
            }}),
        ),
    ]);
    let fallback = ThemeSession::load(
        definitions.clone(),
        Some("custom-fallback".to_string()),
        None,
        ColorCapability::TrueColor,
    );
    assert_eq!(
        fallback
            .palette()
            .resolve(&Token::new(tokens::MARKDOWN_INLINE_CODE))
            .foreground,
        hex_color("#123456"),
        "missing markdown.inlineCode uses the theme's markdown.code"
    );
    let explicit = ThemeSession::load(
        definitions,
        Some("custom-explicit".to_string()),
        None,
        ColorCapability::TrueColor,
    );
    assert_eq!(
        explicit
            .palette()
            .resolve(&Token::new(tokens::MARKDOWN_CODE))
            .foreground,
        hex_color("#123456")
    );
    assert_eq!(
        explicit
            .palette()
            .resolve(&Token::new(tokens::MARKDOWN_INLINE_CODE))
            .foreground,
        hex_color("#654321")
    );
}

#[tokio::test]
async fn rendered_inline_markdown_resolves_theme_colors_with_wrapping_and_streaming() {
    let loaded = load_themes(None).await;
    let definitions = loaded.theme_definitions();
    let style = MarkdownStyle::default();
    assert_eq!(
        style.inline_code.token,
        Token::new(tokens::MARKDOWN_INLINE_CODE)
    );
    assert_eq!(style.code_block.token, Token::new(tokens::MARKDOWN_CODE));
    let source = "Intro `inline alpha` and `wrapped inline code crosses the margin` end.\n\n```\nplain fenced block\n```\n\n```rust\nfn main() { let x = \"text\"; }\n```\n";
    let width = 26;
    let rendered = render(source, width, &style);
    let inline_spans: Vec<_> = rendered
        .iter()
        .flat_map(|line| &line.spans)
        .filter(|span| span.token == Token::new(tokens::MARKDOWN_INLINE_CODE))
        .collect();
    assert!(
        inline_spans.len() >= 3,
        "inline code should render across a wrapped line: {inline_spans:?}"
    );
    assert!(inline_spans.iter().any(|span| span.text.contains("alpha")));
    assert!(
        inline_spans
            .iter()
            .any(|span| span.text.contains("wrapped"))
    );
    let block_spans: Vec<_> = rendered
        .iter()
        .flat_map(|line| &line.spans)
        .filter(|span| span.token == Token::new(tokens::MARKDOWN_CODE))
        .collect();
    assert!(
        block_spans
            .iter()
            .any(|span| span.text.contains("plain fenced block"))
    );
    let all_spans: Vec<_> = rendered.iter().flat_map(|line| &line.spans).collect();
    assert!(
        all_spans
            .iter()
            .any(|span| span.token == Token::new(tokens::SYNTAX_KEYWORD))
    );
    assert!(
        all_spans
            .iter()
            .any(|span| span.token == Token::new(tokens::SYNTAX_STRING))
    );

    for (name, block_color, inline_color) in bundled_markdown_colors() {
        let session = ThemeSession::load(
            definitions.clone(),
            Some(name.to_string()),
            None,
            ColorCapability::TrueColor,
        );
        let palette = session.palette();
        for span in &inline_spans {
            assert_eq!(
                palette.resolve(&span.token).foreground,
                inline_color,
                "{name} rendered inline span {:?}",
                span.text
            );
        }
        for span in &block_spans {
            assert_eq!(
                palette.resolve(&span.token).foreground,
                block_color,
                "{name} rendered fenced span {:?}",
                span.text
            );
        }
        if now_or_never_name_is_catppuccin(name) {
            let mut stream = MarkdownStream::new(style.clone());
            let mut streamed = Vec::new();
            for end in 1..=source.len() {
                if !source.is_char_boundary(end) {
                    continue;
                }
                let update = stream.update(&source[..end], width);
                streamed.extend(update.committed);
            }
            streamed.extend(stream.finish(source, width));
            assert_eq!(streamed, rendered, "{name} streaming layout");
            let streamed_inline: Vec<_> = streamed
                .iter()
                .flat_map(|line| &line.spans)
                .filter(|span| span.token == Token::new(tokens::MARKDOWN_INLINE_CODE))
                .collect();
            assert_eq!(streamed_inline.len(), inline_spans.len(), "{name}");
            for span in streamed_inline {
                assert_eq!(
                    palette.resolve(&span.token).foreground,
                    inline_color,
                    "{name} streamed inline span {:?}",
                    span.text
                );
            }
        }
    }
}

fn now_or_never_name_is_catppuccin(name: &str) -> bool {
    name.starts_with("catppuccin-")
}

#[tokio::test]
async fn bundled_themes_use_primary_text_for_user_messages() {
    let loaded = load_themes(None).await;
    let definitions = loaded.theme_definitions();
    for name in BUNDLED_THEME_NAMES {
        let session = ThemeSession::load(
            definitions.clone(),
            Some(name.to_string()),
            None,
            ColorCapability::TrueColor,
        );
        let palette = session.palette();
        let user = palette.resolve(&Token::new(tokens::MESSAGE_USER));
        let primary = palette.resolve(&Token::new(tokens::TEXT_PRIMARY));
        assert_eq!(user.foreground, primary.foreground, "{name} message.user");
    }
}

#[tokio::test]
async fn catppuccin_roles_match_pi_reference_and_source_palette_colors() {
    let loaded = load_themes(None).await;
    let definitions = loaded.theme_definitions();
    let expected = [
        (
            "catppuccin-latte",
            "#4c4f69",
            "#8839ef",
            "#acb0be",
            "#df8e1d",
            "#f7f7f9",
            "#f0f7ee",
            "#fbecef",
            "#c5dac8",
            "#e2bdcb",
            "#accfaa",
            "#df9daf",
        ),
        (
            "catppuccin-frappe",
            "#c6d0f5",
            "#ca9ee6",
            "#626880",
            "#e5c890",
            "#414559",
            "#434d51",
            "#4d4050",
            "#424d4b",
            "#4f3d4a",
            "#556657",
            "#6c4a55",
        ),
        (
            "catppuccin-macchiato",
            "#cad3f5",
            "#c6a0f6",
            "#5b6078",
            "#eed49f",
            "#363a4f",
            "#394449",
            "#443649",
            "#394544",
            "#473544",
            "#4e6153",
            "#664454",
        ),
        (
            "catppuccin-mocha",
            "#cdd6f4",
            "#cba6f7",
            "#585b70",
            "#f9e2af",
            "#313244",
            "#343e40",
            "#402f42",
            "#34413e",
            "#442f3f",
            "#4a5f50",
            "#654053",
        ),
    ];
    for (
        name,
        text,
        accent,
        border,
        syntax_type,
        pending_bg,
        success_bg,
        error_bg,
        added_bg,
        removed_bg,
        added_emphasis,
        removed_emphasis,
    ) in expected
    {
        let session = ThemeSession::load(
            definitions.clone(),
            Some(name.to_string()),
            None,
            ColorCapability::TrueColor,
        );
        let palette = session.palette();
        let foreground = |token: &str| palette.resolve(&Token::new(token)).foreground.clone();
        let background = |token: &str| palette.resolve(&Token::new(token)).background.clone();
        for token in [
            tokens::TEXT_PRIMARY,
            tokens::MESSAGE_USER,
            tokens::MARKDOWN_CODE,
        ] {
            assert_eq!(foreground(token), hex_color(text), "{name} {token}");
        }
        for token in [tokens::ACCENT, tokens::COMPOSER_PROMPT] {
            assert_eq!(foreground(token), hex_color(accent), "{name} {token}");
        }
        assert_eq!(
            foreground(tokens::COMPOSER_BORDER),
            hex_color(border),
            "{name} composer.border"
        );
        assert_eq!(
            foreground(tokens::SYNTAX_TYPE),
            hex_color(syntax_type),
            "{name} syntax.type"
        );
        for (token, expected) in [
            ("tool.pendingBackground", pending_bg),
            ("tool.successBackground", success_bg),
            ("tool.errorBackground", error_bg),
            (tokens::DIFF_ADDED_BACKGROUND, added_bg),
            (tokens::DIFF_REMOVED_BACKGROUND, removed_bg),
            (tokens::DIFF_ADDED_EMPHASIS, added_emphasis),
            (tokens::DIFF_REMOVED_EMPHASIS, removed_emphasis),
        ] {
            assert_eq!(background(token), hex_color(expected), "{name} {token}");
        }
    }
}

fn hex_color(value: &str) -> Color {
    let value = value.trim_start_matches('#');
    Color::Rgb(
        u8::from_str_radix(&value[0..2], 16).unwrap(),
        u8::from_str_radix(&value[2..4], 16).unwrap(),
        u8::from_str_radix(&value[4..6], 16).unwrap(),
    )
}

const ROW_BACKGROUND_TOKENS: [&str; 4] = [
    "message.userBackground",
    "tool.pendingBackground",
    "tool.successBackground",
    "tool.errorBackground",
];

fn relative_luminance(color: Color) -> f64 {
    let Color::Rgb(red, green, blue) = color else {
        panic!("contrast needs truecolor, got {color:?}");
    };
    let channel = |value: u8| {
        let value = f64::from(value) / 255.0;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(red) + 0.7152 * channel(green) + 0.0722 * channel(blue)
}

fn contrast_ratio(foreground: Color, background: Color) -> f64 {
    let foreground = relative_luminance(foreground);
    let background = relative_luminance(background);
    (foreground.max(background) + 0.05) / (foreground.min(background) + 0.05)
}

#[tokio::test]
async fn bundled_themes_keep_row_background_tokens_readable() {
    let loaded = load_themes(None).await;
    let definitions = loaded.theme_definitions();
    let foreground_pairs = [
        ("message.user", "message.userBackground"),
        ("tool.name", "tool.pendingBackground"),
        ("tool.argument", "tool.pendingBackground"),
        ("tool.running", "tool.pendingBackground"),
        ("text.muted", "tool.pendingBackground"),
        ("tool.name", "tool.successBackground"),
        ("tool.argument", "tool.successBackground"),
        ("tool.success", "tool.successBackground"),
        ("text.muted", "tool.successBackground"),
        ("tool.name", "tool.errorBackground"),
        ("tool.argument", "tool.errorBackground"),
        ("tool.error", "tool.errorBackground"),
        ("text.muted", "tool.errorBackground"),
    ];
    for name in BUNDLED_THEME_NAMES {
        let mut catalog = ThemeCatalog::new(definitions.clone());
        let styles = catalog
            .resolve(name)
            .unwrap_or_else(|error| panic!("{name} resolves: {error}"));
        for token in ROW_BACKGROUND_TOKENS {
            assert!(styles.contains_key(token), "{name} missing {token}");
        }
        let session = ThemeSession::load(
            definitions.clone(),
            Some(name.to_string()),
            None,
            ColorCapability::TrueColor,
        );
        let palette = session.palette();
        let resolve = |token: &str| palette.resolve(&Token::new(token));
        if name == "terminal" {
            for token in ROW_BACKGROUND_TOKENS {
                let style = resolve(token);
                assert_eq!(style.background, Color::Default, "{name} {token}");
                assert_eq!(style.foreground, Color::Default, "{name} {token}");
            }
            continue;
        }
        for token in ROW_BACKGROUND_TOKENS {
            let background = resolve(token).background;
            assert!(
                matches!(background, Color::Rgb(..)),
                "{name} {token} needs a truecolor background, got {background:?}"
            );
            assert_eq!(resolve(token).foreground, Color::Default, "{name} {token}");
        }
        for (foreground, background) in foreground_pairs {
            let ratio = contrast_ratio(
                resolve(foreground).foreground,
                resolve(background).background,
            );
            assert!(
                ratio >= 3.0,
                "{name} {foreground} on {background}: {ratio:.2} < 3.0"
            );
        }
        let no_color = ThemeSession::load(
            definitions.clone(),
            Some(name.to_string()),
            None,
            ColorCapability::NoColor,
        );
        for token in ROW_BACKGROUND_TOKENS {
            let style = no_color.palette().resolve(&Token::new(token));
            assert_eq!(style.background, Color::Default, "{name} {token} no color");
        }
    }
}

#[tokio::test]
async fn default_themes_use_pi_like_markdown_and_restrained_syntax_colors() {
    let loaded = load_themes(None).await;
    let definitions = loaded.theme_definitions();
    let expected = [
        (
            "default-dark",
            [
                ("markdown.heading", "#cba6f7"),
                ("markdown.link", "#89b4fa"),
                ("markdown.code", "#cdd6f4"),
                ("markdown.inlineCode", "#fab387"),
                ("text.muted", "#9399b2"),
                ("syntax.keyword", "#cba6f7"),
                ("syntax.string", "#a6e3a1"),
                ("syntax.comment", "#6c7086"),
                ("syntax.function", "#89b4fa"),
                ("syntax.type", "#f9e2af"),
            ],
        ),
        (
            "default-light",
            [
                ("markdown.heading", "#9a6700"),
                ("markdown.link", "#0969da"),
                ("markdown.code", "#1f2328"),
                ("markdown.inlineCode", "#8250df"),
                ("text.muted", "#6e7781"),
                ("syntax.keyword", "#0969da"),
                ("syntax.string", "#1a7f37"),
                ("syntax.comment", "#6e7781"),
                ("syntax.function", "#9a6700"),
                ("syntax.type", "#8250df"),
            ],
        ),
    ];
    for (name, tokens) in expected {
        for (token, color) in tokens {
            let style = resolve_style(definitions.clone(), name, ColorCapability::TrueColor, token);
            assert_eq!(style.foreground, hex_color(color), "{name} {token}");
        }
    }
}

#[tokio::test]
async fn bundled_default_preset_resolves_distinct_inline_and_fenced_markdown_colors() {
    let loaded = load_default_ui().await;
    let component = loaded
        .ui_component("markdown")
        .expect("bundled markdown hook");
    assert_eq!(component.owner(), Some("bundled.preset.default"));
    let value = loaded
        .invoke_ui_component(&component, vec![json!({})], None)
        .await
        .expect("bundled markdown hook returns style choices");
    let style = parse_style_choices(&value).expect("bundled markdown style parses");
    assert_eq!(
        style.inline_code.token,
        Token::new(tokens::MARKDOWN_INLINE_CODE)
    );
    assert_eq!(style.code_block.token, Token::new(tokens::MARKDOWN_CODE));
    assert_eq!(style.inline_code.attributes, Attributes::NONE);
    assert_eq!(style.code_block.attributes, Attributes::NONE);

    let rendered = render(
        "Intro `inline token` end.\n\n```\nfenced token\n```\n",
        40,
        &style,
    );
    let inline_spans: Vec<_> = rendered
        .iter()
        .flat_map(|line| &line.spans)
        .filter(|span| span.token == Token::new(tokens::MARKDOWN_INLINE_CODE))
        .collect();
    let block_spans: Vec<_> = rendered
        .iter()
        .flat_map(|line| &line.spans)
        .filter(|span| span.token == Token::new(tokens::MARKDOWN_CODE))
        .collect();
    assert!(
        inline_spans
            .iter()
            .any(|span| span.text.contains("inline token")),
        "rendered inline code keeps semantic token: {rendered:?}"
    );
    assert!(
        block_spans
            .iter()
            .any(|span| span.text.contains("fenced token")),
        "rendered fenced code keeps semantic token: {rendered:?}"
    );

    let definitions = loaded.theme_definitions();
    for (name, expected_block, expected_inline) in bundled_markdown_colors() {
        let session = ThemeSession::load(
            definitions.clone(),
            Some(name.to_string()),
            None,
            ColorCapability::TrueColor,
        );
        let palette = session.palette();
        let resolved_inline = palette.resolve(&inline_spans[0].token).foreground;
        let resolved_block = palette.resolve(&block_spans[0].token).foreground;
        assert_eq!(
            resolved_inline, expected_inline,
            "{name} bundled preset inline"
        );
        assert_eq!(
            resolved_block, expected_block,
            "{name} bundled preset fenced"
        );
        assert_ne!(resolved_inline, resolved_block, "{name} inline vs fenced");
    }
}

#[tokio::test]
async fn default_style_uses_compact_unboxed_surfaces_and_distinct_role_identity() {
    let loaded = load_default_ui().await;
    let messages = loaded.ui_component("messages").expect("bundled messages");
    let user = parse_ui_lines(
        &loaded
            .invoke_ui_component(
                &messages,
                vec![json!({ "role": "user", "prefix": "unused-prefix" })],
                None,
            )
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(user.len(), 1);
    assert_eq!(user[0].plain_text(), "");
    assert_eq!(
        user[0].background,
        Some(Token::new("message.userBackground"))
    );
    assert_eq!(user[0].padding, Padding::new(1, 1, 1, 1));
    assert_eq!(user[0].spans[0].token, Token::new("message.user"));

    let assistant = parse_ui_lines(
        &loaded
            .invoke_ui_component(
                &messages,
                vec![json!({ "role": "assistant", "prefix": "unused-prefix" })],
                None,
            )
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(assistant.len(), 2);
    assert!(assistant[0].plain_text().is_empty());
    assert_eq!(assistant[0].background, None);
    assert_eq!(assistant[0].padding, Padding::default());
    assert_eq!(assistant[1].plain_text(), " ");
    assert_eq!(assistant[1].spans[0].token, Token::new("message.assistant"));
    assert_eq!(assistant[1].background, None);
    assert_eq!(assistant[1].padding, Padding::default());

    let tools = loaded.ui_component("tools").expect("bundled tools");
    for (status, glyph, glyph_token, exit) in [
        ("running", "▸", "text.muted", None),
        ("unknown", "▸", "text.muted", None),
        ("unresolved", "?", "text.muted", None),
        ("success", "▸", "text.muted", Some("exit 0")),
        ("error", "✗", "tool.error", Some("exit 1")),
        ("interrupted", "⊘", "text.muted", Some("signal 9")),
    ] {
        let mut context = json!({
            "name": "shell",
            "status": status,
            "argument": "cargo test",
            "summary": "distinct summary",
            "nested": true,
        });
        if let Some(exit) = exit {
            context["exit"] = json!(exit);
        }
        let value = loaded
            .invoke_ui_component(&tools, vec![context], None)
            .await
            .unwrap();
        let mut lines = parse_ui_lines(&value).unwrap();
        assert_eq!(lines.len(), 2, "{status}");
        let separator = lines.remove(0);
        assert!(separator.plain_text().is_empty(), "{status}");
        assert_eq!(separator.background, None, "{status}");
        assert_eq!(separator.padding, Padding::default(), "{status}");
        let line = lines.remove(0);
        let expected = match exit {
            Some(exit) => format!("{glyph} shell cargo test · {exit} ⋯"),
            None => format!("{glyph} shell cargo test ⋯"),
        };
        assert_eq!(line.plain_text(), expected, "{status}");
        assert_eq!(line.background, None, "{status}");
        assert_eq!(line.padding, Padding::new(0, 0, 0, 1), "{status}");
        assert_eq!(line.spans[0].token, Token::new(glyph_token), "{status}");
        assert_eq!(line.spans[1].token, Token::new("tool.name"), "{status}");
        assert_eq!(line.spans[3].token, Token::new("tool.argument"), "{status}");
        if exit.is_some() {
            assert_eq!(line.spans[4].token, Token::new("text.muted"), "{status}");
            assert_eq!(line.spans[5].token, Token::new("text.muted"), "{status}");
            assert_eq!(line.spans[6].token, Token::new("text.muted"), "{status}");
        } else {
            assert_eq!(line.spans[4].token, Token::new("text.muted"), "{status}");
        }
    }
}

#[tokio::test]
async fn bundled_theme_families_preserve_exact_upstream_stops_and_diff_backgrounds() {
    let loaded = load_themes(None).await;
    let definitions = loaded.theme_definitions();
    // Values come directly from the pinned palette snapshots (no runtime
    // source lookup). Foregrounds use semantic tokens; diff backgrounds are
    // the documented deterministic blends over each variant's base color.
    let expected = [
        (
            "catppuccin-latte",
            "#4c4f69",
            "#8839ef",
            "#40a02b",
            "#d20f39",
            "#8839ef",
            "#179299",
            "#c5dac8",
            "#e2bdcb",
        ),
        (
            "catppuccin-frappe",
            "#c6d0f5",
            "#ca9ee6",
            "#a6d189",
            "#e78284",
            "#ca9ee6",
            "#81c8be",
            "#424d4b",
            "#4f3d4a",
        ),
        (
            "catppuccin-macchiato",
            "#cad3f5",
            "#c6a0f6",
            "#a6da95",
            "#ed8796",
            "#c6a0f6",
            "#8bd5ca",
            "#394544",
            "#473544",
        ),
        (
            "catppuccin-mocha",
            "#cdd6f4",
            "#cba6f7",
            "#a6e3a1",
            "#f38ba8",
            "#cba6f7",
            "#94e2d5",
            "#34413e",
            "#442f3f",
        ),
        (
            "tokyo-night",
            "#c0caf5",
            "#7aa2f7",
            "#9ece6a",
            "#f7768e",
            "#bb9af7",
            "#7dcfff",
            "#343f34",
            "#462d3b",
        ),
        (
            "tokyo-night-storm",
            "#c0caf5",
            "#7aa2f7",
            "#9ece6a",
            "#f7768e",
            "#bb9af7",
            "#7dcfff",
            "#3c4944",
            "#4e384c",
        ),
        (
            "tokyo-night-moon",
            "#c8d3f5",
            "#82aaff",
            "#c3e88d",
            "#ff757f",
            "#c099ff",
            "#86e1fc",
            "#424b47",
            "#4e3445",
        ),
        (
            "tokyo-night-day",
            "#3760bf",
            "#2e7de9",
            "#587539",
            "#f52a65",
            "#9854f1",
            "#007197",
            "#c0c8bd",
            "#e6b6c8",
        ),
        (
            "rose-pine-main",
            "#e0def4",
            "#c4a7e7",
            "#31748f",
            "#eb6f92",
            "#c4a7e7",
            "#9ccfd8",
            "#1e2a39",
            "#43293a",
        ),
        (
            "rose-pine-moon",
            "#e0def4",
            "#c4a7e7",
            "#3e8fb0",
            "#eb6f92",
            "#c4a7e7",
            "#9ccfd8",
            "#28374e",
            "#4b3148",
        ),
        (
            "rose-pine-dawn",
            "#464261",
            "#907aa9",
            "#286983",
            "#b4637a",
            "#907aa9",
            "#56949f",
            "#c8d3d4",
            "#e9d1d1",
        ),
    ];

    for (name, primary, accent, success, error, heading, tool, added_bg, removed_bg) in expected {
        let session = ThemeSession::load(
            definitions.clone(),
            Some(name.to_string()),
            None,
            ColorCapability::TrueColor,
        );
        assert_eq!(session.active(), name);
        assert!(
            session.diagnostics().is_empty(),
            "{name}: {:?}",
            session.diagnostics()
        );
        let palette = session.palette();
        let foreground = |token: &str| palette.resolve(&Token::new(token)).foreground.clone();
        assert_eq!(
            foreground(tokens::TEXT_PRIMARY),
            hex_color(primary),
            "{name} text.primary"
        );
        assert_eq!(
            foreground(tokens::ACCENT),
            hex_color(accent),
            "{name} accent"
        );
        assert_eq!(
            foreground(tokens::SUCCESS),
            hex_color(success),
            "{name} success"
        );
        assert_eq!(foreground(tokens::ERROR), hex_color(error), "{name} error");
        assert_eq!(
            foreground(tokens::MARKDOWN_HEADING),
            hex_color(heading),
            "{name} heading"
        );
        assert_eq!(
            foreground(tokens::TOOL_NAME),
            hex_color(tool),
            "{name} tool.name"
        );
        assert_eq!(
            palette
                .resolve(&Token::new(tokens::DIFF_ADDED_BACKGROUND))
                .background,
            hex_color(added_bg),
            "{name} diff.addedBackground"
        );
        assert_eq!(
            palette
                .resolve(&Token::new(tokens::DIFF_REMOVED_BACKGROUND))
                .background,
            hex_color(removed_bg),
            "{name} diff.removedBackground"
        );
        let removed_bg = hex_color(removed_bg);
        assert_ne!(
            palette
                .resolve(&Token::new(tokens::DIFF_ADDED_BACKGROUND))
                .background,
            removed_bg,
            "{name} added/removed diff backgrounds contrast"
        );
        assert_eq!(foreground(tokens::DIFF_ADDED), hex_color(success));
        assert_eq!(foreground(tokens::DIFF_REMOVED), hex_color(error));
    }
}

#[test]
fn inheritance_partial_overrides_cycles_missing_parents_and_malformed_values_diagnose() {
    let definitions = std::collections::BTreeMap::from([
        (
            "base".to_string(),
            json!({"colors": {
                "accent": "#112233",
                "text.primary": "#ffffff",
                "error": {"color": "red", "bold": true, "italic": true, "underline": true, "dim": true}
            }}),
        ),
        (
            "child".to_string(),
            json!({"extends": "base", "colors": {"accent": "#abcdef"}}),
        ),
        ("partial".to_string(), json!({"colors": {"accent": "cyan"}})),
        ("cycle-a".to_string(), json!({"extends": "cycle-b"})),
        ("cycle-b".to_string(), json!({"extends": "cycle-a"})),
        ("orphan".to_string(), json!({"extends": "absent"})),
        (
            "malformed".to_string(),
            json!({"extends": 7, "colors": "not-a-table"}),
        ),
        (
            "bad-color".to_string(),
            json!({"colors": {"accent": "octarine", "success": "green"}}),
        ),
        ("not-a-table".to_string(), json!("oops")),
    ]);
    let mut catalog = ThemeCatalog::new(definitions);

    let child = catalog.resolve("child").expect("child resolves");
    assert_eq!(
        child[tokens::ACCENT].foreground,
        Color::Rgb(0xab, 0xcd, 0xef)
    );
    assert_eq!(
        child[tokens::TEXT_PRIMARY].foreground,
        Color::Rgb(0xff, 0xff, 0xff),
        "unspecified child tokens inherit from the parent"
    );
    let error = &child[tokens::ERROR];
    assert_eq!(error.foreground, Color::Indexed(1));
    assert_eq!(
        error.attributes,
        Attributes {
            bold: true,
            dim: true,
            italic: true,
            underline: true,
        }
    );

    let partial = catalog.resolve("partial").expect("partial theme allowed");
    assert_eq!(partial.len(), 1);
    assert_eq!(partial[tokens::ACCENT].foreground, Color::Indexed(6));

    let cycle = catalog.resolve("cycle-a").unwrap_err();
    assert!(cycle.contains("cycle"), "{cycle}");
    let orphan = catalog.resolve("orphan").unwrap_err();
    assert!(orphan.contains("not registered"), "{orphan}");
    let malformed = catalog.resolve("malformed").unwrap_err();
    assert!(
        malformed.contains("extends must be a string"),
        "{malformed}"
    );
    assert!(catalog.resolve("not-a-table").is_err());

    let bad_color = catalog.resolve("bad-color").expect("valid tokens kept");
    assert_eq!(bad_color[tokens::SUCCESS].foreground, Color::Indexed(2));
    assert!(!bad_color.contains_key(tokens::ACCENT));
    assert!(
        catalog
            .diagnostics()
            .iter()
            .any(|line| line.contains("octarine") && line.contains("accent")),
        "{:?}",
        catalog.diagnostics()
    );
}

#[test]
fn session_precedence_falls_back_with_diagnostics_and_adapts_every_capability() {
    let definitions = std::collections::BTreeMap::from([
        (
            "default-dark".to_string(),
            json!({"colors": {"accent": "#7aa2f7"}}),
        ),
        (
            "default-light".to_string(),
            json!({"colors": {"accent": "#0969da"}}),
        ),
        (
            "saved-custom".to_string(),
            json!({"colors": {"accent": "#ff00aa", "diff.addedBackground": "#00ff00"}}),
        ),
    ]);

    let explicit = ThemeSession::load(
        definitions.clone(),
        Some("saved-custom".to_string()),
        Some("default-light".to_string()),
        ColorCapability::TrueColor,
    );
    assert_eq!(explicit.active(), "saved-custom", "saved selection wins");
    assert!(explicit.diagnostics().is_empty());

    let mut init = ThemeSession::load(
        definitions.clone(),
        Some("missing-saved".to_string()),
        Some("default-light".to_string()),
        ColorCapability::TrueColor,
    );
    assert_eq!(init.active(), "default-light", "init choice next");
    assert!(
        init.diagnostics()
            .iter()
            .any(|line| line.contains("saved selection"))
    );
    let digest = init.take_diagnostics();
    assert!(!digest.is_empty());
    assert!(init.diagnostics().is_empty());

    let fallback = ThemeSession::load(
        definitions.clone(),
        Some("missing".to_string()),
        Some("also-missing".to_string()),
        ColorCapability::TrueColor,
    );
    assert_eq!(fallback.active(), DEFAULT_THEME);
    assert!(
        fallback
            .diagnostics()
            .iter()
            .any(|line| line.contains("saved selection"))
    );
    assert!(
        fallback
            .diagnostics()
            .iter()
            .any(|line| line.contains("init.lua"))
    );

    let no_themes = ThemeSession::load(
        std::collections::BTreeMap::new(),
        None,
        None,
        ColorCapability::TrueColor,
    );
    assert_eq!(no_themes.active(), DEFAULT_THEME);
    assert!(
        no_themes
            .diagnostics()
            .iter()
            .any(|line| line.contains("no usable"))
    );
    assert_eq!(
        no_themes.palette().resolve(&Token::new(tokens::ACCENT)),
        ResolvedStyle::default()
    );

    let truecolor = resolve_style(
        definitions.clone(),
        "default-dark",
        ColorCapability::TrueColor,
        tokens::ACCENT,
    );
    assert_eq!(truecolor.foreground, Color::Rgb(0x7a, 0xa2, 0xf7));
    let ansi256 = resolve_style(
        definitions.clone(),
        "default-dark",
        ColorCapability::Ansi256,
        tokens::ACCENT,
    );
    assert!(matches!(ansi256.foreground, Color::Indexed(index) if index >= 16));
    let ansi16 = resolve_style(
        definitions.clone(),
        "default-dark",
        ColorCapability::Ansi16,
        tokens::ACCENT,
    );
    assert!(matches!(ansi16.foreground, Color::Indexed(index) if index < 16));
    let monochrome = resolve_style(
        definitions.clone(),
        "saved-custom",
        ColorCapability::NoColor,
        tokens::ACCENT,
    );
    assert_eq!(monochrome.foreground, Color::Default);
    let monochrome_bg = resolve_style(
        definitions,
        "saved-custom",
        ColorCapability::NoColor,
        tokens::DIFF_ADDED_BACKGROUND,
    );
    assert_eq!(monochrome_bg.background, Color::Default);
}

#[test]
fn preference_round_trip_is_explicit_and_diagnostics_keep_malformed_file() {
    let dir = tempfile::tempdir().expect("temp settings root");
    let root = dir.path();
    assert_eq!(load_preference(root), (None, None));
    save_preference(root, "terminal").expect("save selection");
    assert_eq!(load_preference(root), (Some("terminal".to_string()), None));
    let path = preference_path(root);
    std::fs::write(&path, "{not json").unwrap();
    let (saved, diagnostic) = load_preference(root);
    assert_eq!(saved, None);
    assert!(diagnostic.unwrap_or_default().contains("theme preference"));
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "{not json",
        "malformed preference is diagnosed without overwriting"
    );
}

#[test]
fn theme_preference_persists_under_config_root_only() {
    let temp = tempfile::tempdir().expect("temp root");
    let base = temp.path();
    let paths = AppPaths::resolve_from(
        Some(base.join("config-base").as_os_str()),
        Some(base.join("data-base").as_os_str()),
        Some(base.join("cache-base").as_os_str()),
        None,
    )
    .expect("resolved roots");

    save_preference(&paths.config, "catppuccin").expect("save selection");
    assert_eq!(
        load_preference(&paths.config),
        (Some("catppuccin".to_string()), None)
    );
    let path = preference_path(&paths.config);
    assert_eq!(path, base.join("config-base/mote/theme.json"));
    assert!(!base.join("data-base").exists());
    assert!(!base.join("cache-base").exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "theme preference is private like settings");
    }
}

#[test]
fn picker_filters_selects_and_terminal_core_preserves_draft_and_active_turn() {
    let mut picker = ThemePicker::new(
        vec![
            "terminal".to_string(),
            "default-light".to_string(),
            "default-dark".to_string(),
        ],
        "default-light",
    );
    assert_eq!(
        picker.names(),
        ["default-dark", "default-light", "terminal"]
    );
    assert_eq!(picker.selected_name(), Some("default-light"));
    picker.move_selection(1);
    assert_eq!(picker.selected_name(), Some("terminal"));
    picker.move_selection(-10);
    assert_eq!(picker.selected_name(), Some("default-dark"));
    picker.select_last();
    assert_eq!(picker.selected_name(), Some("terminal"));
    picker.query_mut().push_str("LIGHT");
    picker.refilter();
    assert_eq!(picker.visible(), [("default-light", true)]);
    picker.query_mut().clear();
    picker.refilter();
    picker.select_first();
    assert_eq!(picker.selected_name(), Some("default-dark"));
    for selected_index in 0..3 {
        picker.select_first();
        picker.move_selection(selected_index);
        for budget in 0..=5 {
            let window = picker.visible_window(budget);
            assert!(window.len() <= budget);
            if budget == 0 {
                assert!(window.is_empty());
                continue;
            }
            let highlighted: Vec<&str> = window
                .iter()
                .filter(|(_, selected)| *selected)
                .map(|(name, _)| *name)
                .collect();
            assert_eq!(highlighted, vec![picker.selected_name().unwrap()]);
        }
    }
    picker.select_last();
    assert_eq!(
        picker.visible_window(2),
        [("default-light", false), ("terminal", true)]
    );
    assert_eq!(picker.visible_window(1), [("terminal", true)]);

    let mut all = ThemePicker::new(
        BUNDLED_THEME_NAMES
            .iter()
            .map(|name| name.to_string())
            .collect(),
        DEFAULT_THEME,
    );
    all.select_first();
    for position in 0..BUNDLED_THEME_NAMES.len() {
        all.select_first();
        all.move_selection(position as isize);
        let window = all.visible_window(3);
        assert_eq!(window.len(), 3);
        let highlighted: Vec<&str> = window
            .iter()
            .filter(|(_, selected)| *selected)
            .map(|(name, _)| *name)
            .collect();
        assert_eq!(highlighted, vec![all.selected_name().unwrap()]);
    }
    all.select_last();
    let tail = all.visible_window(3);
    assert_eq!(tail.len(), 3);
    assert!(
        tail.iter()
            .any(|(name, selected)| *selected && name == &all.selected_name().unwrap())
    );

    let mut prefix = ThemePicker::new(
        BUNDLED_THEME_NAMES
            .iter()
            .map(|name| name.to_string())
            .collect(),
        DEFAULT_THEME,
    );
    prefix.query_mut().push_str("tokyo-night");
    prefix.refilter();
    assert_eq!(prefix.selected_name(), Some("tokyo-night"));
    prefix.query_mut().push_str("-moon");
    prefix.refilter();
    assert_eq!(prefix.selected_name(), Some("tokyo-night-moon"));
    prefix.query_mut().clear();
    prefix.refilter();
    assert_eq!(
        prefix.selected_name(),
        Some("tokyo-night-moon"),
        "clearing the query keeps the highlighted theme"
    );

    let mut core = TerminalCore::new(40, 10);
    core.on_attached(Snapshot {
        session: Some("theme-session".to_string()),
        turn: Some(7),
        phase: Phase::Running,
        step: 2,
        attempt: 1,
        through: 0,
        confirmed_through: 0,
        pending_input: vec!["queued".to_string()],
        partial_reply: "partial".to_string(),
        provisional_tool: None,
        calls: Vec::new(),
        effort: Default::default(),
    });
    for ch in "keep my draft".chars() {
        let effects = core.on_input(InputEvent::Char(ch));
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, mote::terminal::Effect::Prompt(_)))
        );
    }
    assert_eq!(core.draft(), "keep my draft");
    let session_before = core.session_id();
    core.open_theme_picker(
        vec![
            "default-dark".to_string(),
            "default-light".to_string(),
            "terminal".to_string(),
        ],
        "default-dark",
    );
    assert!(core.provider_modal_active());
    assert_eq!(core.draft(), "keep my draft");
    assert_eq!(core.session_id(), session_before);
    assert_eq!(core.active_turn(), Some(7));

    let frame = core.live_frame_styled();
    let text = frame
        .iter()
        .map(|line| line.plain_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("theme>"), "{text}");
    assert!(text.contains("default-light"), "{text}");
    let effects = core.on_input(InputEvent::Down);
    assert!(effects.iter().any(|effect| matches!(
        effect,
        mote::terminal::Effect::ThemePreview { name } if name == "default-light"
    )));
    let effects = core.on_input(InputEvent::Escape);
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, mote::terminal::Effect::ThemeCancel))
    );
    assert!(!core.provider_modal_active());
    assert_eq!(core.draft(), "keep my draft");
    assert_eq!(core.session_id(), session_before);
    assert_eq!(core.active_turn(), Some(7));
    assert!(
        core.live_frame()
            .iter()
            .any(|line| line.contains("keep my draft"))
    );
}

struct ScriptSource {
    events: std::collections::VecDeque<LiveEvent>,
}

impl mote::terminal::LiveSource for ScriptSource {
    fn recv(&mut self) -> mote::contracts::Pending<'_, Option<LiveEvent>> {
        let event = self.events.pop_front();
        Box::pin(async move { event })
    }
}

struct ScriptPort {
    host: Arc<Mutex<Option<Arc<Loaded>>>>,
    records: Vec<Record>,
}

fn host_slot(host: Option<Arc<Loaded>>) -> Arc<Mutex<Option<Arc<Loaded>>>> {
    Arc::new(Mutex::new(host))
}

impl SessionPort for ScriptPort {
    fn attach(&self) -> mote::contracts::Pending<'_, ResultOf<Attached>> {
        let through = self.records.len() as Pos;
        let snapshot = Snapshot {
            session: Some("themes".to_string()),
            turn: None,
            phase: Phase::Idle,
            step: 0,
            attempt: 0,
            through,
            confirmed_through: through,
            pending_input: Vec::new(),
            partial_reply: String::new(),
            provisional_tool: None,
            calls: Vec::new(),
            effort: Default::default(),
        };
        let source = ScriptSource {
            events: std::collections::VecDeque::new(),
        };
        Box::pin(async move {
            Ok(Attached {
                snapshot,
                source: Box::new(source),
            })
        })
    }

    fn page(
        &self,
        _session: Option<mote::contracts::SessionId>,
        _through: Pos,
        cursor: Pos,
        limit: usize,
    ) -> mote::contracts::Pending<'_, ResultOf<Page>> {
        let records = self
            .records
            .iter()
            .filter(|record| record.pos >= cursor)
            .take(limit)
            .cloned()
            .collect();
        Box::pin(async move {
            Ok(Page {
                records,
                next: None,
            })
        })
    }

    fn invoke(
        &self,
        _name: &str,
        _arguments: Vec<String>,
    ) -> mote::contracts::Pending<'_, ResultOf<mote::contracts::InvokeOutcome>> {
        Box::pin(async move { Ok(mote::contracts::InvokeOutcome::Handled) })
    }

    fn command_definitions(
        &self,
    ) -> mote::contracts::Pending<'_, ResultOf<Vec<mote::commands::CommandDefinition>>> {
        Box::pin(async move { Ok(mote::commands::builtin_definitions()) })
    }

    fn complete_argument(
        &self,
        _name: &str,
        _prefix: &str,
        _preceding: Vec<String>,
    ) -> mote::contracts::Pending<'_, ResultOf<Vec<String>>> {
        Box::pin(async move { Ok(Vec::new()) })
    }

    fn ui_command(
        &self,
        _name: &str,
        _arguments: Vec<String>,
        _draft: String,
    ) -> mote::contracts::Pending<'_, ResultOf<Option<String>>> {
        Box::pin(async move { Ok(None) })
    }

    fn ui_host(&self) -> Option<Arc<Loaded>> {
        self.host.lock().expect("host slot lock poisoned").clone()
    }

    fn prompt(
        &self,
        _text: String,
    ) -> mote::contracts::Pending<'_, ResultOf<mote::contracts::ControlReply>> {
        Box::pin(async move { Ok(mote::contracts::ControlReply::Started(1)) })
    }

    fn steer(
        &self,
        turn: mote::contracts::TurnId,
        _text: String,
    ) -> mote::contracts::Pending<'_, ResultOf<mote::contracts::ControlReply>> {
        Box::pin(async move { Ok(mote::contracts::ControlReply::Queued(turn)) })
    }

    fn followup(
        &self,
        _text: String,
    ) -> mote::contracts::Pending<'_, ResultOf<mote::contracts::ControlReply>> {
        Box::pin(async move { Ok(mote::contracts::ControlReply::QueuedForLater) })
    }

    fn interrupt(
        &self,
        turn: mote::contracts::TurnId,
    ) -> mote::contracts::Pending<'_, ResultOf<mote::contracts::ControlReply>> {
        Box::pin(async move { Ok(mote::contracts::ControlReply::Stopping(turn)) })
    }

    fn resume_followups(&self) -> mote::contracts::Pending<'_, ResultOf<()>> {
        Box::pin(async move { Ok(()) })
    }

    fn remove_followup(&self, _index: usize) -> mote::contracts::Pending<'_, ResultOf<String>> {
        Box::pin(async move { Ok(String::new()) })
    }
}

fn keys(text: &str) -> Vec<InputEvent> {
    text.chars().map(InputEvent::Char).collect()
}

const PROBE_PLUGIN: &str = r#"return { setup = function()
    mote.register_view({
        id = "theme.probe",
        area = "above-composer",
        focusable = true,
        render = function(ctx)
            return { type = "column", rows = {
                { spans = {
                    { text = "PROBE theme=" .. tostring(ctx.theme), token = "accent", attributes = { bold = true } },
                    { text = " body", token = "text.primary" },
                } },
            } }
        end,
    })
end }"#;

fn config() -> LoopConfig {
    LoopConfig {
        width: 60,
        height: 12,
        tick_interval: Duration::from_millis(5),
    }
}

fn live_lines(trace: &[TraceEntry]) -> Vec<String> {
    trace
        .iter()
        .filter(|entry| entry.kind == WriteKind::Live)
        .flat_map(|entry| entry.lines.iter().cloned())
        .collect()
}

#[tokio::test]
async fn slash_theme_previews_cancels_confirms_persists_and_keeps_committed_history() {
    let loaded = load_themes(Some(("test.theme-probe", PROBE_PLUGIN))).await;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let sink = CaptureSink::new(Arc::new(ManualClock::new()));
    let trace = sink.trace_handle();
    let mut inputs = keys("/theme");
    inputs.extend([InputEvent::Enter, InputEvent::Down, InputEvent::Escape]);
    inputs.extend(keys("/theme"));
    inputs.extend([InputEvent::Enter, InputEvent::Down, InputEvent::Enter]);
    let port = ScriptPort {
        host: host_slot(Some(Arc::clone(&loaded))),
        records: vec![Record {
            pos: 1,
            entry: Entry::User("committed history".to_string()),
        }],
    };
    run_terminal_with_theme(
        Arc::new(port),
        QueueInput::new(inputs),
        sink,
        Arc::new(ManualClock::new()),
        config(),
        Some(root.clone()),
        ColorCapability::TrueColor,
    )
    .await
    .expect("theme picker run completes");

    let entries = trace.lock().unwrap().clone();
    let lives = live_lines(&entries);
    assert!(
        lives
            .iter()
            .any(|line| line.contains("PROBE theme=default-dark")),
        "{lives:?}"
    );
    assert!(
        lives.iter().any(|line| line.contains("theme>")),
        "{lives:?}"
    );
    assert!(
        lives
            .iter()
            .any(|line| line.contains("PROBE theme=default-light")),
        "{lives:?}"
    );
    let committed: Vec<&TraceEntry> = entries
        .iter()
        .filter(|entry| entry.kind == WriteKind::Committed)
        .collect();
    let committed_text = committed
        .iter()
        .flat_map(|entry| entry.lines.iter())
        .collect::<Vec<_>>();
    assert!(
        committed_text
            .iter()
            .any(|line| line.contains("committed history")),
        "{committed_text:?}"
    );
    assert_eq!(
        committed
            .iter()
            .map(|entry| entry.lines.len())
            .sum::<usize>(),
        1,
        "switch preview/cancel/confirm never rewrites committed history"
    );
    assert!(
        std::fs::read_to_string(preference_path(&root))
            .unwrap()
            .contains("default-light")
    );
    assert_eq!(
        load_preference(&root),
        (Some("default-light".to_string()), None),
        "confirm persisted the highlighted theme"
    );

    // New process: saved explicit selection wins over init/default.
    let second = CaptureSink::new(Arc::new(ManualClock::new()));
    let second_trace = second.trace_handle();
    run_terminal_with_theme(
        Arc::new(ScriptPort {
            host: host_slot(Some(loaded)),
            records: Vec::new(),
        }),
        QueueInput::new(Vec::new()),
        second,
        Arc::new(ManualClock::new()),
        config(),
        Some(root),
        ColorCapability::TrueColor,
    )
    .await
    .expect("second run completes");
    let second_lives = live_lines(&second_trace.lock().unwrap());
    assert!(
        second_lives
            .iter()
            .any(|line| line.contains("PROBE theme=default-light")),
        "{second_lives:?}"
    );
    assert!(
        !second_lives
            .iter()
            .any(|line| line.contains("PROBE theme=default-dark"))
    );
}

#[tokio::test]
async fn cancel_restores_prior_live_theme_and_never_persists_preview() {
    let loaded = load_themes(Some(("test.theme-probe", PROBE_PLUGIN))).await;
    let dir = tempfile::tempdir().unwrap();
    let sink = CaptureSink::new(Arc::new(ManualClock::new()));
    let trace = sink.trace_handle();
    let mut inputs = keys("/theme");
    inputs.push(InputEvent::Enter);
    inputs.extend(keys("default-light"));
    inputs.push(InputEvent::Escape);
    run_terminal_with_theme(
        Arc::new(ScriptPort {
            host: host_slot(Some(loaded)),
            records: Vec::new(),
        }),
        QueueInput::new(inputs),
        sink,
        Arc::new(ManualClock::new()),
        config(),
        Some(dir.path().to_path_buf()),
        ColorCapability::TrueColor,
    )
    .await
    .expect("cancel run completes");
    let entries = trace.lock().unwrap().clone();
    let lives = live_lines(&entries);
    let preview = lives
        .iter()
        .position(|line| line.contains("PROBE theme=default-light"))
        .unwrap_or_else(|| panic!("preview rendered: {lives:?}"));
    let restored = lives
        .iter()
        .skip(preview + 1)
        .position(|line| line.contains("PROBE theme=default-dark"))
        .expect("cancel restored dark");
    assert!(preview < restored + preview + 1);
    assert!(
        !preference_path(dir.path()).exists(),
        "cancel writes no preference"
    );
}

#[tokio::test]
async fn every_bundled_variant_previews_cancels_confirms_and_restarts_through_session() {
    let loaded = load_themes(None).await;
    let definitions = loaded.theme_definitions();
    let dir = tempfile::tempdir().unwrap();
    for name in BUNDLED_THEME_NAMES {
        let mut session =
            ThemeSession::load(definitions.clone(), None, None, ColorCapability::TrueColor);
        assert_eq!(session.active(), DEFAULT_THEME);

        session
            .preview(name)
            .unwrap_or_else(|error| panic!("{name} previews: {error}"));
        assert_eq!(session.active(), name);
        assert!(
            session.diagnostics().is_empty(),
            "{name}: {:?}",
            session.diagnostics()
        );

        session
            .restore(DEFAULT_THEME)
            .expect("cancel restores default-dark");
        assert_eq!(session.active(), DEFAULT_THEME);

        save_preference(dir.path(), name).expect("confirm saves preference");
        assert_eq!(
            load_preference(dir.path()),
            (Some(name.to_string()), None),
            "{name} persisted"
        );
        let restarted = ThemeSession::load(
            definitions.clone(),
            Some(name.to_string()),
            Some("default-light".to_string()),
            ColorCapability::TrueColor,
        );
        assert_eq!(restarted.active(), name);
        assert!(
            restarted.diagnostics().is_empty(),
            "{name} restart: {:?}",
            restarted.diagnostics()
        );
        std::fs::remove_file(preference_path(dir.path())).unwrap();
    }
}

#[tokio::test]
async fn slash_theme_cancels_confirms_and_restarts_every_bundled_variant() {
    let loaded = load_themes(Some(("test.theme-probe", PROBE_PLUGIN))).await;
    for name in BUNDLED_THEME_NAMES {
        // Cancel path through the real terminal loop: preview by filtering
        // the picker, Escape without writing any preference.
        let cancel_dir = tempfile::tempdir().unwrap();
        let cancel_sink = CaptureSink::new(Arc::new(ManualClock::new()));
        let cancel_trace = cancel_sink.trace_handle();
        let mut cancel_inputs = keys("/theme");
        cancel_inputs.push(InputEvent::Enter);
        cancel_inputs.extend(keys(name));
        cancel_inputs.push(InputEvent::Escape);
        run_terminal_with_theme(
            Arc::new(ScriptPort {
                host: host_slot(Some(Arc::clone(&loaded))),
                records: Vec::new(),
            }),
            QueueInput::new(cancel_inputs),
            cancel_sink,
            Arc::new(ManualClock::new()),
            config(),
            Some(cancel_dir.path().to_path_buf()),
            ColorCapability::TrueColor,
        )
        .await
        .unwrap_or_else(|error| panic!("{name} cancel run: {error:?}"));
        assert!(
            !preference_path(cancel_dir.path()).exists(),
            "{name}: cancel wrote no preference"
        );
        let cancel_entries = cancel_trace.lock().unwrap().clone();
        let cancel_lives = live_lines(&cancel_entries);
        assert!(
            cancel_lives
                .iter()
                .any(|line| line.contains("PROBE theme=default-dark")),
            "{name}: cancel restored default-dark: {cancel_lives:?}"
        );
        if name != DEFAULT_THEME {
            let preview = cancel_lives
                .iter()
                .position(|line| line.contains(&format!("PROBE theme={name} ")))
                .unwrap_or_else(|| panic!("{name}: preview rendered: {cancel_lives:?}"));
            assert!(
                cancel_lives[preview + 1..]
                    .iter()
                    .any(|line| line.contains("PROBE theme=default-dark")),
                "{name}: cancel restored after preview: {cancel_lives:?}"
            );
        }

        // Confirm path saves the highlighted variant, then a fresh process
        // run restarts directly in that theme.
        let dir = tempfile::tempdir().unwrap();
        let sink = CaptureSink::new(Arc::new(ManualClock::new()));
        let trace = sink.trace_handle();
        let mut inputs = keys("/theme");
        inputs.push(InputEvent::Enter);
        inputs.extend(keys(name));
        inputs.push(InputEvent::Enter);
        run_terminal_with_theme(
            Arc::new(ScriptPort {
                host: host_slot(Some(Arc::clone(&loaded))),
                records: Vec::new(),
            }),
            QueueInput::new(inputs),
            sink,
            Arc::new(ManualClock::new()),
            config(),
            Some(dir.path().to_path_buf()),
            ColorCapability::TrueColor,
        )
        .await
        .unwrap_or_else(|error| panic!("{name} confirm run: {error:?}"));
        assert_eq!(
            load_preference(dir.path()),
            (Some(name.to_string()), None),
            "{name}: confirm persisted"
        );
        let lives = live_lines(&trace.lock().unwrap());
        assert!(
            lives
                .iter()
                .any(|line| line.contains(&format!("PROBE theme={name} "))),
            "{name}: confirmed theme rendered: {lives:?}"
        );

        let restart_sink = CaptureSink::new(Arc::new(ManualClock::new()));
        let restart_trace = restart_sink.trace_handle();
        run_terminal_with_theme(
            Arc::new(ScriptPort {
                host: host_slot(Some(Arc::clone(&loaded))),
                records: Vec::new(),
            }),
            QueueInput::new(Vec::new()),
            restart_sink,
            Arc::new(ManualClock::new()),
            config(),
            Some(dir.path().to_path_buf()),
            ColorCapability::TrueColor,
        )
        .await
        .unwrap_or_else(|error| panic!("{name} restart run: {error:?}"));
        let restart_lives = live_lines(&restart_trace.lock().unwrap());
        assert!(
            restart_lives
                .iter()
                .any(|line| line.contains(&format!("PROBE theme={name} "))),
            "{name}: restarted theme rendered: {restart_lives:?}"
        );
        if name != DEFAULT_THEME {
            assert!(
                !restart_lives
                    .iter()
                    .any(|line| line.contains("PROBE theme=default-dark")),
                "{name}: saved selection wins on restart: {restart_lives:?}"
            );
        }
    }
}

#[test]
fn bundled_family_sources_carry_pinned_provenance_and_upstream_licenses() {
    let catppuccin = include_str!("../bundled/ui/themes/catppuccin.lua");
    assert!(catppuccin.contains(
        "https://github.com/catppuccin/palette at 07d02aa110ef9eb7e7427afca5c73ba9cf7f8ebd"
    ));
    assert!(catppuccin.contains("palette.json"));
    assert!(catppuccin.contains("third_party/themes/catppuccin/"));
    assert!(catppuccin.contains("mote.register_theme"));

    let tokyo = include_str!("../bundled/ui/themes/tokyo-night.lua");
    assert!(tokyo.contains(
        "https://github.com/folke/tokyonight.nvim at 590951094a8f0b422b17c45788500fd719de86aa"
    ));
    assert!(tokyo.contains("lua/tokyonight/colors/{storm,moon,night,day}.lua"));
    assert!(tokyo.contains("extras/opencode/tokyonight_day.json"));
    assert!(tokyo.contains("third_party/themes/tokyo-night/"));
    assert!(tokyo.contains("mote.register_theme"));

    let rose_pine = include_str!("../bundled/ui/themes/rose-pine.lua");
    assert!(rose_pine.contains(
        "https://github.com/rose-pine/palette at 92af52b465ab6e47437aca223c9b8d3009a2023b"
    ));
    assert!(rose_pine.contains("palette.json"));
    assert!(rose_pine.contains("third_party/themes/rose-pine/"));
    assert!(rose_pine.contains("mote.register_theme"));

    for source in [catppuccin, tokyo, rose_pine] {
        assert!(source.contains("return {") && source.contains("setup = function()"));
        assert!(
            !source.contains("require("),
            "ordinary bundled plugin chunk"
        );
    }

    let readme = include_str!("../third_party/themes/README.md");
    for required in [
        "07d02aa110ef9eb7e7427afca5c73ba9cf7f8ebd",
        "590951094a8f0b422b17c45788500fd719de86aa",
        "92af52b465ab6e47437aca223c9b8d3009a2023b",
        "diff.addedBackground",
        "extras/opencode/tokyonight_day.json",
    ] {
        assert!(readme.contains(required), "README records {required}");
    }
    let cat_license = include_str!("../third_party/themes/catppuccin/LICENSE");
    assert!(cat_license.contains("MIT License"));
    assert!(cat_license.contains("Copyright (c) 2021 Catppuccin"));
    let tokyo_license = include_str!("../third_party/themes/tokyo-night/LICENSE");
    assert!(tokyo_license.contains("Apache License"));
    assert!(tokyo_license.contains("Version 2.0"));
    let rose_license = include_str!("../third_party/themes/rose-pine/LICENSE");
    assert!(rose_license.contains("MIT License"));
    assert!(rose_license.contains("Copyright (c) mvllow"));
}

#[derive(Clone, Default)]
struct SharedWriter(Arc<Mutex<Vec<u8>>>);

impl Write for SharedWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

async fn run_writer(
    loaded: Arc<Loaded>,
    input: Vec<InputEvent>,
    capability: ColorCapability,
    root: &Path,
) -> String {
    let writer = SharedWriter::default();
    let bytes = Arc::clone(&writer.0);
    let sink = RatatuiSink::new_with_size(writer, 12, 60, 12).expect("ratatui sink");
    run_terminal_with_theme(
        Arc::new(ScriptPort {
            host: host_slot(Some(loaded)),
            records: Vec::new(),
        }),
        QueueInput::new(input),
        sink,
        Arc::new(ManualClock::new()),
        config(),
        Some(root.to_path_buf()),
        capability,
    )
    .await
    .expect("writer run completes");
    let output = bytes.lock().unwrap().clone();
    String::from_utf8_lossy(&output).to_string()
}

struct PaletteProbeSink {
    palettes: Arc<Mutex<Vec<ResolvedStyle>>>,
}

impl OutputSink for PaletteProbeSink {
    fn commit(&mut self, _lines: &[String]) -> io::Result<()> {
        Ok(())
    }

    fn live(&mut self, _lines: &[String]) -> io::Result<()> {
        Ok(())
    }

    fn enter_viewer(&mut self) -> io::Result<()> {
        Ok(())
    }

    fn viewer(&mut self, _lines: &[String]) -> io::Result<()> {
        Ok(())
    }

    fn exit_viewer(&mut self) -> io::Result<()> {
        Ok(())
    }

    fn resize(&mut self, _width: u16, _height: u16) -> io::Result<()> {
        Ok(())
    }

    fn set_palette(&mut self, palette: Box<dyn Palette + Send + Sync>) -> bool {
        self.palettes
            .lock()
            .expect("palette probe lock poisoned")
            .push(palette.resolve(&Token::new(tokens::ACCENT)).clone());
        true
    }
}

async fn wait_for_palettes(
    palettes: &Arc<Mutex<Vec<ResolvedStyle>>>,
    mut ready: impl FnMut(&[ResolvedStyle]) -> bool,
) {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if ready(&palettes.lock().expect("palette probe lock poisoned")) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("palette update arrived");
}

#[tokio::test]
async fn host_reload_detects_a_fresh_generation_and_resets_preview_to_default_palette() {
    let first = load_themes(Some(("test.theme-probe", PROBE_PLUGIN))).await;
    assert!(!first.theme_definitions().is_empty());
    let slot = host_slot(Some(first));
    let dir = tempfile::tempdir().unwrap();
    let input = SharedQueueInput::new();
    let palettes = Arc::new(Mutex::new(Vec::new()));
    let handle = tokio::spawn(run_terminal_with_theme(
        Arc::new(ScriptPort {
            host: Arc::clone(&slot),
            records: Vec::new(),
        }),
        input.clone(),
        PaletteProbeSink {
            palettes: Arc::clone(&palettes),
        },
        Arc::new(ManualClock::new()),
        config(),
        Some(dir.path().to_path_buf()),
        ColorCapability::TrueColor,
    ));

    for event in keys("/theme") {
        input.push(event);
    }
    input.push(InputEvent::Enter);
    input.push(InputEvent::Down);
    wait_for_palettes(&palettes, |entries| {
        entries
            .iter()
            .any(|style| style.foreground == Color::Rgb(0x09, 0x69, 0xda))
    })
    .await;

    // Drop the old generation before loading its replacement so the
    // allocator may reuse its address; identity must still change.
    let old = slot.lock().unwrap().take();
    assert!(old.is_some());
    drop(old);
    let replacement = Arc::new(
        host::load_with_home(
            None,
            vec![("test.theme-probe".to_string(), PROBE_PLUGIN.to_string())],
            None,
        )
        .await
        .expect("replacement generation loads offline"),
    );
    assert!(replacement.theme_definitions().is_empty());
    *slot.lock().unwrap() = Some(replacement);

    let before_tick = palettes.lock().unwrap().len();
    input.push(InputEvent::Tick);
    wait_for_palettes(&palettes, |entries| {
        entries.len() > before_tick && entries.last().unwrap().foreground == Color::Default
    })
    .await;

    // The stale picker still emits a preview event after the reload; it
    // must not restore the lost theme palette, and cancelling stays at
    // terminal defaults.
    input.push(InputEvent::Down);
    input.push(InputEvent::Escape);
    wait_for_palettes(&palettes, |entries| entries.len() >= before_tick + 2).await;
    input.push(InputEvent::InterruptKey);
    tokio::time::timeout(Duration::from_secs(2), handle)
        .await
        .expect("theme loop exits")
        .expect("theme task joins")
        .expect("theme loop completes");

    let entries = palettes.lock().unwrap();
    assert!(
        entries[before_tick..]
            .iter()
            .all(|style| style.foreground == Color::Default),
        "reload and later preview/cancel must use DefaultPalette: {entries:?}"
    );
}

#[tokio::test]
async fn real_sink_emits_truecolor_basic_ansi_and_no_color_for_the_active_theme() {
    let loaded = load_themes(Some(("test.theme-probe", PROBE_PLUGIN))).await;
    let dir = tempfile::tempdir().unwrap();

    let dark = run_writer(
        Arc::clone(&loaded),
        Vec::new(),
        ColorCapability::TrueColor,
        dir.path(),
    )
    .await;
    assert!(dark.contains("PROBE theme=default-dark"), "{dark:?}");
    assert!(
        dark.contains("38;2;203;166;247"),
        "truecolor accent reaches backend: {dark:?}"
    );

    let mut terminal_inputs = keys("/theme");
    terminal_inputs.push(InputEvent::Enter);
    terminal_inputs.extend(keys("terminal"));
    terminal_inputs.push(InputEvent::Enter);
    let terminal = run_writer(
        Arc::clone(&loaded),
        terminal_inputs,
        ColorCapability::Ansi16,
        dir.path(),
    )
    .await;
    assert!(terminal.contains("PROBE theme=terminal"), "{terminal:?}");
    assert!(
        terminal.contains("\u{1b}[36m") || terminal.contains("\u{1b}[36;"),
        "terminal theme cyan maps to basic ANSI, not 256-color: {terminal:?}"
    );
    assert!(
        !terminal.contains("38;5;6"),
        "basic capability avoids 256 sequences"
    );

    let mut no_color_inputs = keys("/theme");
    no_color_inputs.push(InputEvent::Enter);
    no_color_inputs.extend(keys("terminal"));
    no_color_inputs.push(InputEvent::Enter);
    let monochrome = run_writer(
        loaded,
        no_color_inputs,
        ColorCapability::NoColor,
        dir.path(),
    )
    .await;
    assert!(
        monochrome.contains("PROBE theme=terminal"),
        "{monochrome:?}"
    );
    assert!(
        !monochrome.contains("38;2;"),
        "no truecolor in no-color mode"
    );
    assert!(
        !monochrome.contains("38;5;"),
        "no 256 color in no-color mode"
    );
    assert!(
        !monochrome.contains("\u{1b}[36m"),
        "no basic color in no-color mode"
    );
}
