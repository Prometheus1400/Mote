//! What a selected composer editor can rely on: undo groups that survive
//! deferred keys, a menu that stays dismissed, turn, draft and row facts in
//! its input, and a presentation it controls. Offline, with small editors.

use mote::extensions::host::{self, Loaded};
use mote::terminal::StyledLine;
use mote::terminal::frontend::composer::{
    Composer, ComposerFrame, ComposerPresentation, EditorPresentation, KeyStroke, RouteContext,
    RouteOutcome,
};
use mote::terminal::frontend::styled::{Caret, Padding};
use serde_json::json;

/// `f1` begins a group and deletes the draft, `f2` ends the group, `f3`
/// undoes. `f4` shows a block and a label, `f5` resets them, `f6` fails.
/// `f7` selects 1..3 with the cursor on 2, `f8` deletes one character and
/// dismisses the menu, `f9` asks for a shape there is none of and `f10` for a
/// bar. Everything else is deferred.
const EDITOR: &str = r#"return { setup = function()
    mote.ui.register_editor(function(ctx)
        if ctx.key == "f1" then
            return { ops = { { op = "delete_range", start = 0, ["end"] = utf8.len(ctx.draft) } }, undo_group = "begin" }
        elseif ctx.key == "f2" then
            return { undo_group = "end" }
        elseif ctx.key == "f3" then
            return { ops = { { op = "undo" } } }
        elseif ctx.key == "f4" then
            return { presentation = { cursor = "block", label = "MODE" } }
        elseif ctx.key == "f5" then
            return { presentation = {} }
        elseif ctx.key == "f6" then
            error("broken editor")
        elseif ctx.key == "f7" then
            return { ops = { { op = "set_selection", anchor = 1, head = 3, cursor = 2 } } }
        elseif ctx.key == "f8" then
            return { ops = { { op = "delete_range", start = 0, ["end"] = 1 } }, menu = "dismiss" }
        elseif ctx.key == "f9" then
            return { presentation = { cursor = "beam" } }
        elseif ctx.key == "f10" then
            return { presentation = { cursor = "bar" } }
        end
        return { handled = false }
    end)
end }"#;

async fn load(source: &str) -> Loaded {
    host::load_with_home(None, vec![("editor".into(), source.into())], None)
        .await
        .expect("editor loads")
}

async fn press(composer: &mut Composer, loaded: &Loaded, keys: &[&str]) -> RouteOutcome {
    let mut last = RouteOutcome::Unhandled;
    for key in keys {
        let mut chars = key.chars();
        let stroke = match (chars.next(), chars.next()) {
            (Some(ch), None) => KeyStroke::character(ch),
            _ => KeyStroke::named(*key, None),
        };
        last = composer
            .route_key(loaded, &stroke, &RouteContext::composer())
            .await;
    }
    last
}

fn draft(text: &str, cursor: usize) -> Composer {
    let mut composer = Composer::new();
    composer.load_draft(text, cursor);
    composer
}

fn plain(border: bool, padding: usize) -> ComposerPresentation {
    ComposerPresentation {
        prompt: String::new(),
        border,
        padding: Padding::new(padding, 0, padding, 0),
        ..ComposerPresentation::default()
    }
}

fn texts(lines: &[StyledLine]) -> Vec<String> {
    lines.iter().map(StyledLine::plain_text).collect()
}

/// The text the cursor is on, with its shape.
fn carets(frame: &ComposerFrame) -> Vec<(String, Caret)> {
    frame
        .lines()
        .iter()
        .flat_map(|line| line.spans.clone())
        .filter_map(|span| Some((span.attributes.caret?, span.text)))
        .map(|(shape, text)| (text, shape))
        .collect()
}

