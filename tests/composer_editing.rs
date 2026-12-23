//! Offline composer editing semantics: paste normalization, grapheme
//! boundaries, line-local Home/End, wrapped vertical movement and
//! bounded draft/menu indicators.

use mote::commands::{CommandDefinition, CommandTarget};
use mote::extensions::host::{self, Loaded};
use mote::terminal::StyledLine;
use mote::terminal::frontend::composer::{
    Composer, ComposerPresentation, DefaultAction, KeyStroke, MenuAction, RouteContext,
    RouteOutcome, Suggestion,
};

async fn empty_host() -> Loaded {
    host::load_with_home(None, Vec::new(), None)
        .await
        .expect("empty fixture host loads")
}

fn def(name: &str, completions: &[&str]) -> CommandDefinition {
    CommandDefinition {
        name: name.to_string(),
        description: format!("{name} description"),
        target: CommandTarget::Frontend,
        owner: "test".to_string(),
        required_args: 0,
        completions: completions.iter().map(|value| value.to_string()).collect(),
        builtin: false,
    }
}

fn rendered_rows(rows: &[StyledLine]) -> Vec<String> {
    rows.iter().map(StyledLine::plain_text).collect()
}

#[tokio::test]
async fn paste_normalizes_line_endings_without_submitting() {
    let loaded = empty_host().await;
    let mut composer = Composer::new();
    let ctx = RouteContext::composer();
    let paste = KeyStroke::named("paste", Some("one\r\ntwo\rthree".to_string()));
    assert_eq!(
        composer.route_key(&loaded, &paste, &ctx).await,
        RouteOutcome::DefaultEdited
    );
    assert_eq!(composer.draft(), "one\ntwo\nthree");
    assert_eq!(
        composer.apply_default_key(&KeyStroke::named(
            "paste",
            Some("four\r\nfive\rsix".to_string())
        )),
        DefaultAction::Edited
    );
    assert_eq!(composer.draft(), "one\ntwo\nthreefour\nfive\nsix");
}

#[test]
fn grapheme_boundaries_drive_editing_keys() {
    let mut composer = Composer::new();
    composer.load_draft("a👍🏽b", 4);
    composer.apply_default_key(&KeyStroke::named("left", None));
    assert_eq!(composer.cursor(), 3);
    composer.apply_default_key(&KeyStroke::named("left", None));
    assert_eq!(composer.cursor(), 1);
    composer.apply_default_key(&KeyStroke::named("right", None));
    assert_eq!(composer.cursor(), 3);

    composer.load_draft("a👍🏽b", 1);
    composer.apply_default_key(&KeyStroke::named("delete", None));
    assert_eq!(composer.draft(), "ab");
    assert_eq!(composer.cursor(), 1);

    composer.load_draft("a👍🏽b", 3);
    composer.apply_default_key(&KeyStroke::named("backspace", None));
    assert_eq!(composer.draft(), "ab");
    assert_eq!(composer.cursor(), 1);

    composer.load_draft("ae\u{301}b", 3);
    composer.apply_default_key(&KeyStroke::named("backspace", None));
    assert_eq!(composer.draft(), "ab");
    assert_eq!(composer.cursor(), 1);
}

#[test]
fn home_and_end_stay_on_the_current_logical_line() {
    let mut composer = Composer::new();
    let draft = "alpha beta\ngamma delta";
    // Place the cursor inside "gamma" (after "gm").
    composer.load_draft(draft, 13);
    composer.apply_default_key(&KeyStroke::named("home", None));
    assert_eq!(composer.cursor(), 11);
    composer.apply_default_key(&KeyStroke::named("end", None));
    assert_eq!(composer.cursor(), draft.chars().count());

    composer.load_draft(draft, 3);
    composer.apply_default_key(&KeyStroke::named("home", None));
    assert_eq!(composer.cursor(), 0);
    composer.apply_default_key(&KeyStroke::named("end", None));
    assert_eq!(composer.cursor(), 10);
}

