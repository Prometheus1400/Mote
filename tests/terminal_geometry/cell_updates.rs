use super::*;

#[test]
fn differential_live_updates_only_changed_cells_and_skips_unchanged_frames() {
    if !crate::color::runs_with_color(
        module_path!(),
        "differential_live_updates_only_changed_cells_and_skips_unchanged_frames",
    ) {
        return;
    }
    let writer = SharedWriter::default();
    let mut term = Terminal::new(28, 8);
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 8, 28, 8)
        .unwrap()
        .with_palette(GeometryPalette);
    let background = StyledLine::plain("BACKGROUND-ROW")
        .with_background(Token::new(tokens::DIFF_ADDED_BACKGROUND));
    let frame = |spinner: &str| {
        vec![
            StyledLine::plain("STATIC-ROW-ONE"),
            StyledLine::plain(format!("SPINNER {spinner}")),
            background.clone(),
            StyledLine::plain("STATIC-ROW-THREE"),
        ]
    };

    sink.live_styled(&frame("/")).unwrap();
    pump(&mut term, &writer, &mut seen);
    assert_eq!(term.main.text_rows()[0].trim(), "STATIC-ROW-ONE");
    assert_eq!(term.main.text_rows()[1].trim(), "SPINNER /");
    assert_eq!(term.main.text_rows()[3].trim(), "STATIC-ROW-THREE");

    let before = writer.bytes().len();
    let updates_before = term.synchronized_updates;
    sink.live_styled(&frame("|")).unwrap();
    pump(&mut term, &writer, &mut seen);
    let segment = writer.bytes()[before..].to_vec();
    let text = String::from_utf8_lossy(&segment);
    assert!(segment.starts_with(b"\x1b[?2026h"));
    assert!(segment.ends_with(b"\x1b[?2026l"));
    assert_eq!(term.synchronized_updates, updates_before + 1);
    assert!(text.contains('|'), "changed cell is painted: {text:?}");
    for untouched in [
        "STATIC-ROW-ONE",
        "STATIC-ROW-THREE",
        "BACKGROUND-ROW",
        "SPINNER",
        "\x1b[2K",
    ] {
        assert!(
            !text.contains(untouched),
            "unchanged row/cell was rewritten ({untouched}): {text:?}"
        );
    }
    assert_eq!(term.main.text_rows()[1].trim(), "SPINNER |");

    let before = writer.bytes().len();
    sink.live_styled(&frame("|")).unwrap();
    assert_eq!(
        writer.bytes().len(),
        before,
        "identical frame emits no bytes"
    );

    let mut styled = frame("|");
    styled[0] = styled[0]
        .clone()
        .with_background(Token::new(tokens::DIFF_ADDED_BACKGROUND));
    let before = writer.bytes().len();
    sink.live_styled(&styled).unwrap();
    pump(&mut term, &writer, &mut seen);
    let text = String::from_utf8_lossy(&writer.bytes()[before..]).to_string();
    assert!(text.contains("STATIC-ROW-ONE"));
    assert!(text.contains("48;"));
    for untouched in ["SPINNER", "BACKGROUND-ROW", "STATIC-ROW-THREE"] {
        assert!(
            !text.contains(untouched),
            "only styled row changed: {text:?}"
        );
    }
    assert_eq!(term.main.text_rows()[0].trim(), "STATIC-ROW-ONE");
}