#[tokio::test]
async fn an_editor_undo_group_survives_deferred_editing_keys() {
    let loaded = load(EDITOR).await;
    for middle in [
        "backspace",
        "ctrl+w",
        "ctrl+u",
        "ctrl+k",
        "left",
        "delete",
        "shift+enter",
    ] {
        let mut composer = draft("before", 0);
        press(
            &mut composer,
            &loaded,
            &["f1", "a", "b", middle, "c", "f2", "f3"],
        )
        .await;
        assert_eq!(composer.draft(), "before", "after {middle}");
    }

    // Backslash+Enter and paste join it too.
    let mut composer = draft("before", 0);
    press(&mut composer, &loaded, &["f1", "a", "\\", "enter"]).await;
    let paste = KeyStroke::named("paste", Some("x\ny".into()));
    composer
        .route_key(&loaded, &paste, &RouteContext::composer())
        .await;
    assert_eq!(composer.draft(), "a\nx\ny");
    press(&mut composer, &loaded, &["f2", "f3"]).await;
    assert_eq!(composer.draft(), "before");
}

#[tokio::test]
async fn an_editor_group_starts_after_text_typed_before_it() {
    let loaded = load(EDITOR).await;
    let mut composer = Composer::new();
    press(&mut composer, &loaded, &["h", "i", "f1", "x", "f2", "f3"]).await;
    assert_eq!(composer.draft(), "hi");
    press(&mut composer, &loaded, &["f3"]).await;
    assert_eq!(composer.draft(), "");
}

#[tokio::test]
async fn default_undo_steps_are_unchanged_without_an_editor_group() {
    let loaded = load(EDITOR).await;
    let mut composer = Composer::new();
    press(&mut composer, &loaded, &["a", "b", "backspace", "c", "f3"]).await;
    assert_eq!(composer.draft(), "a");
}

#[tokio::test]
async fn an_edit_that_dismisses_the_menu_says_so() {
    let loaded = load(EDITOR).await;
    let mut composer = draft("/model", 6);
    assert_eq!(
        press(&mut composer, &loaded, &["f8"]).await,
        RouteOutcome::EditorHandled {
            menu_dismissed: true
        }
    );
    assert_eq!(
        press(&mut composer, &loaded, &["f1"]).await,
        RouteOutcome::EditorHandled {
            menu_dismissed: false
        }
    );
}

#[tokio::test]
async fn the_cursor_can_sit_inside_a_selection() {
    let loaded = load(EDITOR).await;
    let mut composer = draft("abcd", 0);
    press(&mut composer, &loaded, &["f7"]).await;
    assert_eq!(composer.selected_range(), Some((1, 3)));
    assert_eq!(composer.cursor(), 2);
}

#[test]
fn editor_input_reports_the_turn_and_the_wrapped_rows() {
    let key = KeyStroke::character('x');
    let composer = draft("abcdef\n\ngh", 0);
    let idle = composer.editor_input_table(&key, &RouteContext::composer());
    assert_eq!(idle.get("selection"), None, "unset fields are left out");
    assert_eq!(idle["turn_active"], json!(false));
    // Not drawn yet: one row per line.
    assert_eq!(
        idle["rows"],
        json!([{"start": 0, "end": 6}, {"start": 7, "end": 7}, {"start": 8, "end": 10}])
    );

    composer.styled_frame(4, 8, &plain(false, 0));
    let running = RouteContext {
        turn_active: true,
        ..RouteContext::composer()
    };
    let table = composer.editor_input_table(&key, &running);
    assert_eq!(table["turn_active"], json!(true));
    assert_eq!(
        table["rows"],
        json!([
            {"start": 0, "end": 4}, {"start": 4, "end": 6},
            {"start": 7, "end": 7}, {"start": 8, "end": 10}
        ])
    );

    // Wide characters wrap whole. Offsets count scalars: the emoji has two.
    let mut composer = draft("ab👍🏽cd", 0);
    composer.styled_frame(3, 8, &plain(false, 0));
    assert_eq!(
        composer.editor_input_table(&key, &running)["rows"],
        json!([{"start": 0, "end": 2}, {"start": 2, "end": 5}, {"start": 5, "end": 6}])
    );
    composer.load_draft("", 0);
    assert_eq!(
        composer.editor_input_table(&key, &running)["rows"],
        json!([{"start": 0, "end": 0}])
    );
}

