//! Phase 8D appearance checks: bounded structured composer, grouped model
//! picker, masked prompt, footer-only status layout and cached session data.

use crate::caret;
use std::sync::Arc;

use serde_json::json;

use mote::contracts::{Phase, Snapshot};
use mote::extensions::assets::BundledSources;
use mote::extensions::host::{self};
use mote::providers::catalog::management::{ModelEntry, ModelKey};
use mote::terminal::frontend::composer::{
    Composer, ComposerPresentation, ComposerStyle, DefaultAction, KeyStroke, Suggestion,
    parse_composer_style,
};
use mote::terminal::frontend::picker::{
    MaskedPrompt, ModelPicker, PickerFrame, PickerPresentation, PickerStyle, ProviderActionReply,
    ProviderOverview, masked_prompt_frame, parse_picker_style,
};
use mote::terminal::frontend::session_port::SessionAppearance;
use mote::terminal::frontend::styled::{Padding, SemanticToken, display_width};
use mote::terminal::frontend::ui::{
    StatusDisplay, StatusPresentation, UiBridge, render_status_frame,
};
use mote::terminal::{InputEvent, StyledLine, TerminalCore, Token};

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
            chips: Vec::new(),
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
fn composer_is_bounded_wraps_wide_paste_and_keeps_cursor_and_selection_visible() {
    let mut composer = Composer::new();
    let presentation = ComposerPresentation::default();
    let empty = composer.styled_frame(20, 6, &presentation);
    assert!(empty.border_top.is_some() && empty.border_bottom.is_some());
    let empty_text = empty
        .content_rows
        .iter()
        .map(StyledLine::plain_text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(empty_text.contains("Write a message…"), "{empty_text}");
    assert_eq!(
        caret::with_caret(&empty.content_rows),
        ["› ‸Write a message…"]
    );

    let paste =
        "alpha beta gamma delta\nwide 你好 世界 paste with enough words to wrap\nfinal line";
    assert_eq!(
        composer.apply_default_key(&KeyStroke::named("paste", Some(paste.to_string()))),
        DefaultAction::Edited
    );
    assert_eq!(composer.draft(), paste);
    composer.set_selection(3, 7);

    let frame = composer.styled_frame(16, 7, &presentation);
    assert_widths(&frame.lines(), 16);
    assert!(frame.content_rows.len() <= presentation.max_rows);
    assert_eq!(
        frame.border_top.as_ref().unwrap().plain_text(),
        "─".repeat(16)
    );
    assert!(
        frame
            .content_rows
            .iter()
            .flat_map(|line| &line.spans)
            .any(|span| span.attributes.underline && span.background == Some(Token::new("accent"))),
        "selection is styled: {:?}",
        frame.content_rows
    );

    composer.set_cursor(composer.char_len());
    let end = composer.styled_frame(12, 6, &presentation);
    assert_widths(&end.lines(), 12);
    assert!(end.content_rows.len() <= presentation.max_rows);
    assert!(end.scroll > 0, "end of long draft scrolls: {end:?}");
    let cursor = end.cursor.expect("cursor visible");
    assert!(cursor.row < end.content_rows.len());
    assert!(cursor.absolute_row >= end.scroll);
    let cursor_row = caret::with_caret(&end.content_rows).swap_remove(cursor.row);
    // The last line fills the width, so the cursor has a row of its own.
    assert_eq!(cursor_row, "  ‸ ");
    let before: String = cursor_row.chars().take_while(|c| *c != '‸').collect();
    assert_eq!(display_width(&before), cursor.column);
    assert!(cursor.column < 12);
}

#[test]
fn composer_menu_is_bounded_and_keeps_selected_suggestion_visible() {
    let mut composer = Composer::new();
    let mut presentation = ComposerPresentation::default();
    presentation.border_glyph = "━".to_string();
    composer.replace_range(0, 0, "draft");
    composer.set_suggestions(
        (0..8)
            .map(|index| {
                let mut suggestion = Suggestion::new(format!("item-{index}"), "commands")
                    .with_detail(format!("detail {index}"));
                suggestion.insert_text = format!("insert-{index}");
                suggestion
            })
            .collect(),
        true,
    );
    for _ in 0..7 {
        composer.menu_next();
    }
    let frame = composer.styled_frame(40, 9, &presentation);
    assert_widths(&frame.lines(), 40);
    assert!(!frame.menu_rows.is_empty());
    assert!(frame.menu_rows.len() <= presentation.menu_rows);
    let menu: Vec<String> = frame.menu_rows.iter().map(StyledLine::plain_text).collect();
    assert!(
        menu.iter()
            .any(|line| line.contains("item-7") && line.starts_with('▌')),
        "selected menu row visible: {menu:?}"
    );
    assert!(menu.iter().any(|line| line.contains("detail 7")));
    assert!(!menu.iter().any(|line| line.contains("commands")));
    presentation.menu_sources = true;
    let frame = composer.styled_frame(40, 9, &presentation);
    let mut named = frame.menu_rows.iter().map(StyledLine::plain_text);
    assert!(named.next_back().unwrap().ends_with("detail 7  commands"));
    assert_eq!(composer.draft(), "draft");

    composer.close_menu();
    let closed = composer.styled_frame(40, 9, &presentation);
    assert!(closed.menu_rows.is_empty());
}

#[test]
fn composer_and_picker_structured_style_parse_and_validate_tokens() {
    let composer = parse_composer_style(&json!({
        "placeholder": {"text": "Say something", "token": "warning"},
        "border": false,
        "tokens": {"prompt": "success"}
    }))
    .unwrap();
    let ComposerStyle::Structured(config) = composer else {
        panic!("structured composer");
    };
    assert_eq!(config.placeholder, "Say something");
    assert_eq!(config.tokens.placeholder, SemanticToken::Warning);
    assert_eq!(config.tokens.prompt, SemanticToken::Success);
    assert!(!config.border);
    assert!(
        parse_composer_style(&json!({"tokens": {"prompt": "made.up"}}))
            .unwrap_err()
            .to_string()
            .contains("unknown token")
    );
    let banded = parse_composer_style(&json!({
        "background": "message.userBackground",
        "padding": {"top": 1, "right": 2, "bottom": 0, "left": 3}
    }))
    .unwrap();
    let ComposerStyle::Structured(banded) = banded else {
        panic!("background/padding configure the structured composer");
    };
    assert_eq!(
        banded.background,
        Some(SemanticToken::MessageUserBackground)
    );
    assert_eq!(banded.padding, Padding::new(1, 2, 0, 3));
    let spaced = parse_composer_style(&json!({"gap_above": 1})).unwrap();
    let ComposerStyle::Structured(spaced) = spaced else {
        panic!("gap_above configures the structured composer");
    };
    assert_eq!(spaced.gap_above, 1);
    assert!(
        parse_composer_style(&json!({"gap_above": -1}))
            .unwrap_err()
            .to_string()
            .contains("non-negative integer")
    );
    let unbanded = parse_composer_style(&json!({"background": null})).unwrap();
    let ComposerStyle::Structured(unbanded) = unbanded else {
        panic!("explicit null background stays structured");
    };
    assert_eq!(unbanded.background, None);
    assert!(
        parse_composer_style(&json!({"background": "made.up"}))
            .unwrap_err()
            .to_string()
            .contains("unknown token")
    );
    assert!(
        parse_composer_style(&json!({"padding": {"left": -1}}))
            .unwrap_err()
            .to_string()
            .contains("non-negative integer")
    );
    assert!(
        parse_composer_style(&json!({"padding": 2}))
            .unwrap_err()
            .to_string()
            .contains("must be an object")
    );
    let picker = parse_picker_style(&json!({
        "title": "Models",
        "markers": {"selected": ">"},
        "tokens": {"highlight": "warning"}
    }))
    .unwrap();
    let PickerStyle::Structured(config) = picker else {
        panic!("structured picker");
    };
    assert_eq!(config.title, "Models");
    assert_eq!(config.marker_selected, ">");
    assert_eq!(config.tokens.highlight, SemanticToken::Warning);
    assert!(
        parse_picker_style(&json!({"tokens": {"hint": "not-a-token"}}))
            .unwrap_err()
            .to_string()
            .contains("unknown token")
    );
}

#[test]
fn picker_groups_highlights_marks_state_and_preserves_selection_across_updates() {
    let gpt4 = model("openai", "Alpha", "gpt-4", true);
    let gpt4o = model("openai", "Alpha", "gpt-4o", false);
    let claude = model("anthropic", "Beta", "claude-3", true);
    let mut first = overview(vec![gpt4.clone(), gpt4o.clone(), claude.clone()]);
    first.current_model = Some(gpt4.key.clone());
    first.default_model = Some(gpt4.key.clone());
    let mut picker = ModelPicker::new(first, "gpt".to_string());
    assert_eq!(picker.selected_key(), Some(gpt4.key.clone()));

    let presentation = PickerPresentation::default();
    let frame = picker.styled_frame(100, 10, &presentation);
    assert_widths(&frame.lines(), 100);
    let rows: Vec<String> = frame.rows.iter().map(StyledLine::plain_text).collect();
    assert!(
        rows.iter().any(|row| row.contains("openai · Alpha")),
        "{rows:?}"
    );
    assert!(!rows.iter().any(|row| row.contains("claude")), "{rows:?}");
    assert!(rows[1].starts_with('▌'), "{rows:?}");
    assert!(rows[1].contains("● current"), "{rows:?}");
    assert!(rows[1].contains("★ default"), "{rows:?}");
    assert!(rows[2].contains("⊘ unavailable"), "{rows:?}");

    picker.move_selection(1);
    assert_eq!(picker.selected_key(), Some(gpt4o.key.clone()));
    let frame = picker.styled_frame(100, 10, &presentation);
    let unavailable_line = &frame.rows[2];
    let row_text = unavailable_line.plain_text();
    assert!(row_text.starts_with('▌'), "{row_text}");
    assert!(
        unavailable_line.spans.iter().any(|span| {
            span.text.eq_ignore_ascii_case("gpt")
                && span.token == Token::new("accent")
                && span.attributes.bold
                && span.attributes.underline
        }),
        "matching query is highlighted: {:?}",
        unavailable_line.spans
    );
    assert!(frame.hint.plain_text().contains("Esc close"));

    // Empty configured and filtered catalogs remain explicit.
    let empty = ModelPicker::new(overview(Vec::new()), String::new());
    let empty_frame = empty.styled_frame(80, 6, &presentation);
    assert!(
        empty_frame.rows[0]
            .plain_text()
            .contains("no models configured — use /login to connect a provider")
    );
    let filtered = ModelPicker::new(overview(vec![claude.clone()]), "none-match".to_string());
    let filtered_frame = filtered.styled_frame(80, 6, &presentation);
    assert!(
        filtered_frame.rows[0]
            .plain_text()
            .contains("no models match this filter")
    );
}

#[test]
fn picker_omits_redundant_state_and_connection_but_keeps_distinct_connections_searchable() {
    let local = ModelEntry {
        key: ModelKey::new("local", Some("work".to_string()), "test-model".to_string()),
        provider: "local".to_string(),
        account_label: Some("work".to_string()),
        available: true,
    };
    let remote = ModelEntry {
        key: ModelKey::new("remote", Some("ops".to_string()), "other-model".to_string()),
        provider: "remote".to_string(),
        account_label: Some("ops".to_string()),
        available: false,
    };
    let distinct = ModelEntry {
        key: ModelKey::new(
            "chatgpt",
            Some("Alpha".to_string()),
            "gpt-shared".to_string(),
        ),
        provider: "openai".to_string(),
        account_label: Some("Alpha".to_string()),
        available: true,
    };
    let mut picker = ModelPicker::new(
        ProviderOverview {
            typed: Vec::new(),
            entries: vec![local.clone(), remote, distinct.clone()],
            default_model: Some(local.key.clone()),
            preferred: vec![local.key.clone()],
            current_model: Some(local.key.clone()),
        },
        String::new(),
    );
    let presentation = PickerPresentation::default();
    let frame = picker.styled_frame(120, 12, &presentation);
    assert_widths(&frame.lines(), 120);
    let rows: Vec<String> = frame.rows.iter().map(StyledLine::plain_text).collect();
    let local_row = rows
        .iter()
        .find(|row| row.contains("test-model"))
        .expect("local row");
    assert!(local_row.contains("test-model — local · work [available]"));
    assert!(!local_row.contains("local · local"), "{local_row:?}");
    assert!(local_row.contains("● current"), "{local_row:?}");
    assert!(local_row.contains("★ default"), "{local_row:?}");

    let unavailable_row = rows
        .iter()
        .find(|row| row.contains("other-model"))
        .expect("remote row");
    assert!(
        unavailable_row.contains("other-model — remote · ops ⊘ unavailable"),
        "{unavailable_row:?}"
    );
    assert!(
        !unavailable_row.contains("[unavailable]"),
        "{unavailable_row:?}"
    );
    assert_eq!(unavailable_row.matches("unavailable").count(), 1);

    let distinct_row = rows
        .iter()
        .find(|row| row.contains("gpt-shared"))
        .expect("distinct connection row");
    assert!(
        distinct_row.contains("gpt-shared — openai · Alpha · chatgpt [available]"),
        "{distinct_row:?}"
    );

    let legacy = picker.lines(120, 6);
    assert!(
        legacy
            .iter()
            .any(|row| row.contains("test-model") && !row.contains("local · local"))
    );
    assert!(legacy.iter().any(|row| row.contains("other-model")
        && row.contains("(unavailable)")
        && !row.contains("[unavailable]")));

    picker.set_query("chatgpt".to_string());
    assert_eq!(picker.selected_key().as_ref(), Some(&distinct.key));
    let filtered = picker.styled_frame(120, 12, &presentation);
    assert_eq!(filtered.rows.len(), 2, "group header plus matching row");
    assert!(
        filtered.rows.iter().any(|row| {
            row.plain_text()
                .contains("gpt-shared — openai · Alpha · chatgpt [available]")
        }),
        "{filtered:?}"
    );
}

#[test]
fn picker_scrolls_bounded_rows_and_masked_input_hides_secret_with_visible_cursor() {
    let entries: Vec<ModelEntry> = (0..9)
        .map(|index| model("openai", "Alpha", &format!("row-{index}"), index != 8))
        .collect();
    let mut picker = ModelPicker::new(overview(entries), "row".to_string());
    picker.select_last();
    let presentation = PickerPresentation::default();
    let PickerFrame {
        rows,
        selected_row,
        total_rows,
        scroll,
        ..
    } = picker.styled_frame(24, 6, &presentation);
    assert_eq!(rows.len(), 3, "bounded to height minus title/query/hint");
    assert_widths(&rows, 24);
    assert!(total_rows > rows.len());
    assert!(scroll > 0);
    let selected_row = selected_row.expect("selection visible");
    assert!(selected_row < rows.len());
    assert!(rows[selected_row].plain_text().contains("row-8"));

    let mut masked = MaskedPrompt::new("API key".to_string());
    masked.push("super-secret-value");
    assert_eq!(masked.mask_len(), "super-secret-value".chars().count());
    let frame = masked_prompt_frame(&masked, 12, 2);
    assert_eq!(frame.lines.len(), 2);
    assert_widths(&frame.lines, 12);
    let text = caret::with_caret(&frame.lines).swap_remove(0);
    assert!(text.ends_with("•‸ "), "{text:?}");
    assert!(!text.contains("super-secret"), "{text:?}");
    assert!(text.contains('•'), "{text:?}");
    let column = frame.cursor.expect("masked cursor").1;
    assert_eq!(column, 11);
    assert_eq!(display_width(&text[..text.len() - "‸ ".len()]), column);

    let narrow = masked_prompt_frame(&masked, 6, 1);
    let narrow_text = narrow.lines[0].plain_text();
    assert_eq!(display_width(&narrow_text), 6);
    let narrow_text = caret::with_caret(&narrow.lines).swap_remove(0);
    assert!(narrow_text.ends_with("‸ "), "{narrow_text:?}");
    assert!(!format!("{masked:?}").contains("super-secret"));
}

#[test]
fn status_footer_formats_known_fields_and_omits_unknown_or_inactive_ones() {
    let presentation = StatusPresentation::default();
    let display = StatusDisplay {
        cwd: Some("/work/mote".to_string()),
        branch: Some("main".to_string()),
        provider: Some("openai".to_string()),
        model: Some("gpt-5".to_string()),
        context_window: Some(200_000),
        context_used: Some(50_000),
        context_unknown: None,
        active: true,
        phase: "running".to_string(),
        elapsed_millis: 62_300,
        queued_count: 2,
        effort: Default::default(),
    };
    let wide = render_status_frame(&presentation, &display, 140);
    assert_eq!(wide.len(), 1);
    let text = wide[0].plain_text();
    for expected in [
        "/work/mote",
        "on main",
        "openai",
        "gpt-5",
        "25% context",
        "1m 02s",
        "2 queued",
    ] {
        assert!(text.contains(expected), "missing {expected:?}: {text:?}");
    }
    assert!(
        !text.contains("None") && !text.contains("unknown"),
        "{text:?}"
    );

    // One row: the left side is cut first and the right side keeps its width.
    let narrow = render_status_frame(&presentation, &display, 24);
    assert_eq!(narrow.len(), 1, "stays one row, left side cut first");
    assert_widths(&narrow, 24);
    assert!(
        narrow[0].plain_text().contains("openai"),
        "right side kept: {:?}",
        narrow[0].plain_text()
    );

    let idle = StatusDisplay {
        active: false,
        ..display.clone()
    };
    let idle_text = render_status_frame(&presentation, &idle, 140)[0].plain_text();
    assert!(!idle_text.contains("1m 02s"), "{idle_text:?}");
    assert!(idle_text.contains("2 queued"), "{idle_text:?}");
    assert!(idle_text.contains("/work/mote"));

    let known_window = render_status_frame(
        &presentation,
        &StatusDisplay {
            cwd: None,
            branch: None,
            provider: None,
            model: None,
            context_window: Some(128_500),
            ..StatusDisplay::default()
        },
        80,
    );
    assert_eq!(known_window.len(), 1);
    assert!(known_window[0].plain_text().contains("128.5k window"));
    let unknown = render_status_frame(&presentation, &StatusDisplay::default(), 80);
    assert!(unknown.is_empty());
    let known_used = render_status_frame(
        &presentation,
        &StatusDisplay {
            context_used: Some(12_500),
            context_unknown: None,
            ..StatusDisplay::default()
        },
        80,
    );
    assert!(known_used[0].plain_text().contains("12.5k used"));

    assert!(
        StatusPresentation::from_json(&json!({"left": [{"field": "bogus"}]}))
            .unwrap_err()
            .to_string()
            .contains("bogus")
    );
    assert!(
        StatusPresentation::from_json(&json!({"tokens": {"cwd": "not.a.token"}}))
            .unwrap_err()
            .to_string()
            .contains("unknown token")
    );
}

/// With no UI plugin loaded the native look draws no footer, even with
/// appearance data present. a look plugin supplies one.
#[tokio::test]
async fn native_look_draws_no_footer_without_a_ui_plugin() {
    let specs = BundledSources::embedded_only().specs_for(&[] as &[&str]);
    let loaded = Arc::new(
        host::load_with_home(None, specs, None)
            .await
            .expect("bare host fixture load"),
    );
    let mut core = active_core();
    let mut bridge = UiBridge::new();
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
    bridge.sync_host(Some(loaded), &mut core);
    assert!(bridge.refresh(&mut core).await);
    assert!(
        bridge.footer_rows().is_empty(),
        "no footer without a status hook"
    );
}

#[tokio::test]
async fn core_resize_preserves_draft_cursor_selection_and_both_picker_states() {
    let mut core = TerminalCore::new(40, 12);
    core.on_input(InputEvent::Paste("one\ntwo wide 你好".to_string()));
    core.composer_mut().set_selection(2, 5);
    let before = (
        core.draft().to_string(),
        core.composer().cursor(),
        core.composer().selection(),
    );

    core.open_theme_picker(
        vec!["default-dark".to_string(), "terminal".to_string()],
        "default-dark",
    );
    core.on_input(InputEvent::Char('t'));
    core.on_input(InputEvent::Char('e'));
    assert_eq!(
        core.theme_picker().map(|picker| picker.query().to_string()),
        Some("te".to_string())
    );
    core.on_input(InputEvent::Resize {
        width: 72,
        height: 20,
    });
    assert_eq!(
        core.theme_picker().map(|picker| picker.query().to_string()),
        Some("te".to_string()),
        "theme query survives resize"
    );
    core.on_input(InputEvent::Escape);
    assert!(core.theme_picker().is_none());

    let picker_overview = overview(vec![
        model("openai", "Alpha", "gpt-4", true),
        model("openai", "Alpha", "gpt-4o", true),
    ]);
    core.on_provider_overview(Ok(picker_overview), Some("gpt".to_string()));
    core.on_input(InputEvent::Down);
    let selected = core.provider_picker().and_then(ModelPicker::selected_key);
    assert!(selected.is_some());
    core.on_input(InputEvent::Resize {
        width: 60,
        height: 18,
    });
    assert_eq!(
        core.provider_picker().and_then(ModelPicker::selected_key),
        selected,
        "model highlight survives resize"
    );
    assert_eq!(
        core.provider_picker()
            .map(|picker| picker.query().to_string()),
        Some("gpt".to_string())
    );
    // The picker owns keys while open, so the underlying draft is untouched.
    assert_eq!(
        (
            core.draft().to_string(),
            core.composer().cursor(),
            core.composer().selection(),
        ),
        before
    );
    core.on_input(InputEvent::Escape);
    assert!(core.provider_picker().is_none());
}

#[tokio::test]
async fn masked_login_secret_never_reaches_draft_or_frame_and_survives_resize() {
    let mut runtime_core = TerminalCore::new(40, 10);
    runtime_core.on_provider_login(Ok(ProviderActionReply::Secret {
        prompt: "API key".to_string(),
    }));
    runtime_core.on_input(InputEvent::Paste("sk-secret-value".to_string()));
    runtime_core.on_input(InputEvent::Resize {
        width: 64,
        height: 16,
    });
    assert_eq!(
        runtime_core.masked_prompt().map(|prompt| prompt.mask_len()),
        Some("sk-secret-value".chars().count())
    );
    assert_eq!(runtime_core.draft(), "");
    let frame = runtime_core
        .live_frame()
        .into_iter()
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!frame.contains("sk-secret"), "{frame}");
    assert!(frame.contains('•'), "{frame}");
    assert!(!format!("{:?}", runtime_core.masked_prompt()).contains("sk-secret"));
}

