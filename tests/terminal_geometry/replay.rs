use super::*;

#[test]
fn replay_rebuilds_scrollback_and_visible_rows_across_repeated_resizes() {
    let writer = SharedWriter::default();
    let mut term = Terminal::new(42, 9);
    for index in 0..3 {
        term.scrollback.push(format!("SHELL-SAVED-{index:02}"));
    }
    term.feed(b"SHELL-VISIBLE-0\r\nSHELL-VISIBLE-1");
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 9, 42, 9).unwrap();
    pump(&mut term, &writer, &mut seen);
    assert!(
        !term.main_text().contains("SHELL-VISIBLE"),
        "startup clear removes visible pre-launch shell output"
    );
    assert_eq!(occurrences(&term.main_text(), "SHELL-SAVED-00"), 1);

    let ordinary_from = writer.bytes().len();
    sink.commit(&["M-ORDINARY-00".to_string()]).unwrap();
    let ordinary = writer.bytes()[ordinary_from..].to_vec();
    assert_eq!(
        replay_clear_count(&ordinary),
        0,
        "ordinary commits do not emit replay clears"
    );
    sink.live(&["LIVE-REPLAY-A".to_string(), "LIVE-REPLAY-B".to_string()])
        .unwrap();
    pump(&mut term, &writer, &mut seen);

    let stages: [(u16, u16); 8] = [
        (42, 9),
        (30, 7),
        (18, 6),
        (18, 4),
        (18, 8),
        (36, 8),
        (20, 5),
        (44, 9),
    ];
    let markers = [
        "M-REPLAY-00",
        "M-REPLAY-01",
        "M-REPLAY-02",
        "M-REPLAY-03",
        "M-REPLAY-04",
        "LIVE-REPLAY-A",
        "LIVE-REPLAY-B",
    ];
    let mut previous = (42u16, 9u16);
    for &(width, height) in &stages {
        if (width, height) != previous {
            term.resize(width as usize, height as usize);
            sink.resize(width, height).unwrap();
            pump(&mut term, &writer, &mut seen);
            previous = (width, height);
        }
        let before = writer.bytes().len();
        let rows = wrapped_replay_rows(width, 5);
        sink.replace_styled(&rows).unwrap();
        pump(&mut term, &writer, &mut seen);
        let segment = writer.bytes()[before..].to_vec();
        assert_eq!(
            replay_clear_count(&segment),
            1,
            "one replay clear at {width}x{height}"
        );
        let emitted = String::from_utf8_lossy(&segment);
        assert!(emitted.contains("\x1b[?2026h"));
        assert!(emitted.contains("\x1b[?2026l"));
        assert!(
            !emitted.contains("SHELL-SAVED"),
            "pre-launch shell markers are never replayed as Mote rows"
        );
        let text = term.main_text();
        assert!(
            !text.contains("SHELL-SAVED"),
            "supported purge clears pre-launch shell scrollback at {width}x{height}: {text:?}"
        );
        assert!(
            !text.contains("M-ORDINARY-00"),
            "replay replaces earlier ordinary commits at {width}x{height}: {text:?}"
        );
        assert_once_in_order(&text, &markers);
        if (width, height) == (18, 4) {
            let saved = term.scrollback.join("\n");
            let visible = term.main.text_rows().join("\n");
            assert!(
                saved.contains("M-REPLAY-00"),
                "small-screen replay leaves replayed transcript in native scrollback: {saved:?}"
            );
            assert_eq!(occurrences(&saved, "M-REPLAY-00"), 1);
            assert!(visible.contains("xyz"), "{visible:?}");
            assert!(saved.contains("M-REPLAY-04"), "{saved:?}");
            assert!(visible.contains("LIVE-REPLAY-A"), "{visible:?}");
            assert!(visible.contains("LIVE-REPLAY-B"));
        }
    }

    term.feed(&writer.bytes()[seen..]);
    assert_eq!(replay_clear_count(&writer.bytes()), stages.len());
    assert!(
        term.synchronized_updates >= stages.len(),
        "each replay is a synchronized update: updates={} stages={}",
        term.synchronized_updates,
        stages.len()
    );
    assert!(!term.synchronized_open);
    assert!(!term.synchronized_unbalanced);
    assert!(term.scrollback.is_empty());
    let rows = term.main.text_rows();
    assert_eq!(rows[0].trim(), format!("M-REPLAY-00 {}", "xyz".repeat(8)));
    assert_eq!(rows[4].trim(), format!("M-REPLAY-04 {}", "xyz".repeat(8)));
    assert_eq!(rows[5].trim(), "LIVE-REPLAY-A");
    assert_eq!(rows[6].trim(), "LIVE-REPLAY-B");
    assert!(rows[7].trim().is_empty());
    assert!(rows[8].trim().is_empty());
    assert!(!term.main_text().contains("SHELL"));
    assert_eq!(
        occurrences(&String::from_utf8_lossy(&writer.bytes()), "SHELL"),
        0
    );
    assert!(!String::from_utf8_lossy(&writer.bytes()).contains("\x1b[6n"));
}

