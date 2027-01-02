use super::*;

#[test]
fn wide_cjk_committed_rows_keep_glyphs_contiguous() {
    let writer = SharedWriter::default();
    let mut term = Terminal::new(100, 12);
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 4, 100, 12).unwrap();
    let cjk = "界".repeat(39);
    sink.commit(&[format!("BEGIN {cjk} END"), "tail".to_string()])
        .unwrap();
    sink.finish().unwrap();
    term.feed(&writer.bytes());

    let expected = format!("BEGIN {cjk} END");
    assert!(
        term.main_text().contains(&expected),
        "wide glyph row must be emitted contiguously, without spaces in wide continuation cells"
    );
    assert!(!term.saw_purge_scrollback);
}

#[test]
fn wide_cjk_wrapped_startup_preserves_all_39_glyphs() {
    let writer = SharedWriter::default();
    let mut term = Terminal::new(40, 20);
    let cjk = "界".repeat(39);
    let wrapped = wrap_styled_line(&StyledLine::plain(cjk.clone()), 40)
        .iter()
        .map(StyledLine::plain_text)
        .collect::<Vec<_>>();
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 4, 40, 20).unwrap();
    sink.commit(&wrapped).unwrap();
    term.feed(&writer.bytes());

    let combined = term.main_text();
    let count = combined.chars().filter(|ch| *ch == '界').count();
    assert_eq!(
        count,
        39,
        "all wrapped wide glyphs survive: main={:?} scrollback={:?}",
        term.main.text_rows(),
        term.scrollback
    );
    for row in term.scrollback.iter().chain(term.main.text_rows().iter()) {
        if row.contains('界') {
            let trimmed = row.trim();
            assert!(
                !trimmed.contains(' '),
                "wrapped wide glyph row has no injected spacing: {trimmed:?}"
            );
        }
    }
}

#[test]
fn resize_preserves_committed_history_without_stale_live_duplicates() {
    let writer = SharedWriter::default();
    let mut term = Terminal::new(30, 8);
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 8, 30, 8).unwrap();
    let live = ["LIVE-A".to_string(), "LIVE-B".to_string()];
    sink.live(&live).unwrap();
    for index in 0..4 {
        sink.commit(&[format!("MSG-{index}")]).unwrap();
    }
    pump(&mut term, &writer, &mut seen);

    term.resize(30, 5);
    sink.resize(30, 5).unwrap();
    pump(&mut term, &writer, &mut seen);
    sink.commit(&["MSG-AFTER-SHRINK".to_string()]).unwrap();
    pump(&mut term, &writer, &mut seen);

    term.resize(30, 8);
    sink.resize(30, 8).unwrap();
    pump(&mut term, &writer, &mut seen);

    term.resize(30, 3);
    sink.resize(30, 3).unwrap();
    pump(&mut term, &writer, &mut seen);

    // On a 3-row screen the next commit must clear old live rows before
    // scrolling committed history into native scrollback.
    sink.commit(&["MSG-SMALL".to_string()]).unwrap();
    pump(&mut term, &writer, &mut seen);

    term.resize(30, 6);
    sink.resize(30, 6).unwrap();
    pump(&mut term, &writer, &mut seen);
    sink.finish().unwrap();
    pump(&mut term, &writer, &mut seen);

    let text = term.main_text();
    for needle in [
        "LIVE-A",
        "LIVE-B",
        "MSG-0",
        "MSG-1",
        "MSG-2",
        "MSG-3",
        "MSG-AFTER-SHRINK",
        "MSG-SMALL",
    ] {
        assert_eq!(
            occurrences(&text, needle),
            1,
            "{needle} must occur exactly once after resizing: {text:?}"
        );
    }
    assert_eq!(
        occurrences(&term.scrollback.join("\n"), "LIVE-A"),
        0,
        "live rows must never be pushed into native scrollback as stale duplicates"
    );
    assert_eq!(occurrences(&term.scrollback.join("\n"), "LIVE-B"), 0);
    let rows = term.main.text_rows();
    assert_eq!(rows[0].trim(), "MSG-SMALL");
    assert_eq!(rows[1].trim(), "LIVE-A");
    assert_eq!(rows[2].trim(), "LIVE-B");
    assert!(
        rows[3..].iter().all(|row| row.trim().is_empty()),
        "unused rows stay below the top-anchored live frame: {rows:?}"
    );
    assert!(!term.saw_purge_scrollback, "scrollback is never purged");
}