#[tokio::test]
async fn a_new_draft_changes_the_epoch_and_resets_the_presentation() {
    let loaded = load(EDITOR).await;
    let mut composer = draft("text", 0);
    let epoch = composer.draft_epoch();

    press(&mut composer, &loaded, &["f4", "a", "backspace", "f3"]).await;
    assert_eq!(composer.draft_epoch(), epoch, "editing keeps the draft");
    assert_eq!(composer.editor_presentation().cursor, Caret::Block);

    type Replace = fn(&mut Composer);
    let replacements: [(&str, Replace); 3] = [
        ("submit", |composer| {
            composer.take_draft();
        }),
        ("restore", |composer| composer.load_draft("again", 5)),
        ("external edit", |composer| {
            composer.replace_draft("edited");
        }),
    ];
    for (name, replace) in replacements {
        press(&mut composer, &loaded, &["f4"]).await;
        let before = composer.draft_epoch();
        replace(&mut composer);
        assert_ne!(composer.draft_epoch(), before, "{name}");
        assert_eq!(
            composer.editor_presentation(),
            &Default::default(),
            "{name}"
        );
    }
}

#[tokio::test]
async fn a_failing_editor_loses_its_presentation_and_undo_group() {
    let loaded = load(EDITOR).await;
    let mut composer = draft("text", 0);
    press(&mut composer, &loaded, &["f4", "f1", "a", "f6"]).await;
    assert_eq!(composer.editor_presentation(), &Default::default());
    assert_eq!(composer.take_warnings().len(), 1);
    press(&mut composer, &loaded, &["b", "f3"]).await;
    assert_eq!(
        composer.draft(),
        "a",
        "typing after the failure is separate"
    );
}

#[tokio::test]
async fn an_invalid_presentation_warns_and_keeps_the_current_one() {
    let loaded = load(EDITOR).await;
    let mut composer = draft("text", 0);
    press(&mut composer, &loaded, &["f4", "f9"]).await;
    assert_eq!(composer.editor_presentation().cursor, Caret::Block);
    assert!(composer.take_warnings()[0].contains("'default', 'block' or 'bar', got \"beam\""),);
    press(&mut composer, &loaded, &["f10"]).await;
    assert_eq!(composer.editor_presentation().cursor, Caret::Bar);
    press(&mut composer, &loaded, &["f5"]).await;
    assert_eq!(composer.editor_presentation(), &Default::default());
}

#[tokio::test]
async fn a_block_cursor_covers_text_without_moving_it() {
    let loaded = load(EDITOR).await;
    let cases: [(&str, usize, &str, Vec<&str>); 7] = [
        ("abc", 0, "a", vec!["abc"]),
        ("abc", 1, "b", vec!["abc"]),
        ("abc", 3, " ", vec!["abc "]),
        ("a👍🏽b", 1, "👍🏽", vec!["a👍🏽b"]),
        ("a\n\nb", 2, " ", vec!["a", " ", "b"]),
        ("ab\ncd", 2, " ", vec!["ab ", "cd"]),
        ("abcdefghijkl", 10, "k", vec!["abcdefghij", "kl"]),
    ];
    for (text, cursor, covered, rows) in cases {
        let mut composer = draft(text, cursor);
        press(&mut composer, &loaded, &["f4"]).await;
        let frame = composer.styled_frame(10, 8, &plain(true, 0));
        assert_eq!(
            carets(&frame),
            vec![(covered.to_string(), Caret::Block)],
            "{text:?} at {cursor}"
        );
        assert_eq!(texts(&frame.content_rows), rows, "{text:?} at {cursor}");
    }

    // The other shapes cover text the same way.
    let composer = draft("abc", 1);
    let frame = composer.styled_frame(10, 8, &plain(false, 0));
    assert_eq!(carets(&frame), vec![("b".to_string(), Caret::Default)]);
    assert_eq!(texts(&frame.content_rows), vec!["abc"]);
}