#[test]
fn replay_empty_transcript_clears_history_then_clears_empty_live_frame() {
    let writer = SharedWriter::default();
    let mut term = Terminal::new(28, 6);
    term.scrollback.push("SHELL-SAVED-0".to_string());
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 6, 28, 6).unwrap();
    sink.commit(&["OLD-HISTORY-0".to_string()]).unwrap();
    sink.commit(&["OLD-HISTORY-1".to_string()]).unwrap();
    sink.live(&["LIVE-EMPTY-A".to_string(), "LIVE-EMPTY-B".to_string()])
        .unwrap();
    pump(&mut term, &writer, &mut seen);

    let before = writer.bytes().len();
    sink.replace_styled(&[]).unwrap();
    pump(&mut term, &writer, &mut seen);
    let segment = writer.bytes()[before..].to_vec();
    assert_eq!(replay_clear_count(&segment), 1);
    let rows = term.main.text_rows();
    assert_eq!(rows[0].trim(), "LIVE-EMPTY-A");
    assert_eq!(rows[1].trim(), "LIVE-EMPTY-B");
    assert!(rows[2..].iter().all(|row| row.trim().is_empty()));
    let text = term.main_text();
    assert!(!text.contains("OLD-HISTORY"));
    assert!(!text.contains("SHELL-SAVED"));

    sink.live(&[]).unwrap();
    let before = writer.bytes().len();
    sink.replace_styled(&[]).unwrap();
    pump(&mut term, &writer, &mut seen);
    assert_eq!(replay_clear_count(&writer.bytes()[before..]), 1);
    assert!(
        term.main
            .text_rows()
            .iter()
            .all(|row| row.trim().is_empty())
    );
    assert!(term.scrollback.is_empty());
    sink.finish().unwrap();
    term.feed(&writer.bytes()[seen..]);
    assert!(!term.synchronized_open);
    assert!(!term.synchronized_unbalanced);
}

#[test]
fn replay_keeps_live_frame_at_the_bottom_when_the_transcript_is_short() {
    let writer = SharedWriter::default();
    let mut term = Terminal::new(30, 8);
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 8, 30, 8).unwrap();
    let rows = (0..6)
        .map(|index| format!("OLD-{index:02}"))
        .collect::<Vec<_>>();
    sink.commit(&rows).unwrap();
    sink.live(&["LIVE-A".to_string(), "LIVE-B".to_string()])
        .unwrap();
    pump(&mut term, &writer, &mut seen);
    assert_eq!(term.main.text_rows()[7].trim(), "LIVE-B");

    // A transient taller frame (such as an open menu) pushes the live frame
    // off the bottom; the composer was still bottom-anchored before it.
    sink.live(&[
        "MENU-0".to_string(),
        "MENU-1".to_string(),
        "LIVE-A".to_string(),
        "LIVE-B".to_string(),
    ])
    .unwrap();
    pump(&mut term, &writer, &mut seen);
    sink.live(&["LIVE-A".to_string(), "LIVE-B".to_string()])
        .unwrap();
    pump(&mut term, &writer, &mut seen);

    let rebuilt = [StyledLine::plain("SHORT-A"), StyledLine::plain("SHORT-B")];
    sink.replace_styled(&rebuilt).unwrap();
    pump(&mut term, &writer, &mut seen);
    let screen = term.main.text_rows();
    assert!(
        screen[..4].iter().all(|row| row.trim().is_empty()),
        "rows above the short replay are blank: {screen:?}"
    );
    assert_eq!(screen[4].trim(), "SHORT-A");
    assert_eq!(screen[5].trim(), "SHORT-B");
    assert_eq!(screen[6].trim(), "LIVE-A");
    assert_eq!(screen[7].trim(), "LIVE-B");
    assert!(term.scrollback.is_empty());

    sink.replace_styled(&[]).unwrap();
    pump(&mut term, &writer, &mut seen);
    let screen = term.main.text_rows();
    assert!(
        screen[..6].iter().all(|row| row.trim().is_empty()),
        "an empty replay keeps the live frame at the bottom: {screen:?}"
    );
    assert_eq!(screen[6].trim(), "LIVE-A");
    assert_eq!(screen[7].trim(), "LIVE-B");
    assert!(term.scrollback.is_empty());
}