#[test]
fn narrow_resize_reflows_live_rows_without_touching_history() {
    let writer = SharedWriter::default();
    let mut term = Terminal::new(40, 12);
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 12, 40, 12).unwrap();
    sink.live(&["W".repeat(40), "LIVE-END".to_string()])
        .unwrap();
    for index in 0..4 {
        sink.commit(&[format!("MSG-{index}")]).unwrap();
    }
    pump(&mut term, &writer, &mut seen);

    term.resize(17, 12);
    sink.resize(17, 12).unwrap();
    pump(&mut term, &writer, &mut seen);
    assert!(
        !term.scrollback.iter().any(|row| row.contains('W')),
        "wrapped old live rows must be cleared, not left in scrollback: {:?}",
        term.scrollback
    );
    let rows = term.main.text_rows();
    for (index, expected) in ["MSG-0", "MSG-1", "MSG-2", "MSG-3"].iter().enumerate() {
        assert_eq!(rows[index].trim(), *expected);
    }
    assert!(
        !rows[8].contains('W') && !rows[9].contains('W'),
        "old wrapped live chunks were cleared: {rows:?}"
    );
    assert!(
        rows[4].starts_with("WWWWWWWWWWWWWWWWW"),
        "live frame immediately follows history at the new width: {rows:?}"
    );
    assert_eq!(rows[5].trim(), "LIVE-END");
    assert!(rows[6..].iter().all(|row| row.trim().is_empty()));

    sink.commit(&["AFTER-NARROW".to_string()]).unwrap();
    pump(&mut term, &writer, &mut seen);
    let text = term.main_text();
    for needle in [
        "MSG-0",
        "MSG-1",
        "MSG-2",
        "MSG-3",
        "AFTER-NARROW",
        "LIVE-END",
    ] {
        assert_eq!(
            occurrences(&text, needle),
            1,
            "{needle} must occur exactly once after narrowing: {text:?}"
        );
    }
    assert_eq!(
        term.scrollback
            .iter()
            .filter(|row| row.contains('W'))
            .count(),
        0
    );
    assert!(!term.saw_purge_scrollback);
}

#[test]
fn live_height_shrink_does_not_leave_gap_in_history() {
    let writer = SharedWriter::default();
    let mut term = Terminal::new(24, 10);
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 10, 24, 10).unwrap();
    sink.live(&[
        "LIVE-1".to_string(),
        "LIVE-2".to_string(),
        "LIVE-3".to_string(),
        "LIVE-4".to_string(),
    ])
    .unwrap();
    sink.commit(&["H0".to_string()]).unwrap();
    sink.commit(&["H1".to_string()]).unwrap();
    pump(&mut term, &writer, &mut seen);

    sink.live(&["TAIL-1".to_string(), "TAIL-2".to_string()])
        .unwrap();
    pump(&mut term, &writer, &mut seen);
    for line in ["H2", "H3", "H4", "H5"] {
        sink.commit(&[line.to_string()]).unwrap();
    }
    sink.finish().unwrap();
    pump(&mut term, &writer, &mut seen);

    let text = term.main_text();
    for needle in ["H0", "H1", "H2", "H3", "H4", "H5", "TAIL-1", "TAIL-2"] {
        assert_eq!(occurrences(&text, needle), 1, "{needle}: {text:?}");
    }
    let start = text.find("H0").unwrap();
    let end = text.find("H5").unwrap() + 2;
    assert_eq!(
        text[start..end]
            .lines()
            .filter(|line| line.trim().is_empty())
            .count(),
        0,
        "commits fill the gap without inserting blank history rows: {:?}",
        &text[start..end]
    );
    for stale in ["LIVE-1", "LIVE-2", "LIVE-3", "LIVE-4"] {
        assert_eq!(occurrences(&text, stale), 0, "{stale} leaked: {text:?}");
    }
    assert!(!term.saw_purge_scrollback);
}