#[test]
fn active_turn_native_look_draws_no_activity_row() {
    let mut core = TerminalCore::new(40, 8);
    let idle = core.live_frame();
    let _ = core.on_live(mote::contracts::LiveEvent::Preview {
        turn: 7,
        step: 1,
        attempt: 1,
        preview: mote::contracts::Preview::Text("partial".to_string()).into(),
    });
    let active = core.live_frame().join("\n");
    assert!(!active.contains("working"), "{active}");
    assert!(!active.contains("esc to interrupt"), "{active}");
    let _ = core.on_live(mote::contracts::LiveEvent::Interrupted {
        turn: 7,
        through: 0,
        undelivered: None,
    });
    let interrupted = core.live_frame();
    assert!(
        !interrupted.join("\n").contains("working"),
        "{interrupted:?}"
    );
    assert!(idle.iter().all(|line| !line.contains("working")));
}

#[test]
fn suggestions_line_up_and_can_go_under_the_composer() {
    let mut composer = Composer::new();
    let suggestions = vec![
        Suggestion::new("/model", "test").with_detail("choose one"),
        Suggestion::new("/models", "test").with_detail("list them"),
        Suggestion::new("a label that is wider than half of the row", "test"),
    ];
    composer.set_suggestions(suggestions, true);
    let value = json!({
        "background": "message.userBackground",
        "menu_below": true, "menu_selected": "", "menu_unselected": "",
        "tokens": { "menu_selected_label": "accent", "menu_selected_detail": "warning" },
    });
    let ComposerStyle::Structured(look) = parse_composer_style(&value).unwrap() else {
        panic!("structured");
    };
    let frame = composer.styled_frame(50, 12, &look);
    let lines = frame.lines();
    let menu = &lines[lines.len() - 3..];
    let text: Vec<String> = menu.iter().map(StyledLine::plain_text).collect();
    assert_eq!(text[..2], ["/model   choose one", "/models  list them"]);
    assert_eq!(frame.menu_rows, menu, "the border comes first");
    assert!(menu.iter().all(|line| line.background.is_none()));
    let tokens = |row: usize| -> Vec<&str> {
        menu[row]
            .spans
            .iter()
            .map(|span| span.token.as_str())
            .collect()
    };
    assert_eq!(tokens(0), ["accent", "warning"]);
    assert_eq!(tokens(1), ["text.primary", "text.muted"]);
}

