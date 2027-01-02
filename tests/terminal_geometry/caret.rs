use super::*;

#[test]
fn the_cursor_is_shown_on_the_caret_between_frames() {
    let mut vt = Emulated::new(40, 12);
    vt.sink.commit(&history(2)).unwrap();
    vt.sink.live_styled(&input_frame("ab", "footer")).unwrap();
    vt.pump();
    assert_eq!(vt.cursor(), (4, 3), "{:?}", vt.rows());
    assert!(vt.term.cursor_visible);
    assert_eq!(vt.rows()[3], "> ab_ tail", "the text under it stays");

    // A diff that starts below the caret, then one that moves it.
    vt.sink.live_styled(&input_frame("ab", "other")).unwrap();
    vt.pump();
    assert_eq!(vt.cursor(), (4, 3));
    vt.sink.live_styled(&input_frame("abc", "other")).unwrap();
    vt.pump();
    assert_eq!(vt.cursor(), (5, 3));
    assert_eq!(
        vt.rows(),
        [
            "history 1",
            "history 2",
            "working",
            "> abc_ tail",
            "input border",
            "other",
        ]
    );
    assert!(vt.term.cursor_visible);
    let all = String::from_utf8_lossy(&vt.writer.bytes()).into_owned();
    assert!(!all.contains(" q"), "the user's shape stays");
    assert_eq!(all.matches("\u{1b}[?25h").count(), 1, "shown only once");
}

#[test]
fn a_caret_that_moves_over_unchanged_cells_moves_only_the_cursor() {
    let mut vt = Emulated::new(40, 12);
    let frame = |first: bool| {
        let row = |marked: bool| {
            if marked {
                caret_row("> ", "a", "bc", Caret::Default)
            } else {
                StyledLine::plain("> abc")
            }
        };
        vec![row(first), row(!first), StyledLine::plain("footer")]
    };
    vt.sink.live_styled(&frame(true)).unwrap();
    vt.pump();
    assert_eq!(vt.cursor(), (2, 0));
    let rows = vt.rows();
    vt.sink.live_styled(&frame(false)).unwrap();
    let written = vt.pump();
    assert_eq!(vt.cursor(), (2, 1));
    assert_eq!(vt.rows(), rows);
    assert!(!written.contains("abc"), "no cell is redrawn: {written:?}");

    vt.sink.live_styled(&frame(false)).unwrap();
    assert_eq!(vt.pump(), "", "an unchanged frame writes nothing");
}

#[test]
fn commits_above_a_frame_with_its_caret_in_the_middle_keep_both() {
    let mut vt = Emulated::new(40, 8);
    vt.sink.commit(&history(3)).unwrap();
    vt.sink.live_styled(&input_frame("ab", "footer")).unwrap();
    vt.pump();
    vt.sink.commit(&["printed".to_string()]).unwrap();
    vt.pump();
    assert_eq!(vt.cursor(), (4, 5), "{:?}", vt.rows());
    vt.sink
        .commit_styled_with_live(
            &[vec![StyledLine::plain("more")]],
            &input_frame("abc", "footer"),
        )
        .unwrap();
    vt.pump();
    assert_eq!(vt.cursor().0, 5);
    let mut expected = history(3);
    expected.extend(
        [
            "printed",
            "more",
            "working",
            "> abc_ tail",
            "input border",
            "footer",
        ]
        .map(str::to_string),
    );
    assert_eq!(vt.everything(), expected);

    // A frame without rows, then one without a caret.
    vt.sink.live(&[]).unwrap();
    vt.sink.commit(&["last".to_string()]).unwrap();
    vt.sink.live(&["plain".to_string()]).unwrap();
    vt.pump();
    expected.truncate(5);
    expected.extend(["last".to_string(), "plain".to_string()]);
    assert_eq!(vt.everything(), expected);
}