#[test]
fn short_height_shrink_preserves_top_history_with_free_trailing_rows() {
    let writer = SharedWriter::default();
    let mut term = Terminal::new(30, 10);
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 10, 30, 10).unwrap();
    sink.live(&["LIVE-A".to_string(), "LIVE-B".to_string()])
        .unwrap();
    for index in 0..4 {
        sink.commit(&[format!("H{index}")]).unwrap();
    }
    pump(&mut term, &writer, &mut seen);

    // Content ends at row 5 with free rows below; shrinking 10 -> 8 must
    // not subtract the height delta from the history position.
    term.resize(30, 8);
    sink.resize(30, 8).unwrap();
    pump(&mut term, &writer, &mut seen);
    let rows = term.main.text_rows();
    let expected = ["H0", "H1", "H2", "H3", "LIVE-A", "LIVE-B", "", ""];
    for (index, value) in expected.iter().enumerate() {
        assert_eq!(rows[index].trim(), *value, "row {index}: {rows:?}");
    }
    let text = term.main_text();
    for needle in ["H0", "H1", "H2", "H3", "LIVE-A", "LIVE-B"] {
        assert_eq!(occurrences(&text, needle), 1, "{needle}: {text:?}");
    }
}

#[test]
fn grow_restores_shrink_pushed_rows_only_when_terminal_does() {
    for restore_on_grow in [false, true] {
        let writer = SharedWriter::default();
        let mut term = Terminal::new(30, 8);
        term.restore_on_grow(restore_on_grow);
        let mut seen = 0;
        let mut sink = RatatuiSink::new_with_size(writer.clone(), 8, 30, 8)
            .unwrap()
            .with_resize_scrollback_restore(restore_on_grow);
        sink.live(&["LIVE-A".to_string(), "LIVE-B".to_string()])
            .unwrap();
        for index in 0..4 {
            sink.commit(&[format!("H{index}")]).unwrap();
        }
        pump(&mut term, &writer, &mut seen);

        // Shrinking 8 -> 4 pushes the two rows above the cursor-visible
        // window into scrollback.
        term.resize(30, 4);
        sink.resize(30, 4).unwrap();
        pump(&mut term, &writer, &mut seen);
        let shrunk = term.main.text_rows();
        assert_eq!(shrunk[0].trim(), "H2");
        assert_eq!(shrunk[1].trim(), "H3");
        assert_eq!(shrunk[2].trim(), "LIVE-A");
        assert_eq!(shrunk[3].trim(), "LIVE-B");

        term.resize(30, 8);
        sink.resize(30, 8).unwrap();
        pump(&mut term, &writer, &mut seen);
        let rows = term.main.text_rows();
        if restore_on_grow {
            assert_eq!(
                &rows[..6].iter().map(|row| row.trim()).collect::<Vec<_>>(),
                &["H0", "H1", "H2", "H3", "LIVE-A", "LIVE-B"]
            );
            assert!(rows[6..].iter().all(|row| row.trim().is_empty()));
            assert!(term.scrollback.is_empty());
        } else {
            assert_eq!(
                &rows[..4].iter().map(|row| row.trim()).collect::<Vec<_>>(),
                &["H2", "H3", "LIVE-A", "LIVE-B"]
            );
            assert!(rows[4..].iter().all(|row| row.trim().is_empty()));
            assert_eq!(&term.scrollback, &["H0".to_string(), "H1".to_string()]);
        }
        let text = term.main_text();
        for needle in ["H0", "H1", "H2", "H3", "LIVE-A", "LIVE-B"] {
            assert_eq!(
                occurrences(&text, needle),
                1,
                "restore={restore_on_grow} {needle}: {text:?}"
            );
        }
    }
}

#[test]
fn wrapped_last_live_row_is_fully_cleared_on_narrow_resize() {
    let writer = SharedWriter::default();
    let mut term = Terminal::new(20, 10);
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 10, 20, 10).unwrap();
    sink.commit(&["H0".to_string()]).unwrap();
    sink.commit(&["H1".to_string()]).unwrap();
    sink.live(&["LIVE-0".to_string(), "W".repeat(20)]).unwrap();
    pump(&mut term, &writer, &mut seen);

    term.resize(8, 10);
    sink.resize(8, 10).unwrap();
    pump(&mut term, &writer, &mut seen);
    let rows = term.main.text_rows();
    assert_eq!(rows[0].trim(), "H0");
    assert_eq!(rows[1].trim(), "H1");
    assert_eq!(rows[2].trim(), "LIVE-0");
    assert!(
        rows[3].starts_with("WWWWWWWW") && !rows[3].contains(' '),
        "live row is displayed at the new width: {rows:?}"
    );
    for (index, row) in rows.iter().enumerate().skip(4) {
        assert!(
            !row.contains('W'),
            "continuation of the wrapped last live row must not remain stale at row {index}: {rows:?}"
        );
    }
}
