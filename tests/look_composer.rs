//! The composer, picker and footer of the quiet look.

use crate::presets;
use mote::contracts::{Phase, Snapshot};
use mote::extensions::assets::BundledSources;
use mote::extensions::host::Loaded;
use mote::providers::catalog::management::{ModelEntry, ModelKey};
use mote::terminal::frontend::clock::ManualClock;
use mote::terminal::frontend::composer::{
    Composer, ComposerStyle, Suggestion, parse_composer_style,
};
use mote::terminal::frontend::picker::{
    PickerPresentation, PickerStyle, ProviderOverview, parse_picker_style,
};
use mote::terminal::frontend::session_port::SessionAppearance;
use mote::terminal::frontend::styled::{Padding, display_width};
use mote::terminal::frontend::ui::UiBridge;
use mote::terminal::{InputEvent, StyledLine, TerminalCore, Token};
use serde_json::json;
use std::sync::Arc;

const UI_OWNERS: [&str; 3] = [
    "bundled.theme.default-dark",
    "bundled.theme.default-light",
    "bundled.theme.terminal",
];

async fn load_ui() -> Arc<Loaded> {
    let specs = BundledSources::embedded_only().specs_for(&UI_OWNERS);
    Arc::new(
        presets::load(specs, Some("quiet"))
            .await
            .expect("composer appearance fixture load"),
    )
}

fn active_core() -> TerminalCore {
    let mut core = TerminalCore::new(80, 24);
    core.on_attached(Snapshot {
        ended_undelivered: None,
        session: Some("composer-fixture".to_string()),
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
        partial_thinking: String::new(),
        provisional_tool: None,
        calls: Vec::new(),
        effort: Default::default(),
    });
    core
}

fn composed_text(bridge: &UiBridge, core: &TerminalCore) -> String {
    bridge
        .compose_live_frame(core)
        .iter()
        .map(StyledLine::plain_text)
        .collect::<Vec<_>>()
        .join("\n")
}

fn model(provider: &str, account: &str, name: &str, available: bool) -> ModelEntry {
    ModelEntry {
        key: ModelKey::new(provider, Some(account.to_string()), name),
        provider: provider.to_string(),
        account_label: Some(account.to_string()),
        available,
    }
}

fn overview(entries: Vec<ModelEntry>) -> ProviderOverview {
    ProviderOverview {
        typed: Vec::new(),
        entries,
        default_model: None,
        preferred: Vec::new(),
        current_model: None,
    }
}

fn assert_widths(lines: &[StyledLine], width: usize) {
    for line in lines {
        let text = line.plain_text();
        assert!(
            display_width(&text) <= width,
            "line wider than {width}: {text:?}"
        );
    }
}

#[test]
fn default_ui_composer_is_banded_inset_and_keeps_menu_and_short_cursor_visible() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let loaded = load_ui().await;
        let component = loaded.ui_component("composer").expect("bundled composer");
        let value = loaded
            .invoke_ui_component(&component, vec![json!({})], None)
            .await
            .unwrap();
        let ComposerStyle::Structured(presentation) = parse_composer_style(&value).unwrap() else {
            panic!("default composer is structured");
        };
        assert_eq!(presentation.prompt, "");
        assert_eq!(presentation.cursor, "▏");
        assert!(presentation.cursor_blink);
        assert!(!presentation.border);
        assert_eq!(presentation.tokens.placeholder, "composer.placeholder");
        assert_eq!(presentation.tokens.cursor, "composer.prompt");

        let mut composer = Composer::new();
        let frame = composer.styled_frame(24, 8, &presentation);
        assert_eq!(frame.padding_top.len(), 1);
        assert_eq!(frame.padding_bottom.len(), 1);
        assert!(frame.border_top.is_none() && frame.border_bottom.is_none());
        assert_eq!(frame.lines().len(), 3, "spaced band around one draft row");
        assert_eq!(frame.content_rows[0].plain_text(), "▏ Write a message…");
        assert!(
            frame.content_rows[0]
                .spans
                .iter()
                .any(|span| span.text == "▏" && span.token == Token::new("composer.prompt"))
        );
        assert!(
            frame.content_rows[0]
                .spans
                .iter()
                .any(|span| span.text.contains("Write a message")
                    && span.token == Token::new("composer.placeholder"))
        );
        for line in frame.lines() {
            assert_eq!(line.background, Some(Token::new("message.userBackground")));
            assert_eq!(line.padding, Padding::new(0, 1, 0, 1));
            assert!(!line.plain_text().contains('›'));
        }
        let cursor = frame.cursor.unwrap();
        assert_eq!((cursor.row, cursor.column), (0, 1));

        for (width, height) in [(8, 2), (4, 1), (1, 1)] {
            let frame = composer.styled_frame(width, height, &presentation);
            assert!(frame.lines().len() <= height, "{width}x{height}: {frame:?}");
            assert!(!frame.content_rows.is_empty());
            assert!(
                frame
                    .content_rows
                    .iter()
                    .any(|line| line.plain_text().contains('▏'))
            );
            for line in frame.lines() {
                assert_eq!(line.background, Some(Token::new("message.userBackground")));
                assert!(line.padding.left + line.padding.right < width);
            }
            assert_widths(&frame.lines(), width);
            let cursor = frame.cursor.unwrap();
            assert!(cursor.row < frame.content_rows.len());
            assert!(cursor.column < width);
        }

        composer.replace_range(0, 0, "draft");
        composer.set_suggestions(
            (0..4)
                .map(|index| Suggestion::new(format!("item-{index}"), "commands"))
                .collect(),
            true,
        );
        composer.menu_next();
        let frame = composer.styled_frame(32, 8, &presentation);
        assert_widths(&frame.lines(), 32);
        assert!(!frame.menu_rows.is_empty());
        for line in frame.content_rows.iter().chain(&frame.menu_rows) {
            assert_eq!(line.background, Some(Token::new("message.userBackground")));
            assert_eq!(line.padding, Padding::new(0, 1, 0, 1));
        }
        assert!(
            frame
                .menu_rows
                .iter()
                .flat_map(|line| &line.spans)
                .any(|span| span.token == Token::new("accent")),
            "selected menu marker keeps its semantic token inside the band"
        );
    });
}