#[test]
fn resizing_with_the_caret_in_the_middle_clears_exactly_the_live_rows() {
    let footer = "footer that is much longer than the narrow width";
    let typed = "a draft long enough to wrap";
    let narrow = [
        "working",
        "> a draft long",
        "input border",
        "footer that is",
    ];
    for history_count in [0, 2, 9] {
        let mut vt = Emulated::new(60, 12);
        if history_count > 0 {
            vt.sink.commit(&history(history_count)).unwrap();
        }
        vt.sink.live_styled(&input_frame(typed, footer)).unwrap();
        // The caret's row and a row below it wrap, the caret onto its second.
        vt.resize(14, 12);
        assert_screen(&vt, &narrow, history_count);
        assert_eq!(vt.cursor().1, vt.rows().len() - 1, "the caret is clipped");
        vt.resize(60, 12);
        let row = format!("> {typed}_ tail");
        assert_screen(
            &vt,
            &["working", &row, "input border", footer],
            history_count,
        );
        assert_eq!(vt.cursor(), (29, vt.rows().len() - 3));
    }
}

#[test]
fn shrinking_the_height_drops_no_history_when_rows_below_the_caret_go_first() {
    let live = ["working", "> ab_ tail", "input border", "footer"];
    for height in [11, 10, 9, 6, 5] {
        let mut vt = Emulated::new(40, 12);
        vt.sink.commit(&history(8)).unwrap();
        vt.sink.live_styled(&input_frame("ab", "footer")).unwrap();
        vt.resize(40, height);
        assert_screen(&vt, &live, 8);
        assert_eq!(vt.cursor(), (4, vt.rows().len() - 3), "height {height}");
        vt.resize(40, 12);
        assert_screen(&vt, &live, 8);
    }
    // Narrower and shorter at once.
    let mut vt = Emulated::new(40, 12);
    vt.sink.commit(&history(8)).unwrap();
    vt.sink
        .live_styled(&input_frame("a longer draft here", "footer"))
        .unwrap();
    vt.resize(14, 9);
    assert_screen(
        &vt,
        &["working", "> a longer dra", "input border", "footer"],
        8,
    );
}

#[test]
fn wide_characters_before_and_under_the_caret_place_it_by_columns() {
    let mut vt = Emulated::new(20, 12);
    let frame = |drawn: &str, caret: Caret| {
        vec![
            caret_row("> \u{754c}\u{754c}", drawn, "x", caret),
            StyledLine::plain("footer"),
        ]
    };
    vt.sink.live_styled(&frame("_", Caret::Default)).unwrap();
    vt.pump();
    assert_eq!(vt.cursor(), (6, 0));
    vt.sink
        .live_styled(&frame("\u{754c}", Caret::Default))
        .unwrap();
    vt.pump();
    assert_eq!(vt.cursor(), (6, 0));
    // The caret's glyph starts the second wrapped row.
    vt.resize(6, 12);
    assert_eq!(vt.rows().len(), 2, "{:?}", vt.rows());
    assert_eq!(vt.rows()[1], "footer");
}

#[test]
fn a_caret_in_the_last_column_wraps_with_its_row() {
    let mut vt = Emulated::new(20, 12);
    vt.sink.commit(&history(2)).unwrap();
    let frame = [
        caret_row(&"x".repeat(19), "_", "", Caret::Default),
        StyledLine::plain("footer"),
    ];
    vt.sink.live_styled(&frame).unwrap();
    vt.pump();
    assert_eq!(vt.cursor(), (19, 2));
    vt.resize(19, 12);
    assert_screen(&vt, &[&"x".repeat(19), "footer"], 2);
    vt.resize(20, 12);
    assert_screen(&vt, &[&format!("{}_", "x".repeat(19)), "footer"], 2);
    assert_eq!(vt.cursor(), (19, 2));
}

#[test]
fn a_clipped_caret_is_no_caret_and_the_lowest_one_wins() {
    let mut vt = Emulated::new(20, 4);
    let mut frame = vec![caret_row("", "_", "gone", Caret::Default)];
    frame.extend((1..=4).map(|n| StyledLine::plain(format!("row {n}"))));
    vt.sink.live_styled(&frame).unwrap();
    vt.pump();
    assert_eq!(vt.cursor(), (4, 3), "the cursor stays at the frame's end");
    assert!(!vt.term.cursor_visible, "hidden without a caret");

    let both = [
        caret_row("a", "_", "", Caret::Default),
        caret_row("bb", "_", "", Caret::Default),
        StyledLine::plain("end"),
    ];
    vt.sink.live_styled(&both).unwrap();
    vt.pump();
    assert_eq!(vt.cursor(), (2, 1));
}

