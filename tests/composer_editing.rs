//! Offline composer editing semantics: paste normalization, grapheme
//! boundaries, line-local Home/End, wrapped vertical movement and
//! bounded draft/menu indicators.

use mote::commands::{CommandDefinition, CommandTarget};
use mote::extensions::host::{self, Loaded};
use mote::terminal::frontend::composer::{
    Composer, ComposerPresentation, DefaultAction, KeyStroke, MenuAction, RouteContext,
    RouteOutcome, Suggestion,
};
use mote::terminal::{InputEvent, StyledLine, TerminalCore};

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

fn press(composer: &mut Composer, key: &str) -> DefaultAction {
    composer.apply_default_key(&KeyStroke::named(key, None))
}

fn at(draft: &str, cursor: usize) -> Composer {
    let mut composer = Composer::new();
    composer.load_draft(draft, cursor);
    composer
}

#[test]
fn backslash_enter_continues_the_line_in_one_undo_step() {
    // Draft, cursor and the draft and cursor after Enter.
    for (draft, cursor, after, cursor_after) in [
        ("one\\", 4, "one\n", 4),
        ("\\", 1, "\n", 1),
        // The last of an odd run is unescaped.
        ("one\\\\\\", 6, "one\\\\\n", 6),
        // Mid-line, only the backslash before the cursor matters.
        ("one\\two", 4, "one\ntwo", 4),
        ("/steer go\\", 10, "/steer go\n", 10),
    ] {
        let mut composer = at(draft, cursor);
        assert_eq!(press(&mut composer, "enter"), DefaultAction::Edited);
        assert_eq!(composer.draft(), after, "{draft}");
        assert_eq!(composer.cursor(), cursor_after, "{draft}");
        press(&mut composer, "ctrl+-");
        assert_eq!(composer.draft(), draft);
        assert_eq!(composer.cursor(), cursor);
        assert!(!composer.undo(), "{draft}: more than one undo step");
    }
}

#[test]
fn enter_submits_unless_an_unescaped_backslash_is_before_the_cursor() {
    for (draft, cursor) in [
        ("one", 3),
        ("one\\\\", 5),
        ("\\\\\\\\", 4),
        ("one\\ ", 5),
        ("one\\\n", 5),
        ("one\\two", 7),
        ("one\\", 3),
        ("\\one", 0),
    ] {
        let mut composer = at(draft, cursor);
        assert_eq!(press(&mut composer, "enter"), DefaultAction::Submit);
        assert_eq!(composer.draft(), draft);
    }
    // A selection is not a continuation, wherever its head is.
    let mut composer = at("one\\", 4);
    composer.set_selection(0, 4);
    assert_eq!(press(&mut composer, "enter"), DefaultAction::Submit);
    assert_eq!(composer.draft(), "one\\");
    // Follow-up submission is explicit.
    assert_eq!(
        press(&mut at("one\\", 4), "alt+enter"),
        DefaultAction::Submit
    );
}

#[test]
fn pasted_backslashes_and_newlines_stay_literal() {
    let mut composer = Composer::new();
    let paste = KeyStroke::named("paste", Some("make \\\n  all\\".to_string()));
    composer.apply_default_key(&paste);
    assert_eq!(composer.draft(), "make \\\n  all\\");
}

#[test]
fn shift_enter_joins_the_typing_run() {
    let mut composer = Composer::new();
    composer.apply_default_key(&KeyStroke::character('a'));
    assert_eq!(press(&mut composer, "shift+enter"), DefaultAction::Edited);
    composer.apply_default_key(&KeyStroke::character('b'));
    assert_eq!(composer.draft(), "a\nb");
    press(&mut composer, "ctrl+_");
    assert_eq!(composer.draft(), "");

    let mut composer = at("replace me", 0);
    composer.set_selection(0, 10);
    press(&mut composer, "shift+enter");
    assert_eq!(composer.draft(), "\n");
}

#[tokio::test]
async fn menu_and_selected_editor_take_enter_before_the_continuation() {
    let ctx = RouteContext::composer();
    let enter = KeyStroke::named("enter", None);
    let mut composer = at("@src\\", 5);
    composer.set_suggestions(vec![Suggestion::new("src\\lib.rs", "files")], true);
    assert_eq!(
        composer.route_key(&empty_host().await, &enter, &ctx).await,
        RouteOutcome::MenuHandled(MenuAction::Accept)
    );
    // An open menu without a selected match defers.
    let mut composer = at("@src\\", 5);
    composer.set_suggestions(vec![Suggestion::new("src\\lib.rs", "files")], false);
    assert_eq!(
        composer.route_key(&empty_host().await, &enter, &ctx).await,
        RouteOutcome::DefaultEdited
    );
    assert_eq!(composer.draft(), "@src\n");

    let source = r#"return { setup = function()
        mote.ui.register_editor(function(ctx)
            if ctx.key == "enter" then return { handled = true, submit = true } end
            return { handled = false }
        end)
    end }"#;
    let editor = host::load_with_home(None, vec![("editor".into(), source.into())], None)
        .await
        .expect("editor fixture loads");
    let mut composer = at("one\\", 4);
    assert_eq!(
        composer.route_key(&editor, &enter, &ctx).await,
        RouteOutcome::Submit
    );
    assert_eq!(composer.draft(), "one\\");
}