/// A composer with a painted row over and under its text, at sizes too small
/// for all of it, and with a menu open inside the band.
#[test]
fn a_banded_composer_keeps_its_band_menu_and_cursor_at_small_sizes() {
    let style = json!({
        "prompt": "",
        "border": false,
        "gap_above": 1,
        "background": "message.userBackground",
        "padding": {"top": 1, "right": 1, "bottom": 1, "left": 1},
        "tokens": {"menu_selected_label": "accent"},
    });
    let ComposerStyle::Structured(presentation) = parse_composer_style(&style).unwrap() else {
        panic!("the style is structured");
    };
    let band = Some(Token::new("message.userBackground"));

    let mut composer = Composer::new();
    let frame = composer.styled_frame(24, 8, &presentation);
    assert_eq!(frame.padding_top.len(), 1);
    assert_eq!(frame.padding_bottom.len(), 1);
    assert!(frame.border_top.is_none() && frame.border_bottom.is_none());
    assert_eq!(frame.lines().len(), 3, "a painted row around one draft row");
    assert_eq!(
        caret::with_caret(&frame.content_rows),
        ["‸Write a message…"]
    );
    for span in &frame.content_rows[0].spans {
        assert_eq!(span.token, Token::new("composer.placeholder"), "{span:?}");
    }
    for line in frame.lines() {
        assert_eq!(line.background, band);
        assert_eq!(line.padding, Padding::new(0, 1, 0, 1));
    }
    let cursor = frame.cursor.unwrap();
    assert_eq!((cursor.row, cursor.column), (0, 1));

    for (width, height) in [(8, 2), (4, 1), (1, 1)] {
        let frame = composer.styled_frame(width, height, &presentation);
        assert!(frame.lines().len() <= height, "{width}x{height}: {frame:?}");
        assert!(!frame.content_rows.is_empty());
        assert_eq!(caret::shape(&frame.content_rows), Some("default"));
        for line in frame.lines() {
            assert_eq!(line.background, band);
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
        assert_eq!(line.background, band);
        assert_eq!(line.padding, Padding::new(0, 1, 0, 1));
    }
    let spans = frame.menu_rows.iter().flat_map(|line| &line.spans);
    assert!(
        spans
            .into_iter()
            .any(|span| span.token == Token::new("accent")),
        "the marker of the selected row keeps its token inside the band"
    );
}

/// In four rows, the picker keeps its query and its highlight, and the footer
/// its place. The hint and the live rows yield.
#[tokio::test]
async fn a_crowded_narrow_picker_keeps_query_and_highlight_over_live_and_hint() {
    let mut specs = BundledSources::embedded_only().specs_for(&["bundled.theme.default-dark"]);
    specs.push((
        "me.footer".into(),
        "return { setup = function() mote.ui.register_status(function(ctx) return ctx.cwd end) end }"
            .into(),
    ));
    let loaded = Arc::new(host::load_with_home(None, specs, None).await.unwrap());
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
            chips: Vec::new(),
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
    let text: Vec<String> = frame.iter().map(StyledLine::plain_text).collect();
    let text = text.join("\n");
    assert!(frame.len() <= 4, "{text}");
    assert!(text.contains("models>"), "{text}");
    assert!(text.contains("gpt-4o"), "{text}");
    assert!(text.contains("/work/mote"), "{text}");
    assert!(!text.contains("Esc close"), "the hint yields: {text}");
    assert!(!text.contains("working"), "live rows yield: {text}");
}