#[test]
fn leaving_the_terminal_goes_below_the_whole_frame() {
    let mut vt = Emulated::new(40, 12);
    vt.sink.commit(&history(2)).unwrap();
    vt.sink.live_styled(&input_frame("ab", "footer")).unwrap();
    vt.sink.suspend().unwrap();
    vt.pump();
    assert_eq!(vt.cursor(), (0, 2), "{:?}", vt.rows());
    assert_eq!(vt.rows(), history(2));
    assert!(vt.term.cursor_visible);

    vt.sink.resume().unwrap();
    vt.sink.live_styled(&input_frame("ab", "footer")).unwrap();
    vt.pump();
    assert_eq!(vt.cursor(), (4, 3));
    assert!(vt.term.cursor_visible);

    vt.sink.finish().unwrap();
    vt.pump();
    assert_eq!(vt.cursor(), (0, 6), "{:?}", vt.rows());
    assert_eq!(vt.rows()[5], "footer");
    assert!(vt.term.cursor_visible);
}

#[test]
fn replacing_the_transcript_draws_the_frame_and_its_caret_again() {
    let mut vt = Emulated::new(40, 12);
    vt.sink.commit(&history(2)).unwrap();
    vt.sink.live_styled(&input_frame("ab", "footer")).unwrap();
    vt.sink
        .replace_styled(&[StyledLine::plain("rebuilt")])
        .unwrap();
    vt.pump();
    assert_eq!(
        vt.rows(),
        ["rebuilt", "working", "> ab_ tail", "input border", "footer"]
    );
    assert_eq!(vt.cursor(), (4, 2));
}

#[test]
fn the_cursor_shape_and_visibility_are_written_only_when_they_change() {
    let mut vt = Emulated::new(40, 12);
    let frame = |under: &str, caret: Caret| {
        vec![
            caret_row("> ab", under, "", caret),
            StyledLine::plain("footer"),
        ]
    };
    vt.sink.live_styled(&frame(" ", Caret::Default)).unwrap();
    let written = vt.pump();
    assert_eq!(vt.rows(), ["> ab", "footer"]);
    assert_eq!(vt.cursor(), (4, 0));
    assert!(vt.term.cursor_visible);
    assert!(
        !written.contains(" q"),
        "the user's shape stays: {written:?}"
    );

    vt.sink.live_styled(&frame("c", Caret::Default)).unwrap();
    let written = vt.pump();
    assert!(!written.contains("\u{1b}[?25"), "still shown: {written:?}");

    // Only the shape changes: a steady block, then a blinking bar.
    vt.sink.live_styled(&frame("c", Caret::Block)).unwrap();
    let written = vt.pump();
    assert_eq!(vt.term.cursor_shape, 2);
    assert!(!written.contains('c'), "{written:?}");
    assert!(!written.contains("\u{1b}[?25"), "{written:?}");
    vt.sink.live_styled(&frame("c", Caret::Bar)).unwrap();
    vt.pump();
    assert_eq!(vt.term.cursor_shape, 5);
    vt.sink.live_styled(&frame("c", Caret::Default)).unwrap();
    vt.pump();
    assert_eq!(vt.term.cursor_shape, 0);

    vt.sink.live(&["no input".to_string()]).unwrap();
    vt.pump();
    assert!(!vt.term.cursor_visible, "hidden without a caret");

    vt.sink.live_styled(&frame("c", Caret::Bar)).unwrap();
    vt.pump();
    assert!(vt.term.cursor_visible);
    vt.sink.suspend().unwrap();
    vt.pump();
    assert_eq!((vt.term.cursor_shape, vt.term.cursor_visible), (0, true));

    vt.sink.resume().unwrap();
    vt.sink.live_styled(&frame("c", Caret::Block)).unwrap();
    vt.pump();
    assert_eq!((vt.term.cursor_shape, vt.term.cursor_visible), (2, true));
    vt.sink.finish().unwrap();
    let written = vt.pump();
    assert_eq!((vt.term.cursor_shape, vt.term.cursor_visible), (0, true));
    assert_eq!(vt.cursor(), (0, 2), "{written:?}");
}