#[test]
fn replacement_draws_the_final_live_frame_at_the_bottom() {
    let writer = SharedWriter::default();
    let mut term = Terminal::new(30, 8);
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 8, 30, 8).unwrap();
    let tall = ["TALL-A", "TALL-B", "TALL-C", "TALL-D"]
        .into_iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>();
    sink.commit(&[
        "OLD-00".to_string(),
        "OLD-01".to_string(),
        "OLD-02".to_string(),
        "OLD-03".to_string(),
    ])
    .unwrap();
    sink.live(&tall).unwrap();
    pump(&mut term, &writer, &mut seen);
    assert_eq!(term.main.text_rows()[7].trim(), "TALL-D");

    let rebuilt = [StyledLine::plain("SHORT-A"), StyledLine::plain("SHORT-B")];
    let live = [StyledLine::plain("LIVE-A"), StyledLine::plain("LIVE-B")];
    let live_plain = ["LIVE-A".to_string(), "LIVE-B".to_string()];
    sink.replace_styled_with_live(&rebuilt, &live).unwrap();
    pump(&mut term, &writer, &mut seen);
    let screen = term.main.text_rows();
    assert!(
        screen[..4].iter().all(|row| row.trim().is_empty()),
        "rows above the short replay are blank: {screen:?}"
    );
    assert_eq!(screen[4].trim(), "SHORT-A");
    assert_eq!(screen[5].trim(), "SHORT-B");
    assert_eq!(screen[6].trim(), "LIVE-A");
    assert_eq!(screen[7].trim(), "LIVE-B");

    // The loop's following live effect sees the same frame and draws nothing.
    let before = writer.bytes().len();
    sink.live(&live_plain).unwrap();
    pump(&mut term, &writer, &mut seen);
    assert_eq!(writer.bytes().len(), before);
    assert_eq!(term.main.text_rows(), screen);
}

#[test]
fn replay_write_failure_restores_terminal_modes_without_querying_cursor() {
    let written = SharedWriter::default();
    let (failing, fail_at) = FailOnceWriter::new(written.clone());
    let mut term = Terminal::new(28, 6);
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(failing, 6, 28, 6).unwrap();
    sink.set_pointer_capture(true).unwrap();
    sink.commit(&["OLD-ROW".to_string()]).unwrap();
    sink.live(&["LIVE-FAIL".to_string()]).unwrap();
    pump(&mut term, &written, &mut seen);

    let before = written.bytes().len();
    let updates_before = term.synchronized_updates;
    *fail_at.lock().unwrap() = Some(before + b"\x1b[?2026h".len() + REPLAY_CLEAR.len());
    let error = sink
        .replace_styled(&[StyledLine::plain("M-REPLAY-00".to_string())])
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Other);
    pump(&mut term, &written, &mut seen);

    let bytes = written.bytes();
    let residue = String::from_utf8_lossy(&bytes[before..]);
    assert_eq!(replay_clear_count(&bytes[before..]), 1);
    assert!(residue.contains("\x1b[?2026l"));
    assert!(residue.contains("\x1b[?1006l"));
    assert!(residue.contains("\x1b[?25h"));
    assert!(!residue.contains("\x1b[6n"));
    assert!(
        term.synchronized_updates == updates_before + 1
            && !term.synchronized_open
            && !term.synchronized_unbalanced,
        "failed replay closes its synchronized update: updates={} open={} unbalanced={} residue={:?}",
        term.synchronized_updates,
        term.synchronized_open,
        term.synchronized_unbalanced,
        residue
    );
    let rejected_before = written.bytes().len();
    assert!(
        sink.replace_styled(&[StyledLine::plain("M-REPLAY-NO-RETRY".to_string())])
            .is_err()
    );
    assert!(sink.live(&["NO-LIVE-RECOVERY".to_string()]).is_err());
    assert!(sink.resize(28, 6).is_err());
    assert_eq!(
        written.bytes().len(),
        rejected_before,
        "closed sink rejects all rendering without emitting bytes"
    );
    sink.finish().unwrap();
    pump(&mut term, &written, &mut seen);
    assert!(!term.synchronized_open);
    assert!(!term.synchronized_unbalanced);
    assert!(!String::from_utf8_lossy(&written.bytes()).contains("\x1b[6n"));
}