/// What the frontend does with the `presentation` an editor registered with.
#[tokio::test]
async fn a_reset_returns_to_the_registered_shape_and_a_failure_to_the_default() {
    let loaded = load(
        r#"return { setup = function()
            mote.ui.register_editor({
                presentation = { cursor = "bar" },
                handler = function(ctx)
                    if ctx.key == "f4" then return { presentation = { cursor = "block" } } end
                    if ctx.key == "f6" then error("broken editor") end
                    return { handled = false }
                end,
            })
        end }"#,
    )
    .await;
    let registered = loaded.selected_editor().expect("editor").presentation;
    let mut composer = draft("text", 0);
    composer.set_editor(
        EditorPresentation::from_json(&registered.expect("registered")).expect("valid"),
    );
    let shape = |composer: &Composer| composer.editor_presentation().cursor;
    assert_eq!(shape(&composer), Caret::Bar, "before the first key");

    press(&mut composer, &loaded, &["f4"]).await;
    assert_eq!(shape(&composer), Caret::Block);
    composer.take_draft();
    assert_eq!(shape(&composer), Caret::Bar, "after a submit");

    press(&mut composer, &loaded, &["f6"]).await;
    assert_eq!(shape(&composer), Caret::Default, "after a failure");
    composer.load_draft("again", 0);
    assert_eq!(shape(&composer), Caret::Bar, "the editor is still selected");

    // Without an editor, as after a reload that drops it.
    composer.set_editor(EditorPresentation::default());
    composer.take_draft();
    assert_eq!(shape(&composer), Caret::Default);
}

#[tokio::test]
async fn an_invalid_registered_presentation_fails_the_setup() {
    let source = r#"return { setup = function()
        mote.ui.register_editor({ handler = function() end, presentation = { cursor = "beam" } })
    end }"#;
    let loaded = load(source).await;
    assert!(loaded.selected_editor().is_none());
    let messages = format!("{:?}", loaded.live_diagnostics());
    assert!(
        messages.contains("mote.ui.register_editor: editor presentation cursor must be"),
        "{messages}"
    );
}

#[tokio::test]
async fn a_label_uses_an_existing_row_or_is_left_out() {
    let loaded = load(EDITOR).await;
    let rows = async |width: usize, presentation: &ComposerPresentation| {
        let mut composer = draft("hello", 0);
        let before = composer.styled_frame(width, 8, presentation).lines().len();
        press(&mut composer, &loaded, &["f4"]).await;
        let lines = composer.styled_frame(width, 8, presentation).lines();
        assert_eq!(lines.len(), before, "a label adds no row");
        texts(&lines)
    };
    let border = rows(12, &plain(true, 0)).await;
    assert_eq!(border.last().unwrap(), "───── MODE ─");
    let padded = rows(12, &plain(false, 1)).await;
    assert_eq!(padded.last().unwrap(), "        MODE");
    let bare = rows(12, &plain(false, 0)).await;
    assert_eq!(bare, vec!["hello   MODE"]);

    for presentation in [plain(true, 0), plain(false, 0)] {
        let narrow = rows(7, &presentation).await;
        assert!(!narrow.concat().contains("MODE"), "{narrow:?}");
    }
}

#[tokio::test]
async fn lua_can_split_text_into_graphemes() {
    let loaded = load(
        r#"return { setup = function()
            mote.ui.register_editor(function(ctx)
                error(table.concat(mote.text.graphemes(ctx.draft), "|"))
            end)
        end }"#,
    )
    .await;
    let mut composer = draft("a👍🏽e\u{301}\n", 0);
    press(&mut composer, &loaded, &["f1"]).await;
    let warning = composer.take_warnings().remove(0);
    assert!(
        warning.contains("a|👍🏽|e\u{301}|") || warning.contains("a|👍🏽|e\\u{301}|"),
        "{warning}"
    );
}