#[test]
fn word_and_line_keys_move_by_grapheme() {
    // `foo_1`, `.`, `bär`, a thumbs-up with a skin tone, then `two`.
    let draft = "foo_1.bär 👍🏽 two\nend";
    for (key, stops) in [
        ("alt+left", vec![17, 13, 10, 6, 5, 0, 0]),
        ("alt+right", vec![5, 6, 9, 12, 16, 20, 20]),
    ] {
        let start = if key == "alt+left" { 20 } else { 0 };
        let mut composer = at(draft, start);
        for stop in stops {
            assert_eq!(press(&mut composer, key), DefaultAction::Edited);
            assert_eq!(composer.cursor(), stop, "{key}");
        }
    }
    for (key, from, to) in [
        ("ctrl+left", 20, 17),
        ("alt+b", 20, 17),
        ("ctrl+right", 0, 5),
        ("alt+f", 0, 5),
        ("ctrl+a", 19, 17),
        ("ctrl+e", 2, 16),
        ("ctrl+b", 12, 10),
        ("ctrl+b", 0, 0),
        ("ctrl+f", 10, 12),
        ("ctrl+f", 20, 20),
        ("ctrl+home", 19, 0),
        ("ctrl+end", 2, 20),
    ] {
        let mut composer = at(draft, from);
        assert_eq!(press(&mut composer, key), DefaultAction::Edited);
        assert_eq!(composer.cursor(), to, "{key}");
        assert_eq!(composer.draft(), draft);
    }
}

#[test]
fn kill_keys_delete_words_and_lines_for_yank() {
    for (key, draft, cursor, after, killed) in [
        ("ctrl+w", "one two  ", 9, "one ", "two  "),
        // Ctrl+W stops only at whitespace; the word keys stop at punctuation.
        ("ctrl+w", "open src/main.rs", 16, "open ", "src/main.rs"),
        ("ctrl+w", "open src/main.rs", 13, "open .rs", "src/main"),
        ("ctrl+w", "a\t--x='👍🏽' ", 12, "a\t", "--x='👍🏽' "),
        ("ctrl+w", "one\n  ", 6, "one\n", "  "),
        ("alt+backspace", "a.b", 3, "a.", "b"),
        ("alt+backspace", "src/main.rs", 11, "src/main.", "rs"),
        ("ctrl+backspace", "hi 👍🏽", 5, "hi ", "👍🏽"),
        ("alt+d", "one two", 3, "one", " two"),
        ("alt+delete", "one two", 0, " two", "one"),
        ("ctrl+delete", "👍🏽 x", 0, " x", "👍🏽"),
        ("ctrl+u", "one\ntwo", 6, "one\no", "tw"),
        ("ctrl+k", "one\ntwo", 1, "o\ntwo", "ne"),
        // At a line edge every one of them joins the lines, no more.
        ("ctrl+w", "one\ntwo", 4, "onetwo", "\n"),
        ("ctrl+u", "one\ntwo", 4, "onetwo", "\n"),
        ("alt+d", "one\ntwo", 3, "onetwo", "\n"),
        ("ctrl+k", "one\ntwo", 3, "onetwo", "\n"),
    ] {
        let mut composer = at(draft, cursor);
        assert_eq!(press(&mut composer, key), DefaultAction::Edited);
        assert_eq!(composer.draft(), after, "{key}: {draft:?}");
        composer.load_draft("", 0);
        press(&mut composer, "ctrl+y");
        assert_eq!(composer.draft(), killed, "{key}: {draft:?}");
    }
    // Deleting nothing keeps the last kill; a selection wins over motion.
    let mut composer = at("one two", 7);
    composer.set_selection(0, 3);
    press(&mut composer, "ctrl+w");
    assert_eq!(composer.draft(), " two");
    press(&mut composer, "ctrl+u");
    press(&mut composer, "ctrl+y");
    assert_eq!(composer.draft(), "one two");
    press(&mut composer, "ctrl+-");
    assert_eq!(composer.draft(), " two");
    press(&mut composer, "ctrl+7");
    assert_eq!(composer.draft(), "one two");
}