#[test]
fn vertical_movement_wraps_and_keeps_preferred_column() {
    let mut composer = Composer::new();
    let mut presentation = ComposerPresentation::default();
    presentation.border = false;
    presentation.prompt.clear();
    composer.load_draft("abcdefgh", 7);
    let frame = composer.styled_frame(6, 8, &presentation);
    assert_eq!(frame.total_rows, 2);
    assert_eq!(
        composer.apply_default_key(&KeyStroke::named("up", None)),
        DefaultAction::Edited
    );
    assert_eq!(composer.cursor(), 1);
    assert_eq!(
        composer.apply_default_key(&KeyStroke::named("down", None)),
        DefaultAction::Edited
    );
    assert_eq!(composer.cursor(), 7);

    // A width change is used by the next vertical move without stale layout.
    composer.styled_frame(2, 8, &presentation);
    composer.load_draft("abcdefgh", 7);
    assert_eq!(
        composer.apply_default_key(&KeyStroke::named("up", None)),
        DefaultAction::Edited
    );
    assert_eq!(composer.cursor(), 5);
    composer.load_draft("abc\ndef", 2);
    composer.styled_frame(8, 8, &presentation);
    assert_eq!(
        composer.apply_default_key(&KeyStroke::named("down", None)),
        DefaultAction::Edited
    );
    assert_eq!(composer.cursor(), 6);
}

#[test]
fn exact_width_caret_moves_up_and_back_down() {
    let mut presentation = ComposerPresentation::default();
    presentation.border = false;
    presentation.prompt.clear();
    let mut composer = Composer::new();
    composer.load_draft("abcd", 4);
    let frame = composer.styled_frame(4, 8, &presentation);
    assert_eq!(frame.total_rows, 2);
    assert_eq!(frame.cursor.expect("cursor").row, 1);
    assert_eq!(
        composer.apply_default_key(&KeyStroke::named("up", None)),
        DefaultAction::Edited
    );
    assert_eq!(composer.cursor(), 0);
    assert_eq!(
        composer.apply_default_key(&KeyStroke::named("down", None)),
        DefaultAction::Edited
    );
    assert_eq!(composer.cursor(), 4);
}

#[test]
fn vertical_movement_avoids_offsets_shared_with_the_next_wrapped_row() {
    let mut presentation = ComposerPresentation::default();
    presentation.border = false;
    presentation.prompt.clear();
    let mut composer = Composer::new();
    composer.load_draft("abcdefgh", 7);
    composer.styled_frame(5, 8, &presentation);
    assert_eq!(
        composer.apply_default_key(&KeyStroke::named("up", None)),
        DefaultAction::Edited
    );
    assert_eq!(composer.cursor(), 2);
    composer.styled_frame(4, 8, &presentation);
    assert_eq!(
        composer.apply_default_key(&KeyStroke::named("up", None)),
        DefaultAction::Edited
    );
    assert_eq!(composer.cursor(), 2);
}

#[test]
fn tabs_expand_to_four_column_stops_and_preserve_the_raw_draft() {
    let mut presentation = ComposerPresentation::default();
    presentation.border = false;
    presentation.prompt.clear();
    let mut composer = Composer::new();
    composer.load_draft("\tx\ty", 4);
    let frame = composer.styled_frame(20, 8, &presentation);
    let row = frame.content_rows[0].plain_text();
    assert_eq!(row, "    x   y▌");
    assert_eq!(composer.draft(), "\tx\ty");
    assert_eq!(composer.cursor(), 4);
}