#[test]
fn replay_on_terminal_ignoring_scrollback_purge_records_duplicates_not_shell_rows() {
    let writer = SharedWriter::default();
    let mut term = Terminal::new(24, 5);
    term.ignore_scrollback_purge();
    term.scrollback.push("SHELL-SAVED-0".to_string());
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 5, 24, 5).unwrap();
    let rows = [
        "M-REPLAY-00".to_string(),
        "M-REPLAY-01".to_string(),
        "M-REPLAY-02".to_string(),
        "M-REPLAY-03".to_string(),
        "M-REPLAY-04".to_string(),
        "M-REPLAY-05".to_string(),
    ];
    sink.commit(&rows).unwrap();
    pump(&mut term, &writer, &mut seen);

    let before = writer.bytes().len();
    let styled_rows = rows
        .iter()
        .map(|row| StyledLine::plain(row.clone()))
        .collect::<Vec<_>>();
    sink.replace_styled(&styled_rows).unwrap();
    pump(&mut term, &writer, &mut seen);
    let replay_bytes = writer.bytes();
    let segment = String::from_utf8_lossy(&replay_bytes[before..]);
    assert_eq!(replay_clear_count(&replay_bytes[before..]), 1);
    assert!(term.saw_purge_scrollback);
    assert!(
        !segment.contains("SHELL-SAVED"),
        "the unsupported purge never replays pre-launch shell output"
    );
    let saved = term.scrollback.join("\n");
    assert_eq!(
        occurrences(&saved, "SHELL-SAVED-0"),
        1,
        "terminal ignored 3J so pre-launch saved shell marker remains: {saved:?}"
    );
    assert!(
        occurrences(&term.main_text(), "M-REPLAY-00") > 1,
        "without 3J, old saved transcript stays duplicated by replay: {:?}",
        term.main_text()
    );
    assert!(!String::from_utf8_lossy(&writer.bytes()).contains("SHELL-SAVED"));
}

#[test]
fn replay_on_terminal_ignoring_visible_clear_leaves_tail_but_never_replays_shell() {
    let writer = SharedWriter::default();
    let mut term = Terminal::new(24, 6);
    term.ignore_visible_clear();
    term.scrollback.push("SHELL-SAVED-0".to_string());
    term.feed(b"SHELL-VISIBLE-0\r\nSHELL-VISIBLE-1\r\nSHELL-VISIBLE-2\r\nSHELL-VISIBLE-3");
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 6, 24, 6).unwrap();
    sink.commit(&["OLD-00".to_string(), "OLD-01".to_string()])
        .unwrap();
    pump(&mut term, &writer, &mut seen);

    let before = writer.bytes().len();
    sink.replace_styled(&[StyledLine::plain("M-REPLAY-00")])
        .unwrap();
    pump(&mut term, &writer, &mut seen);
    let replay_bytes = writer.bytes();
    let segment = String::from_utf8_lossy(&replay_bytes[before..]);
    assert_eq!(replay_clear_count(&replay_bytes[before..]), 1);
    assert!(term.saw_purge_scrollback);
    assert!(
        term.scrollback.is_empty(),
        "3J still purges saved shell rows"
    );
    assert!(
        !segment.contains("SHELL-VISIBLE"),
        "terminal's leftover shell rows are not replay input"
    );
    let visible = term.main.text_rows().join("\n");
    assert!(visible.contains("M-REPLAY-00"));
    assert!(
        visible.contains("OLD-01") && visible.contains("SHELL-VISIBLE-2"),
        "without 2J, old visible rows below the replay remain on screen: {visible:?}"
    );
    assert!(!String::from_utf8_lossy(&writer.bytes()).contains("SHELL-"));
}