#[test]
fn differential_live_handles_background_wide_glyphs_zwj_and_removed_tails() {
    if !crate::color::runs_with_color(
        module_path!(),
        "differential_live_handles_background_wide_glyphs_zwj_and_removed_tails",
    ) {
        return;
    }
    let writer = SharedWriter::default();
    let mut term = Terminal::new(32, 8);
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 8, 32, 8)
        .unwrap()
        .with_palette(GeometryPalette);
    sink.live_styled(&[
        StyledLine::plain("TAIL-OLD-END"),
        StyledLine::plain("WIDE 中文 END"),
        StyledLine::plain("EMOJI 👩‍💻 OLD"),
        StyledLine::plain("UNCHANGED-ROW"),
    ])
    .unwrap();
    pump(&mut term, &writer, &mut seen);

    let before = writer.bytes().len();
    sink.live_styled(&[
        StyledLine::plain("TAIL-END"),
        StyledLine::plain("WIDE 文 END"),
        StyledLine::plain("EMOJI 👨‍💻 NEW")
            .with_background(Token::new(tokens::DIFF_ADDED_BACKGROUND)),
        StyledLine::plain("UNCHANGED-ROW"),
    ])
    .unwrap();
    pump(&mut term, &writer, &mut seen);
    let segment = writer.bytes()[before..].to_vec();
    let text = String::from_utf8_lossy(&segment);
    assert!(
        text.contains("\x1b[K"),
        "removed tail uses ClearToEnd: {text:?}"
    );
    assert!(
        text.contains("48;"),
        "changed background is emitted: {text:?}"
    );
    assert!(text.contains("👨‍💻"), "ZWJ grapheme is emitted: {text:?}");
    assert!(text.contains("文"), "wide glyph is emitted: {text:?}");
    assert!(!text.contains("UNCHANGED-ROW"));
    let rows = term.main.text_rows();
    assert_eq!(rows[0].trim(), "TAIL-END");
    assert_eq!(rows[1].trim(), "WIDE 文 END");
    assert!(
        rows[2].contains("NEW") && !rows[2].contains("OLD"),
        "{rows:?}"
    );
    assert_eq!(rows[3].trim(), "UNCHANGED-ROW");
    assert!(!term.main_text().contains("TAIL-OLD"));
}

#[test]
fn failed_mid_diff_sync_closes_sink_and_rejects_same_content_or_same_size_retries() {
    let written = SharedWriter::default();
    let (failing, needle) = FailOnSequenceWriter::new(written.clone());
    let mut term = Terminal::new(28, 8);
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(failing, 8, 28, 8).unwrap();
    let background = StyledLine::plain("BACKGROUND-ROW")
        .with_background(Token::new(tokens::DIFF_ADDED_BACKGROUND));
    let frame = |spinner: &str| {
        vec![
            StyledLine::plain("STATIC-ROW-ONE"),
            spinner_row(spinner),
            background.clone(),
        ]
    };
    sink.live_styled(&frame("/")).unwrap();
    pump(&mut term, &written, &mut seen);

    let before_failure = written.bytes().len();
    *needle.lock().unwrap() = Some(b"\x1b[?25h".to_vec());
    let error = sink.live_styled(&frame("|")).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Other);
    let failed_segment = String::from_utf8_lossy(&written.bytes()[before_failure..]).to_string();
    assert!(
        failed_segment.contains('|'),
        "partial diff reached the terminal: {failed_segment:?}"
    );
    assert!(
        failed_segment.contains("\x1b[?2026l"),
        "failed live transaction emits End: {failed_segment:?}"
    );
    pump(&mut term, &written, &mut seen);

    let before_retries = written.bytes().len();
    assert!(
        sink.live_styled(&frame("|")).is_err(),
        "identical content must not take the no-op shortcut after failure"
    );
    assert!(sink.live_styled(&frame("*")).is_err());
    assert!(sink.live_styled(&frame("/")).is_err());
    assert!(sink.commit(&[]).is_err());
    assert!(
        sink.commit_styled(&[StyledLine::plain("NO-COMMIT")])
            .is_err()
    );
    assert!(
        sink.commit_styled_with_live(&[], &[StyledLine::plain("NO-COMBO")])
            .is_err()
    );
    assert!(sink.resize(28, 8).is_err(), "same-size resize must fail");
    assert!(
        sink.replace_styled(&[StyledLine::plain("NO-REPLAY")])
            .is_err()
    );
    assert!(sink.set_pointer_capture(false).is_err());
    assert_eq!(
        written.bytes().len(),
        before_retries,
        "closed sink must not emit any recovery bytes"
    );

    sink.finish().unwrap();
    pump(&mut term, &written, &mut seen);
    let cleanup = String::from_utf8_lossy(&written.bytes()[before_retries..]).to_string();
    assert!(
        cleanup.contains("\x1b[?25h"),
        "finish still restores the cursor: {cleanup:?}"
    );
    assert!(!cleanup.contains("STATIC-ROW-ONE"));
    assert!(!cleanup.contains("SPINNER"));
    assert!(!cleanup.contains("NO-"));
    assert!(!term.synchronized_open);
    assert!(!term.synchronized_unbalanced);
}