#[test]
fn default_ui_provides_structured_composer_and_picker_presentations() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let loaded = load_ui().await;
        let composer_component = loaded.ui_component("composer").expect("bundled composer");
        let composer_value = loaded
            .invoke_ui_component(&composer_component, vec![json!({"marker": "›"})], None)
            .await
            .unwrap();
        let ComposerStyle::Structured(composer) = parse_composer_style(&composer_value).unwrap()
        else {
            panic!("default composer is structured");
        };
        let mut draft = Composer::new();
        draft.replace_range(0, 0, "hello\nworld");
        let frame = draft.styled_frame(24, 8, &composer);
        assert_widths(&frame.lines(), 24);
        assert!(frame.border_top.is_none() && frame.border_bottom.is_none());
        assert_eq!(composer.prompt, "");
        assert_eq!(
            composer.background.as_deref(),
            Some("message.userBackground")
        );
        assert_eq!(composer.padding, Padding::new(1, 1, 1, 1));
        assert_eq!(composer.gap_above, 1);
        assert_eq!(frame.padding_top.len(), 1);
        assert_eq!(frame.padding_bottom.len(), 1);
        assert!(
            frame
                .lines()
                .iter()
                .all(|line| line.background == Some(Token::new("message.userBackground")))
        );
        let picker_component = loaded.ui_component("picker").expect("bundled picker");
        let picker_value = loaded
            .invoke_ui_component(&picker_component, vec![json!({"surface": "picker"})], None)
            .await
            .unwrap();
        let PickerStyle::Structured(picker) = parse_picker_style(&picker_value).unwrap() else {
            panic!("default picker is structured");
        };
        assert_eq!(picker.title, "Select model");
        assert_eq!(picker.marker_selected, "›");
        assert_eq!(picker.marker_current, "●");
        assert_eq!(picker.marker_default, "★");
    });
}