#[test]
fn redo_reapplies_each_undone_kill_and_yank() {
    let states = ["go src/a.rs now", "go src/a.rs ", "go ", "go src/a.rs "];
    let mut composer = at(states[0], 15);
    for (key, state) in ["ctrl+w", "ctrl+w", "ctrl+y"].iter().zip(&states[1..]) {
        press(&mut composer, key);
        assert_eq!(composer.draft(), *state, "{key}");
    }
    for state in states[..3].iter().rev() {
        press(&mut composer, "ctrl+-");
        assert_eq!(composer.draft(), *state);
    }
    // Every name the undo chord with Alt can arrive under.
    let names = ["alt+-", "alt+_", "alt+shift+_"];
    for (key, state) in names.iter().zip(&states[1..]) {
        assert_eq!(press(&mut composer, key), DefaultAction::Edited);
        assert_eq!(composer.draft(), *state, "{key}");
    }
    // Nothing left to redo, and a new edit discards what was undone.
    press(&mut composer, "alt+-");
    assert_eq!(composer.draft(), states[3]);
    press(&mut composer, "ctrl+-");
    composer.apply_default_key(&KeyStroke::character('x'));
    press(&mut composer, "alt+-");
    assert_eq!(composer.draft(), "go x");
}

#[tokio::test]
async fn editors_and_global_actions_take_editing_keys_before_the_defaults() {
    let keys = [
        "ctrl+b",
        "ctrl+f",
        "ctrl+home",
        "ctrl+end",
        "ctrl+w",
        "alt+-",
    ];
    let shortcuts: String = keys
        .iter()
        .map(|key| {
            format!(
                "mote.ui.register_action('{key}', function() end, \
                 {{ scope = 'global', shortcut = '{key}' }})\n"
            )
        })
        .collect();
    let action = format!("return {{ setup = function()\n{shortcuts}end }}");
    let editor = r#"return { setup = function()
        mote.ui.register_editor(function(ctx)
            return { ops = { { op = "insert", text = "[" .. ctx.key .. "]" } } }
        end)
    end }"#;
    let load = async |plugins: &[&str]| {
        let plugins = plugins.iter().enumerate();
        let plugins = plugins.map(|(at, source)| (format!("plugin{at}"), source.to_string()));
        host::load_with_home(None, plugins.collect(), None)
            .await
            .expect("fixture loads")
    };
    let actions = load(&[&action]).await;
    let both = load(&[&action, editor]).await;
    for key in keys {
        let ctx = RouteContext::composer();
        let stroke = KeyStroke::named(key, None);
        let mut composer = at("a/b c", 3);
        let RouteOutcome::ViewAction(taken) = composer.route_key(&actions, &stroke, &ctx).await
        else {
            panic!("{key} did not reach its action");
        };
        assert_eq!(taken.action_name, key);
        assert_eq!((composer.draft(), composer.cursor()), ("a/b c", 3), "{key}");

        composer.route_key(&both, &stroke, &ctx).await;
        assert_eq!(composer.draft(), format!("a/b[{key}] c"));
    }
}

#[test]
fn editing_keys_work_without_an_extension_host() {
    let mut core = TerminalCore::new(80, 24);
    core.on_input(InputEvent::Paste("open src/main.rs".into()));
    for (key, typed, draft) in [
        ("ctrl+w", '1', "open 1"),
        ("ctrl+b", '2', "open 21"),
        ("ctrl+home", '3', "3open 21"),
        ("ctrl+f", '4', "3o4pen 21"),
        ("ctrl+end", '5', "3o4pen 215"),
    ] {
        core.on_input(InputEvent::Key(KeyStroke::named(key, None)));
        core.on_input(InputEvent::Char(typed));
        assert_eq!(core.draft(), draft, "{key}");
    }
    core.on_input(InputEvent::Key(KeyStroke::named("ctrl+-", None)));
    assert_eq!(core.draft(), "3o4pen 21");
    core.on_input(InputEvent::Key(KeyStroke::named("alt+-", None)));
    assert_eq!(core.draft(), "3o4pen 215");
}

#[test]
fn replacing_the_draft_is_one_undo_step() {
    let mut composer = Composer::new();
    composer.apply_default_key(&KeyStroke::character('a'));
    assert!(composer.replace_draft("x\r\ny"));
    assert_eq!((composer.draft(), composer.cursor()), ("x\ny", 3));
    composer.undo();
    assert_eq!(composer.draft(), "a");
    // Nothing to undo when the text comes back unchanged.
    let depth = composer.undo_depth();
    composer.set_cursor(0);
    assert!(!composer.replace_draft("a"));
    assert_eq!((composer.cursor(), composer.undo_depth()), (1, depth));
}