#[test]
fn failed_initial_live_draw_closes_sink_and_rejects_retries() {
    let written = SharedWriter::default();
    let (failing, needle) = FailOnSequenceWriter::new(written.clone());
    let mut term = Terminal::new(28, 8);
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(failing, 8, 28, 8).unwrap();
    let initial = vec![
        StyledLine::plain("INITIAL-ROW-ONE"),
        caret_row("INITIAL-ROW-TWO", " ", "", Caret::Default),
    ];

    let before_failure = written.bytes().len();
    *needle.lock().unwrap() = Some(b"\x1b[?25h".to_vec());
    let error = sink.live_styled(&initial).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Other);
    let failed_segment = String::from_utf8_lossy(&written.bytes()[before_failure..]).to_string();
    assert!(failed_segment.contains("INITIAL-ROW-ONE"));
    assert!(failed_segment.contains("\x1b[?2026l"));
    pump(&mut term, &written, &mut seen);

    let before_retries = written.bytes().len();
    assert!(
        sink.live_styled(&initial).is_err(),
        "identical initial frame must not be skipped after failure"
    );
    assert!(
        sink.live_styled(&[StyledLine::plain("RETRY-DIFFERENT")])
            .is_err()
    );
    assert!(sink.resize(28, 8).is_err());
    assert!(
        sink.commit_styled(&[StyledLine::plain("NO-COMMIT")])
            .is_err()
    );
    assert_eq!(written.bytes().len(), before_retries);

    sink.finish().unwrap();
    pump(&mut term, &written, &mut seen);
    let cleanup = String::from_utf8_lossy(&written.bytes()[before_retries..]).to_string();
    assert!(!cleanup.contains("INITIAL-ROW"));
    assert!(!cleanup.contains("RETRY-DIFFERENT"));
    assert!(cleanup.contains("\x1b[?25h"));
    assert!(!term.synchronized_open);
    assert!(!term.synchronized_unbalanced);
}

#[test]
fn synchronized_begin_failure_attempts_end_and_closes_sink() {
    let written = SharedWriter::default();
    let (failing, fail_at) = FailOnceWriter::new(written.clone());
    let mut term = Terminal::new(28, 8);
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(failing, 8, 28, 8).unwrap();
    sink.live(&["SETUP".to_string()]).unwrap();
    pump(&mut term, &written, &mut seen);
    let before = written.bytes().len();
    *fail_at.lock().unwrap() = Some(before);
    assert!(sink.live(&["BROKEN".to_string()]).is_err());
    let residue = written.bytes()[before..].to_vec();
    assert_eq!(
        String::from_utf8_lossy(&residue),
        "\x1b[?2026l",
        "failed Begin still makes a best-effort End attempt"
    );
    let after_failure = written.bytes().len();
    assert!(
        sink.live(&["BROKEN".to_string()]).is_err(),
        "same content must be rejected after failed Begin"
    );
    assert!(sink.live(&["RECOVERED".to_string()]).is_err());
    assert!(sink.resize(28, 8).is_err());
    assert_eq!(
        written.bytes().len(),
        after_failure,
        "closed sink must not retry or redraw"
    );
    let bytes = written.bytes();
    assert!(!String::from_utf8_lossy(&bytes[after_failure..]).contains("\x1b[?2026h"));
    pump(&mut term, &written, &mut seen);
    sink.finish().unwrap();
    pump(&mut term, &written, &mut seen);
    assert!(!term.synchronized_open);
}