#[tokio::test]
async fn ui_bridge_places_default_footer_below_composer_and_tracks_safe_appearance() {
    let loaded = load_ui().await;
    let mut core = active_core();
    let mut bridge = UiBridge::new();
    let clock = Arc::new(ManualClock::new());
    bridge.set_clock(clock.clone());
    bridge.set_theme("default-dark");
    bridge.set_appearance(SessionAppearance {
        cwd: Some("/work/mote".to_string()),
        branch: Some("main".to_string()),
        provider: Some("openai".to_string()),
        model: Some("gpt-5".to_string()),
        context_window: Some(200_000),
        context_used: Some(50_000),
        context_unknown: None,
        effort: Default::default(),
    });
    bridge.sync_host(Some(loaded.clone()), &mut core);
    assert!(bridge.refresh(&mut core).await);

    let composed = composed_text(&bridge, &core);
    let prompt_index = bridge
        .compose_live_frame(&core)
        .iter()
        .position(|line| line.plain_text().contains("Write a message"))
        .expect("composer prompt present");
    let footer_index = bridge
        .compose_live_frame(&core)
        .iter()
        .position(|line| line.plain_text().contains("/work/mote"))
        .expect("footer present");
    assert!(
        footer_index > prompt_index,
        "footer below composer:\n{composed}"
    );
    assert!(composed.contains("on main"), "{composed}");
    assert!(composed.contains("openai"), "{composed}");
    assert!(composed.contains("gpt-5"), "{composed}");
    assert!(composed.contains("25% context"), "{composed}");
    assert!(composed.contains("· 0s ·"), "{composed}");
    assert!(composed.contains("1 queued"), "{composed}");

    // Elapsed work uses the injected clock rather than an assumed tick
    // interval. The footer asks to be drawn again after a second, which is
    // when the terminal loop wakes up.
    clock.advance(std::time::Duration::from_secs(2));
    core.on_input(InputEvent::Tick);
    assert!(
        bridge
            .next_timer()
            .is_some_and(|due| due <= mote::terminal::Clock::now(&*clock))
    );
    assert!(bridge.refresh(&mut core).await);
    let ticked = composed_text(&bridge, &core);
    assert!(ticked.contains("· 2s ·"), "{ticked}");

    // Appearance metadata changes are safe display-only updates and hide
    // unknown context usage instead of inventing a value.
    bridge.set_appearance(SessionAppearance {
        cwd: Some("/work/mote".to_string()),
        branch: None,
        provider: Some("openai".to_string()),
        model: Some("gpt-5".to_string()),
        context_window: Some(128_000),
        context_used: None,
        context_unknown: None,
        effort: Default::default(),
    });
    assert!(bridge.refresh(&mut core).await);
    let updated = composed_text(&bridge, &core);
    assert!(updated.contains("128k window"), "{updated}");
    assert!(!updated.contains("on main"), "{updated}");
    assert!(!updated.contains('%'), "{updated}");

    // Interrupted state is a committed notice now, not a live row. The footer
    // updates without elapsed work time while pending input is still known.
    let _ = core.on_interrupted(1, 0, None);
    bridge.mark_dirty();
    assert!(bridge.refresh(&mut core).await);
    let interrupted = composed_text(&bridge, &core);
    assert!(interrupted.contains("/work/mote"), "{interrupted}");
    assert!(interrupted.contains("1 queued"), "{interrupted}");
    assert!(!interrupted.contains("2s"), "{interrupted}");
}

#[tokio::test]
async fn crowded_narrow_picker_keeps_query_and_highlight_over_live_and_hint() {
    let loaded = load_ui().await;
    let mut core = TerminalCore::new(36, 4);
    core.on_attached(Snapshot {
        ended_undelivered: None,
        session: Some("crowded".to_string()),
        turn: Some(1),
        phase: Phase::Running,
        step: 1,
        attempt: 1,
        through: 0,
        confirmed_through: 0,
        pending_input: vec![mote::contracts::PendingInput {
            id: 1,
            kind: mote::contracts::PendingKind::FollowUp,
            text: "queued".to_string(),
            held: false,
        }],
        partial_reply: String::new(),
        partial_thinking: String::new(),
        provisional_tool: None,
        calls: Vec::new(),
        effort: Default::default(),
    });
    let entries = vec![
        model("openai", "Alpha", "gpt-4", true),
        model("openai", "Alpha", "gpt-4o", true),
    ];
    core.set_picker_style(Some(PickerStyle::Structured(PickerPresentation::default())));
    core.on_provider_overview(Ok(overview(entries)), Some("gpt".to_string()));
    core.on_input(InputEvent::Down);
    let mut bridge = UiBridge::new();
    bridge.sync_host(Some(loaded), &mut core);
    bridge.set_theme("default-dark");
    bridge.set_appearance(SessionAppearance {
        cwd: Some("/work/mote".to_string()),
        ..SessionAppearance::default()
    });
    assert!(bridge.refresh(&mut core).await);
    let frame = bridge.compose_live_frame(&core);
    let text = frame
        .iter()
        .map(StyledLine::plain_text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(frame.len() <= 4, "{text}");
    assert!(text.contains("models>"), "{text}");
    assert!(text.contains("▌ gpt-4o"), "{text}");
    assert!(text.contains("/work/mote"), "{text}");
    assert!(
        !text.contains("Esc close"),
        "hint must yield to the picker: {text}"
    );
    assert!(
        !text.contains("working"),
        "live rows yield to focused input: {text}"
    );
}