#[test]
fn explicit_visible_only_replay_keeps_newest_rows_above_live_without_scrolling_saved_rows() {
    let writer = SharedWriter::default();
    let mut term = Terminal::new(24, 6);
    term.scrollback.push("SHELL-SAVED-0".to_string());
    term.feed(b"SHELL-VISIBLE-0\r\nSHELL-VISIBLE-1");
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 2, 24, 6)
        .unwrap()
        .with_scrollback_purge(false);
    sink.commit(&[
        "OLD-00".to_string(),
        "OLD-01".to_string(),
        "OLD-02".to_string(),
    ])
    .unwrap();
    sink.live(&["LIVE-OLD-A".to_string(), "LIVE-OLD-B".to_string()])
        .unwrap();
    pump(&mut term, &writer, &mut seen);
    assert!(!term.main_text().contains("SHELL-VISIBLE"));
    assert!(term.main_text().contains("OLD-00"));
    let saved_before = term.scrollback.clone();
    assert_eq!(saved_before, vec!["SHELL-SAVED-0".to_string()]);

    sink.live(&["LIVE-A".to_string(), "LIVE-B".to_string()])
        .unwrap();
    pump(&mut term, &writer, &mut seen);
    let before = writer.bytes().len();
    let rows = (0..7)
        .map(|index| StyledLine::plain(format!("M-REPLAY-{index:02}")))
        .collect::<Vec<_>>();
    sink.replace_styled(&rows).unwrap();
    pump(&mut term, &writer, &mut seen);

    let replay_bytes = writer.bytes();
    let segment = String::from_utf8_lossy(&replay_bytes[before..]);
    assert!(segment.contains("\x1b[2J"));
    assert!(
        !segment.contains("\x1b[3J"),
        "known non-purging replay must omit scrollback purge: {segment:?}"
    );
    assert!(segment.contains("\x1b[?2026h") && segment.contains("\x1b[?2026l"));
    assert!(!term.saw_purge_scrollback);
    assert_eq!(
        term.scrollback, saved_before,
        "visible-only replay must not scroll old rows or new duplicates into saved history"
    );

    let visible = term.main.text_rows().join("\n");
    let rows = term.main.text_rows();
    for (index, expected) in ["M-REPLAY-03", "M-REPLAY-04", "M-REPLAY-05", "M-REPLAY-06"]
        .iter()
        .enumerate()
    {
        assert_eq!(rows[index].trim(), *expected);
    }
    assert_eq!(rows[4].trim(), "LIVE-A");
    assert_eq!(rows[5].trim(), "LIVE-B");
    assert!(!visible.contains("OLD-"));
    assert!(!visible.contains("SHELL-"));

    let text = term.main_text();
    assert_once_in_order(
        &text,
        &[
            "SHELL-SAVED-0",
            "M-REPLAY-03",
            "M-REPLAY-04",
            "M-REPLAY-05",
            "M-REPLAY-06",
            "LIVE-A",
            "LIVE-B",
        ],
    );
    for omitted in [
        "M-REPLAY-00",
        "M-REPLAY-01",
        "M-REPLAY-02",
        "OLD-00",
        "SHELL-VISIBLE",
        "LIVE-OLD",
    ] {
        assert_eq!(
            occurrences(&text, omitted),
            0,
            "{omitted} present: {text:?}"
        );
    }
}