#[test]
fn synchronized_end_failure_best_effort_closes_and_sink_rejects_retries() {
    let written = SharedWriter::default();
    let (failing, needle) = FailOnSequenceWriter::new(written.clone());
    let mut term = Terminal::new(28, 8);
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(failing, 8, 28, 8).unwrap();
    sink.live(&["BEFORE-END".to_string()]).unwrap();
    pump(&mut term, &written, &mut seen);

    let before_failure = written.bytes().len();
    *needle.lock().unwrap() = Some(b"\x1b[?2026l".to_vec());
    let error = sink.live(&["AFTER-END-FAIL".to_string()]).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Other);
    let failed_bytes = written.bytes()[before_failure..].to_vec();
    let failed_segment = String::from_utf8_lossy(&failed_bytes).to_string();
    assert!(failed_segment.contains("\x1b[?2026h"));
    assert!(
        failed_segment.len() > "\x1b[?2026h\x1b[?2026l".len(),
        "diff bytes preceded End failure: {failed_segment:?}"
    );
    assert_eq!(
        failed_segment.matches("\x1b[?2026l").count(),
        1,
        "best-effort retry closes the synchronized update: {failed_segment:?}"
    );
    pump(&mut term, &written, &mut seen);

    let before_retries = written.bytes().len();
    assert!(sink.live(&["AFTER-END-FAIL".to_string()]).is_err());
    assert!(sink.live(&["NO-RECOVERY".to_string()]).is_err());
    assert!(sink.resize(28, 8).is_err());
    assert_eq!(written.bytes().len(), before_retries);

    sink.finish().unwrap();
    pump(&mut term, &written, &mut seen);
    let cleanup = String::from_utf8_lossy(&written.bytes()[before_retries..]).to_string();
    assert!(!cleanup.contains("NO-RECOVERY"));
    assert!(!cleanup.contains("AFTER-END-FAIL"));
    assert!(cleanup.contains("\x1b[?25h"));
    assert!(!term.synchronized_open);
    assert!(!term.synchronized_unbalanced);
}

#[test]
fn synchronized_flush_failure_closes_sink_and_rejects_retries() {
    let written = SharedWriter::default();
    let (failing, fail_next_flush) = FailFlushWriter::new(written.clone());
    let mut term = Terminal::new(28, 8);
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(failing, 8, 28, 8).unwrap();
    sink.live(&["BEFORE-FLUSH".to_string()]).unwrap();
    pump(&mut term, &written, &mut seen);

    let before_failure = written.bytes().len();
    *fail_next_flush.lock().unwrap() = true;
    let error = sink.live(&["AFTER-FLUSH-FAIL".to_string()]).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Other);
    let failed_segment = String::from_utf8_lossy(&written.bytes()[before_failure..]).to_string();
    assert!(failed_segment.contains("\x1b[?2026h"));
    assert!(failed_segment.contains("\x1b[?2026l"));
    assert!(
        failed_segment.len() > "\x1b[?2026h\x1b[?2026l".len(),
        "diff bytes preceded flush failure: {failed_segment:?}"
    );
    pump(&mut term, &written, &mut seen);
    assert!(!term.synchronized_open);
    assert!(!term.synchronized_unbalanced);

    let before_retries = written.bytes().len();
    assert!(sink.live(&["AFTER-FLUSH-FAIL".to_string()]).is_err());
    assert!(sink.live(&["NO-RECOVERY".to_string()]).is_err());
    assert!(sink.resize(28, 8).is_err());
    assert!(sink.commit(&[]).is_err());
    assert_eq!(written.bytes().len(), before_retries);

    sink.finish().unwrap();
    pump(&mut term, &written, &mut seen);
    let cleanup = String::from_utf8_lossy(&written.bytes()[before_retries..]).to_string();
    assert!(!cleanup.contains("NO-RECOVERY"));
    assert!(!cleanup.contains("AFTER-FLUSH-FAIL"));
    assert!(cleanup.contains("\x1b[?25h"));
    assert!(!term.synchronized_open);
    assert!(!term.synchronized_unbalanced);
}
