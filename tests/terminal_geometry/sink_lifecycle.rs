use super::*;

#[test]
fn drop_without_finish_restores_mouse_cursor_colours_and_balances_sync() {
    let writer = SharedWriter::default();
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 4, 40, 12).unwrap();
    sink.set_pointer_capture(true).unwrap();
    sink.live(&["live frame".to_string()]).unwrap();
    drop(sink);

    let bytes = writer.bytes();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    assert_eq!(count_in(&bytes, MOUSE_ON), 1, "pointer capture was enabled");
    assert_eq!(
        count_in(&bytes, MOUSE_OFF),
        1,
        "pointer capture restored on drop"
    );
    let begins = count_in(&bytes, SYNC_BEGIN);
    assert!(begins > 0, "a synchronized update was opened");
    assert_eq!(
        begins,
        count_in(&bytes, SYNC_END),
        "synchronized updates balanced"
    );
    let tail = &text[text.rfind(MOUSE_OFF).unwrap()..];
    assert!(
        tail.contains("\x1b[0m"),
        "colours reset after mouse off: {tail:?}"
    );
    assert!(
        tail.contains(SHOW_CURSOR),
        "cursor shown after mouse off: {tail:?}"
    );
}

#[test]
fn finish_then_drop_writes_restore_bytes_once() {
    let writer = SharedWriter::default();
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 4, 40, 12).unwrap();
    sink.set_pointer_capture(true).unwrap();
    sink.live(&["live frame".to_string()]).unwrap();
    sink.finish().unwrap();
    let after_finish = writer.bytes();
    assert_eq!(count_in(&after_finish, MOUSE_OFF), 1);
    assert_eq!(count_in(&after_finish, SHOW_CURSOR), 1);

    sink.finish().unwrap();
    drop(sink);
    assert_eq!(
        writer.bytes(),
        after_finish,
        "a second finish and a drop after finish write nothing"
    );
}

/// Quitting leaves the shell prompt on column 0 of a new row below the final
/// live frame, once: the last composer row is not where the prompt lands.
#[test]
fn finish_leaves_the_cursor_on_a_new_row_below_the_frame_once() {
    let writer = SharedWriter::default();
    let mut term = Terminal::new(40, 12);
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 4, 40, 12).unwrap();
    sink.commit(&["history row".to_string()]).unwrap();
    sink.live(&["live row".to_string(), "> composer".to_string()])
        .unwrap();
    sink.finish().unwrap();
    term.feed(&writer.bytes());

    let rows = term.main.text_rows();
    let composer = rows
        .iter()
        .position(|row| row.contains("> composer"))
        .expect("composer row drawn");
    assert_eq!((term.main.x, term.main.y), (0, composer + 1), "{rows:?}");
    assert_eq!(
        row_trim(&term.main.grid[composer + 1]),
        "",
        "new row is empty"
    );

    let after_finish = writer.bytes();
    sink.finish().unwrap();
    drop(sink);
    assert_eq!(
        writer.bytes(),
        after_finish,
        "a second finish writes nothing"
    );
}

/// The same after an error: the sink is dropped without `finish`, and the
/// prompt still lands below the frame, once.
#[test]
fn dropping_after_an_error_leaves_the_cursor_below_the_frame_once() {
    let writer = SharedWriter::default();
    let mut term = Terminal::new(40, 12);
    let mut sink = RatatuiSink::new_with_size(writer.clone(), 4, 40, 12).unwrap();
    sink.live(&["live row".to_string(), "> composer".to_string()])
        .unwrap();
    drop(sink);
    term.feed(&writer.bytes());

    let rows = term.main.text_rows();
    let composer = rows
        .iter()
        .position(|row| row.contains("> composer"))
        .expect("composer row drawn");
    assert_eq!((term.main.x, term.main.y), (0, composer + 1), "{rows:?}");
}

#[test]
fn failing_operation_returns_error_and_restores_exactly_once() {
    for fail in [
        FailOn::Live,
        FailOn::Commit,
        FailOn::Resize,
        FailOn::PointerCapture,
    ] {
        let writer = SharedWriter::default();
        let mut sink = FailingSink {
            inner: RatatuiSink::new_with_size(writer.clone(), 4, 40, 12).unwrap(),
            fail,
        };
        let error = drive(&mut sink).expect_err("the injected operation must fail");
        assert!(
            error.to_string().contains(&format!("{fail:?}")),
            "{fail:?}: {error}"
        );
        drop(sink);
        assert_eq!(
            count_in(&writer.bytes(), SHOW_CURSOR),
            1,
            "{fail:?}: restoration ran exactly once"
        );
    }
}

#[test]
fn unwinding_past_a_sink_with_pointer_capture_restores_once() {
    let writer = SharedWriter::default();
    let captured = writer.clone();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let mut sink = RatatuiSink::new_with_size(captured, 4, 40, 12).unwrap();
        sink.set_pointer_capture(true).unwrap();
        sink.live(&["live frame".to_string()]).unwrap();
        panic!("simulated failure");
    }));
    assert!(result.is_err());
    let bytes = writer.bytes();
    assert_eq!(count_in(&bytes, MOUSE_OFF), 1);
    assert_eq!(count_in(&bytes, SHOW_CURSOR), 1);
}