#[test]
fn final_response_streaming_commit_keeps_answer_tail_above_short_live_frame() {
    let writer = SharedWriter::default();
    let mut term = Terminal::new(32, 10);
    let mut seen = 0;
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 10, 32, 10).unwrap();

    // Pre-existing transcript: messages plus a tool call/result.
    sink.commit_styled(&[StyledLine::plain("PRE-USER-MESSAGE")])
        .unwrap();
    sink.commit_styled(&[StyledLine::plain("PRE-ASSISTANT-REPLY")])
        .unwrap();
    sink.commit_styled(&[StyledLine::plain("TOOL-CALL-READ-FILE")])
        .unwrap();
    sink.commit_styled(&[StyledLine::plain("TOOL-RESULT-OK")])
        .unwrap();

    // Final answer streams in with a paragraph taller than the viewport,
    // growing from a short preview to the clipped live frame.
    let paragraph = format!(
        "FINAL-PARA-START {} FINAL-PARA-END",
        "overflow words ".repeat(24)
    );
    let paragraph_rows = wrap_styled_line(&StyledLine::plain(paragraph), 32);
    assert!(
        paragraph_rows.len() > 10,
        "final paragraph must exceed the viewport: {}",
        paragraph_rows.len()
    );
    let mut final_rows = vec![StyledLine::plain("FINAL-ANSWER-HEADER")];
    final_rows.extend(paragraph_rows);
    final_rows.push(StyledLine::plain("FINAL-ANSWER-TAIL"));
    sink.live_styled(&final_rows[..2]).unwrap();
    pump(&mut term, &writer, &mut seen);
    sink.live_styled(&final_rows[..5]).unwrap();
    pump(&mut term, &writer, &mut seen);
    sink.live_styled(&final_rows).unwrap();
    pump(&mut term, &writer, &mut seen);

    // Final answer accepted: commit it and replace the preview with the
    // short composer live frame in one sink operation.
    let composer = ["COMPOSER-PROMPT", "COMPOSER-STATUS"]
        .into_iter()
        .map(StyledLine::plain)
        .collect::<Vec<_>>();
    sink.commit_styled_with_live(std::slice::from_ref(&final_rows), &composer)
        .unwrap();
    pump(&mut term, &writer, &mut seen);

    let expected_visible = final_rows
        .iter()
        .skip(final_rows.len() - 8)
        .map(|line| line.plain_text().trim().to_string())
        .chain(
            composer
                .iter()
                .map(|line| line.plain_text().trim().to_string()),
        )
        .collect::<Vec<_>>();
    let visible = term
        .main
        .text_rows()
        .iter()
        .map(|row| row.trim().to_string())
        .collect::<Vec<_>>();
    assert_eq!(
        visible, expected_visible,
        "committed final answer tail must stay directly above the short live frame with no blank jump rows"
    );

    // A later short answer streams and commits without disturbing the
    // retained transcript or leaving gaps between history and live rows.
    let short_rows = [
        StyledLine::plain("SHORT-ANSWER-START"),
        StyledLine::plain("SHORT-ANSWER-END"),
    ];
    sink.live_styled(&short_rows[..1]).unwrap();
    pump(&mut term, &writer, &mut seen);
    sink.live_styled(&short_rows).unwrap();
    pump(&mut term, &writer, &mut seen);
    sink.commit_styled_with_live(&[short_rows.to_vec()], &composer)
        .unwrap();
    pump(&mut term, &writer, &mut seen);

    let expected_visible = final_rows
        .iter()
        .skip(final_rows.len() - 6)
        .map(|line| line.plain_text().trim().to_string())
        .chain(
            short_rows
                .iter()
                .map(|line| line.plain_text().trim().to_string()),
        )
        .chain(
            composer
                .iter()
                .map(|line| line.plain_text().trim().to_string()),
        )
        .collect::<Vec<_>>();
    let visible = term
        .main
        .text_rows()
        .iter()
        .map(|row| row.trim().to_string())
        .collect::<Vec<_>>();
    assert_eq!(
        visible, expected_visible,
        "short answer transition must keep committed rows contiguous above the live frame"
    );

    let text = term.main_text();
    assert_once_in_order(
        &text,
        &[
            "PRE-USER-MESSAGE",
            "PRE-ASSISTANT-REPLY",
            "TOOL-CALL-READ-FILE",
            "TOOL-RESULT-OK",
            "FINAL-ANSWER-HEADER",
            "FINAL-PARA-START",
            "FINAL-PARA-END",
            "FINAL-ANSWER-TAIL",
            "SHORT-ANSWER-START",
            "SHORT-ANSWER-END",
            "COMPOSER-PROMPT",
            "COMPOSER-STATUS",
        ],
    );
    assert!(!term.saw_purge_scrollback);
}