#[test]
fn bounded_draft_and_menu_show_hidden_row_indicators() {
    let mut presentation = ComposerPresentation::default();
    presentation.border = false;
    presentation.prompt.clear();
    presentation.max_rows = 5;
    presentation.menu_rows = 5;

    let mut composer = Composer::new();
    let draft = "l1\nl2\nl3\nl4\nl5\nl6\nl7\nl8";
    composer.load_draft(draft, draft.chars().count());
    let frame = composer.styled_frame(30, 15, &presentation);
    let rows = rendered_rows(&frame.content_rows);
    assert!(
        rows.iter().any(|row| row.contains("↑ 4 more draft lines")),
        "{rows:?}"
    );
    assert!(rows.iter().any(|row| row.contains("l8")), "{rows:?}");
    assert_eq!(frame.content_rows.len(), 5);

    composer.set_cursor(0);
    let frame = composer.styled_frame(30, 15, &presentation);
    let rows = rendered_rows(&frame.content_rows);
    assert!(
        rows.iter().any(|row| row.contains("↓ 4 more draft lines")),
        "{rows:?}"
    );
    assert!(rows.iter().any(|row| row.contains("l1")), "{rows:?}");

    let suggestions = (0..8)
        .map(|index| Suggestion::new(format!("item-{index}"), "test"))
        .collect();
    composer.set_suggestions(suggestions, true);
    for _ in 0..7 {
        composer.menu_next();
    }
    let frame = composer.styled_frame(30, 15, &presentation);
    let menu = rendered_rows(&frame.menu_rows);
    assert!(
        menu.iter().any(|row| row.contains("↑ 4 more suggestions")),
        "{menu:?}"
    );
    assert!(menu.iter().any(|row| row.contains("item-7")), "{menu:?}");
    assert_eq!(frame.menu_rows.len(), 5);

    composer.menu_next();
    let frame = composer.styled_frame(30, 15, &presentation);
    let menu = rendered_rows(&frame.menu_rows);
    assert!(
        menu.iter().any(|row| row.contains("↓ 4 more suggestions")),
        "{menu:?}"
    );
    assert!(menu.iter().any(|row| row.contains("item-0")), "{menu:?}");
}

#[tokio::test]
async fn enter_submits_exact_known_command_but_honors_selected_suggestion() {
    let loaded = empty_host().await;
    let ctx = RouteContext::composer();
    let mut composer = Composer::new();
    let enter = KeyStroke::named("enter", None);
    composer.load_draft("/model", 6);
    composer.set_suggestions(
        vec![
            Suggestion::new("model", "command:model").with_insert("/model"),
            Suggestion::new("models", "command:models").with_insert("/models"),
        ],
        true,
    );
    assert_eq!(
        composer
            .route_key(&loaded, &KeyStroke::named("down", None), &ctx)
            .await,
        RouteOutcome::MenuHandled(MenuAction::Next)
    );
    let out = composer.route_key(&loaded, &enter, &ctx).await;
    assert_eq!(out, RouteOutcome::MenuHandled(MenuAction::Accept));
    assert_eq!(composer.draft(), "/models");
    assert!(!composer.menu().open);

    composer.load_draft("/help", 5);
    composer.set_suggestions(
        vec![Suggestion::new("help", "command:help").with_insert("/help")],
        true,
    );
    assert_eq!(
        composer.route_key(&loaded, &enter, &ctx).await,
        RouteOutcome::Submit
    );
    assert_eq!(composer.draft(), "/help");
    assert!(!composer.menu().open);
}

#[tokio::test]
async fn enter_accepts_an_active_argument_completion_instead_of_submitting() {
    let loaded = empty_host().await;
    let defs = vec![
        def("model", &[]),
        def("models", &[]),
        def("deploy", &["staging", "prod"]),
    ];
    let enter = KeyStroke::named("enter", None);
    let ctx = RouteContext::composer();

    let mut composer = Composer::new();
    composer.load_draft("/model", 6);
    composer.refresh_suggestions_for(&loaded, Some(&defs)).await;
    composer
        .route_key(&loaded, &KeyStroke::named("down", None), &ctx)
        .await;
    assert_eq!(composer.menu().selected_label().as_deref(), Some("models"));
    assert_eq!(
        composer.route_key(&loaded, &enter, &ctx).await,
        RouteOutcome::MenuHandled(MenuAction::Accept)
    );
    assert_eq!(composer.draft(), "/models");

    composer.load_draft("/deploy st", 10);
    composer.refresh_suggestions_for(&loaded, Some(&defs)).await;
    assert_eq!(composer.menu().selected_label().as_deref(), Some("staging"));
    assert_eq!(
        composer.route_key(&loaded, &enter, &ctx).await,
        RouteOutcome::MenuHandled(MenuAction::Accept)
    );
    assert_eq!(composer.draft(), "/deploy staging");
    assert!(!composer.menu().open);
}
