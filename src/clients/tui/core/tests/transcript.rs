use super::*;

#[test]
fn stable_blocks_commit_once_and_acceptance_finishes_once() {
    let mut core = TerminalCore::new(40, 12);
    let _ = core.on_attached(idle_snapshot(1));
    let token = PageToken {
        purpose: PagePurpose::CatchUp,
        session: Some("s1".to_string()),
        through: 1,
        cursor: 1,
    };
    let _ = core.on_page(
        &token,
        Ok(Page {
            records: vec![user(1, "q")],
            next: None,
        }),
    );
    let preview = |text: &str| LiveEvent::Preview {
        turn: 7,
        step: 1,
        attempt: 1,
        preview: Preview::Text(text.to_string()).into(),
    };
    let e1 = core.on_live(preview("First block.\n\nSecond block is ope"));
    assert_eq!(commits(&e1), vec!["", " First block."]);
    let e2 = core.on_live(preview("First block.\n\nSecond block is open"));
    assert!(commits(&e2).is_empty(), "stable block must not reprint");
    let e3 = core.on_live(LiveEvent::Accepted {
        turn: 7,
        record: Record {
            pos: 2,
            entry: Entry::Assistant(Reply {
                thinking: String::new(),
                sources: Vec::new(),
                effort: None,
                replay: None,

                usage: None,
                metadata: None,
                text: "First block.\n\nSecond block is open".to_string(),
                calls: vec![Call {
                    id: "c1".into(),
                    name: "read".into(),
                    args: "{}".into(),
                }],
            }),
        },
    });
    assert_eq!(
        commits(&e3),
        vec!["", " Second block is open", "", " · read"]
    );
    let e4 = core.on_live(LiveEvent::Completed {
        turn: 7,
        through: 2,
    });
    assert!(commits(&e4).is_empty(), "completion must not double-print");
    assert!(
        commits(&core.take_notice_effects()).is_empty(),
        "routine completion posts no notice"
    );
    assert!(
        !core.live_frame().iter().any(|line| line.trim() == "done"),
        "routine completion must not render a done marker"
    );
}

#[test]
fn retry_marks_printed_output_but_live_indicator_only_before_printing() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    // Retry before anything printed: live indicator only.
    let effects = core.on_live(LiveEvent::Retrying {
        turn: 3,
        step: 1,
        attempt: 2,
        wait: None,
    });
    assert!(commits(&effects).is_empty());
    assert!(
        !core.live_frame().iter().any(|l| l.contains("retrying")),
        "the native look shows no retry progress row"
    );
    // Print a stable block, then retry: marker below it, fresh preview.
    let preview = |text: &str| LiveEvent::Preview {
        turn: 3,
        step: 1,
        attempt: 2,
        preview: Preview::Text(text.to_string()).into(),
    };
    let _ = core.on_live(preview("kept block\n\nopen tail"));
    let effects = core.on_live(LiveEvent::Retrying {
        turn: 3,
        step: 1,
        attempt: 3,
        wait: None,
    });
    // Gap row, then the notice.
    assert_eq!(commits(&effects).len(), 2);
    assert!(commits(&effects)[1].contains("discarded"));
    assert!(!core.live_frame().iter().any(|l| l.contains("open tail")));
}

#[test]
fn failed_turn_discards_unprinted_preview_and_marks_printed() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let _ = core.on_live(LiveEvent::Preview {
        turn: 4,
        step: 1,
        attempt: 1,
        preview: Preview::Text("printed\n\nunfinished tail".to_string()).into(),
    });
    let effects = core.on_live(LiveEvent::Failed {
        turn: 4,
        fault: Fault::Cancelled,
        undelivered: None,
    });
    let committed = commits(&effects);
    // The discarded-preview marker, then the turn-end notice.
    assert_eq!(committed.len(), 3, "{committed:?}");
    assert!(committed[1].contains("interrupted"));
    assert!(committed[2].contains("interrupted"));
    assert!(!core.live_frame().iter().any(|l| l.contains("unfinished")));
    // No working or activity tick remains.
    assert!(!core.wants_tick());
    // Interrupted handler (Phase 3B event) behaves the same way.
    let _ = core.on_live(LiveEvent::Preview {
        turn: 5,
        step: 1,
        attempt: 1,
        preview: Preview::Text("more\n\ntail".to_string()).into(),
    });
    let effects = core.on_interrupted(5, 9, None);
    assert!(
        commits(&effects)
            .iter()
            .any(|line| line.contains("interrupted"))
    );
    assert!(
        !core.live_frame().iter().any(|l| l.contains("interrupted")),
        "the interrupt is a committed notice, not a live row"
    );
}

#[test]
fn resize_rewraps_only_live_and_keeps_source_tracking() {
    let mut core = TerminalCore::new(80, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let preview = |text: &str| LiveEvent::Preview {
        turn: 9,
        step: 1,
        attempt: 1,
        preview: Preview::Text(text.to_string()).into(),
    };
    let e = core.on_live(preview("stable\n\none two three four five six seven"));
    assert_eq!(commits(&e), vec![" stable"]);
    let effects = core.on_input(InputEvent::Resize {
        width: 12,
        height: 12,
    });
    assert!(commits(&effects).is_empty(), "resize never recommits");
    let frame = core.live_frame();
    assert!(
        frame
            .iter()
            .all(|l| l.chars().count() <= 12 || l.contains('▌'))
    );
    // The accepted suffix still prints exactly once after resize.
    let effects = core.on_live(LiveEvent::Accepted {
        turn: 9,
        record: assistant(1, "stable\n\none two three four five six seven"),
    });
    let committed = commits(&effects);
    assert!(!committed.is_empty());
    assert!(committed.iter().all(|l| !l.contains("stable")));
    assert!(committed.join(" ").contains("one two"));
}

#[test]
fn reattach_keeps_a_newer_same_attempt_preview_than_the_snapshot() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let _ = core.on_live(LiveEvent::Preview {
        turn: 5,
        step: 1,
        attempt: 1,
        preview: Preview::Text("first\n\nnewer tail".to_string()).into(),
    });

    let mut snapshot = idle_snapshot(0);
    snapshot.turn = Some(5);
    snapshot.phase = Phase::Executing;
    snapshot.step = 1;
    snapshot.attempt = 1;
    snapshot.partial_reply = "first\n\nold".to_string();
    let _ = core.on_attached(snapshot);

    assert_eq!(core.partial, "first\n\nnewer tail");
}

#[test]
fn short_preview_accepted_prints_once_and_completion_is_silent() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let effects = core.on_live(LiveEvent::Preview {
        turn: 5,
        step: 1,
        attempt: 1,
        preview: Preview::Text("short".to_string()).into(),
    });
    assert!(commits(&effects).is_empty(), "no stable block yet");
    let effects = core.on_live(LiveEvent::Accepted {
        turn: 5,
        record: assistant(1, "short"),
    });
    assert_eq!(
        commits(&effects),
        vec![" short"],
        "accepted reply prints in full exactly once"
    );
    let effects = core.on_live(LiveEvent::Completed {
        turn: 5,
        through: 1,
    });
    assert!(
        commits(&effects).is_empty(),
        "completion must not reprint the tail"
    );
    assert!(!core.live_frame().iter().any(|l| l.contains("short")));
}

#[test]
fn stale_preview_key_does_not_truncate_next_reply_in_same_turn() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let _ = core.on_live(LiveEvent::Preview {
        turn: 5,
        step: 1,
        attempt: 1,
        preview: Preview::Text("first block\n\nopen".to_string()).into(),
    });
    let effects = core.on_live(LiveEvent::Accepted {
        turn: 5,
        record: assistant(1, "first block\n\nopen"),
    });
    assert_eq!(
        commits(&effects),
        vec!["", " open"],
        "only the unprinted suffix"
    );
    // A fresh preview in the same turn starts a new attempt.
    let _ = core.on_live(LiveEvent::Preview {
        turn: 5,
        step: 2,
        attempt: 1,
        preview: Preview::Text("second reply".to_string()).into(),
    });
    let effects = core.on_live(LiveEvent::Accepted {
        turn: 5,
        record: assistant(2, "second reply"),
    });
    assert_eq!(
        commits(&effects),
        vec![" second reply"],
        "second reply is not sliced by the first attempt's offset"
    );
}

#[test]
fn held_catchup_preview_waits_and_completed_does_not_invalidate_page() {
    let mut core = TerminalCore::new(60, 12);
    let effects = core.on_attached(idle_snapshot(2));
    let token = pages(&effects).into_iter().next().unwrap();
    let mut printed = Vec::new();
    let effects = core.on_live(LiveEvent::Preview {
        turn: 5,
        step: 1,
        attempt: 1,
        preview: Preview::Text("block one\n\nblock two\n\n".to_string()).into(),
    });
    printed.extend(commits(&effects));
    assert!(
        printed.is_empty(),
        "preview must not commit ahead of history"
    );
    let effects = core.on_live(LiveEvent::Completed {
        turn: 5,
        through: 3,
    });
    printed.extend(commits(&effects));
    assert!(printed.is_empty());
    // The in-flight page (through = 2) is still valid even though
    // the live bound advanced to 3.
    let effects = core.on_page(
        &token,
        Ok(Page {
            records: vec![user(1, "q"), assistant(2, "hist")],
            next: None,
        }),
    );
    printed.extend(commits(&effects));
    assert_eq!(printed, vec!["", " q", "", "", " hist"]);
    let effects = core.on_live(LiveEvent::Accepted {
        turn: 5,
        record: assistant(3, "block one\n\nblock two\n\n"),
    });
    printed.extend(commits(&effects));
    assert_eq!(
        printed
            .iter()
            .filter(|line| line.trim() == "block one")
            .count(),
        1,
        "accepted preview text prints once, after history: {printed:?}"
    );
    assert!(printed.iter().any(|line| line.trim() == "block two"));
}

#[test]
fn streamed_table_split_header_delimiter_widens_and_matches_accepted() {
    use crate::clients::tui::render::markdown::{MarkdownStyle, render};
    let mut core = TerminalCore::new(40, 14);
    let _ = core.on_attached(idle_snapshot(0));
    let mut committed: Vec<String> = Vec::new();
    // Header arrives; delimiter only partially. Prose commits,
    // the would-be table stays live as prose.
    let effects = core.on_live(LiveEvent::Preview {
        turn: 5,
        step: 1,
        attempt: 1,
        preview: Preview::Text("Result:\n\n| Name | Done |\n| ---".to_string()).into(),
    });
    committed.extend(commits(&effects));
    assert_eq!(committed, vec![" Result:"]);
    // Delimiter completes and rows widen both columns.
    let full = "Result:\n\n| Name | Done |\n|---|---|\n| a | yes |\n| longername | no longer |\n\nDone.\n\nopen";
    let effects = core.on_live(LiveEvent::Preview {
        turn: 5,
        step: 1,
        attempt: 1,
        preview: Preview::Text(
            "Result:\n\n| Name | Done |\n|---|---|\n| a | yes |\n| longername | no longer |"
                .to_string(),
        )
        .into(),
    });
    committed.extend(commits(&effects));
    assert_eq!(committed, vec![" Result:"], "open table stays live");
    let frame = core.live_frame();
    assert!(frame.iter().any(|l| l.contains("longername")));
    assert!(frame.iter().any(|l| l.contains("no longer")));
    // Closing the table (blank line) commits it aligned, once.
    let effects = core.on_live(LiveEvent::Preview {
        turn: 5,
        step: 1,
        attempt: 1,
        preview: Preview::Text(full.to_string()).into(),
    });
    committed.extend(commits(&effects));
    let effects = core.on_live(LiveEvent::Accepted {
        turn: 5,
        record: assistant(1, full),
    });
    committed.extend(commits(&effects));
    let expected: Vec<String> =
        crate::clients::tui::styled::to_plain_lines(&render(full, 40, &MarkdownStyle::default()))
            .into_iter()
            .map(|line| {
                if line.is_empty() {
                    line
                } else {
                    format!(" {line}")
                }
            })
            .collect();
    assert_eq!(
        committed, expected,
        "streamed commits match the accepted Markdown layout exactly once"
    );
    assert_eq!(
        committed.iter().filter(|l| l.trim() == "Result:").count(),
        1
    );
}

#[test]
fn table_resize_before_close_rewraps_live_and_accepted_matches() {
    use crate::clients::tui::render::display_width;
    use crate::clients::tui::render::markdown::{MarkdownStyle, render};
    let mut core = TerminalCore::new(40, 14);
    let _ = core.on_attached(idle_snapshot(0));
    let mut committed: Vec<String> = Vec::new();
    let effects = core.on_live(LiveEvent::Preview {
        turn: 5,
        step: 1,
        attempt: 1,
        preview: Preview::Text("Intro\n\n| Name | Done |\n|---|---|\n| a | yes |".to_string())
            .into(),
    });
    committed.extend(commits(&effects));
    assert_eq!(committed, vec![" Intro"]);
    // Resize narrower before the table closes: no recommit,
    // live table rewraps to the new width.
    let effects = core.on_input(InputEvent::Resize {
        width: 20,
        height: 14,
    });
    assert!(commits(&effects).is_empty());
    let full = "Intro\n\n| Name | Done |\n|---|---|\n| a | yes |\n| longername | no |";
    let _ = core.on_live(LiveEvent::Preview {
        turn: 5,
        step: 1,
        attempt: 1,
        preview: Preview::Text(full.to_string()).into(),
    });
    let frame = core.live_frame();
    assert!(frame.iter().all(|l| display_width(l) <= 20));
    assert!(
        frame.iter().any(|l| l.contains("longernam")),
        "widened cell wraps inside its shrunk column: {frame:?}"
    );
    let effects = core.on_live(LiveEvent::Accepted {
        turn: 5,
        record: assistant(1, full),
    });
    committed.extend(commits(&effects));
    // Rust-drawn prose carries the default one-column gutter, so it wraps
    // within the columns beside it.
    let expected: Vec<String> =
        crate::clients::tui::styled::to_plain_lines(&render(full, 19, &MarkdownStyle::default()))
            .into_iter()
            .map(|line| {
                if line.is_empty() {
                    line
                } else {
                    format!(" {line}")
                }
            })
            .collect();
    assert_eq!(committed, expected);
}

#[test]
fn overflow_reattach_same_preview_after_stable_prefix_does_not_duplicate() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let mut committed: Vec<String> = Vec::new();
    let effects = core.on_live(LiveEvent::Preview {
        turn: 5,
        step: 1,
        attempt: 1,
        preview: Preview::Text("block one\n\nopen tail".to_string()).into(),
    });
    committed.extend(commits(&effects));
    assert_eq!(committed, vec![" block one"]);
    let effects = core.on_live(LiveEvent::Overflow);
    assert_eq!(effects, vec![Effect::Attach]);
    // Fresh snapshot mid-attempt with the actual 1-based
    // step/attempt key: same preview identity, so the stable
    // prefix already printed must not commit again.
    let mut snap = idle_snapshot(0);
    snap.turn = Some(5);
    snap.phase = Phase::Executing;
    snap.step = 1;
    snap.attempt = 1;
    snap.partial_reply = "block one\n\nopen tail".to_string();
    let effects = core.on_attached(snap);
    committed.extend(commits(&effects));
    assert_eq!(committed, vec![" block one"]);
    assert!(core.live_frame().iter().any(|l| l.contains("open tail")));
    // The attempt continues; only the new suffix ever commits.
    let effects = core.on_live(LiveEvent::Preview {
        turn: 5,
        step: 1,
        attempt: 1,
        preview: Preview::Text("block one\n\nopen tail more".to_string()).into(),
    });
    committed.extend(commits(&effects));
    let effects = core.on_live(LiveEvent::Accepted {
        turn: 5,
        record: assistant(1, "block one\n\nopen tail more"),
    });
    committed.extend(commits(&effects));
    assert_eq!(committed, vec![" block one", "", " open tail more"]);
}

#[test]
fn overflow_reattach_after_retry_with_actual_key_does_not_duplicate() {
    // A failed attempt commits its stable block, a retry repeats
    // the text, and an overflow snapshot carrying the retry's
    // actual (turn, step, attempt) key preserves exactly the
    // retry's printed offset — identity is the key, so the
    // repeated text commits once per attempt, never twice for
    // the same attempt.
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let mut committed: Vec<String> = Vec::new();
    let effects = core.on_live(LiveEvent::Preview {
        turn: 5,
        step: 1,
        attempt: 1,
        preview: Preview::Text("hello\n\nworld".to_string()).into(),
    });
    committed.extend(commits(&effects));
    let effects = core.on_live(LiveEvent::Retrying {
        turn: 5,
        step: 1,
        attempt: 2,
        wait: None,
    });
    committed.extend(commits(&effects));
    let effects = core.on_live(LiveEvent::Preview {
        turn: 5,
        step: 1,
        attempt: 2,
        preview: Preview::Text("hello\n\nworld again".to_string()).into(),
    });
    committed.extend(commits(&effects));
    assert_eq!(
        commits(&core.on_live(LiveEvent::Overflow)),
        Vec::<String>::new()
    );
    let mut snap = idle_snapshot(0);
    snap.turn = Some(5);
    snap.phase = Phase::Executing;
    snap.step = 1;
    snap.attempt = 2;
    snap.partial_reply = "hello\n\nworld again".to_string();
    let effects = core.on_attached(snap);
    committed.extend(commits(&effects));
    let effects = core.on_live(LiveEvent::Preview {
        turn: 5,
        step: 1,
        attempt: 2,
        preview: Preview::Text("hello\n\nworld again more".to_string()).into(),
    });
    committed.extend(commits(&effects));
    let effects = core.on_live(LiveEvent::Accepted {
        turn: 5,
        record: assistant(1, "hello\n\nworld again more"),
    });
    committed.extend(commits(&effects));
    assert_eq!(
        committed,
        vec![
            " hello",
            "",
            " ⟳ attempt 1 discarded below this line; retrying",
            "",
            " hello",
            "",
            " world again more"
        ]
    );
}

#[test]
fn overflow_reattach_with_stale_attempt_key_is_not_same_preview() {
    // Prefix compatibility is not identity: a snapshot still
    // reporting attempt 1 (empty-step/attempt style stubs and
    // repeated retry text both match any prefix) must not
    // preserve the tracked attempt-2 preview offset. Source
    // tracking restarts from the snapshot key.
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let mut committed: Vec<String> = Vec::new();
    let effects = core.on_live(LiveEvent::Preview {
        turn: 5,
        step: 1,
        attempt: 2,
        preview: Preview::Text("same text\n\ntail two".to_string()).into(),
    });
    committed.extend(commits(&effects));
    assert_eq!(committed, vec![" same text"]);
    let mut snap = idle_snapshot(0);
    snap.turn = Some(5);
    snap.phase = Phase::Executing;
    snap.step = 1;
    snap.attempt = 1;
    snap.partial_reply = "same text\n\ntail".to_string();
    let effects = core.on_attached(snap);
    committed.extend(commits(&effects));
    // The attempt-2 preview arriving again restarts tracking
    // under its own key: its stable block commits for the new
    // tracked preview instead of being suppressed by the stale
    // attempt-1 snapshot.
    let effects = core.on_live(LiveEvent::Preview {
        turn: 5,
        step: 1,
        attempt: 2,
        preview: Preview::Text("same text\n\ntail two".to_string()).into(),
    });
    committed.extend(commits(&effects));
    assert_eq!(committed, vec![" same text", " same text", " same text"]);
}

#[test]
fn overflow_after_final_accepted_idle_snapshot_catchup_prints_only_suffix() {
    // Overflow lands after the final Accepted entered history
    // but before the consumer read it: the reattach snapshot is
    // idle, and catch-up history contains the accepted reply.
    // The already-printed stable prefix must not repeat; the
    // unrelated user record in between prints in full.
    let mut core = TerminalCore::new(60, 12);
    let effects = core.on_attached(idle_snapshot(1));
    let token = match &effects[0] {
        Effect::Page(token) => token.clone(),
        other => panic!("expected catch-up page, got {other:?}"),
    };
    let effects = core.on_page(
        &token,
        Ok(Page {
            records: vec![user(1, "question")],
            next: None,
        }),
    );
    let mut committed = commits(&effects);
    assert_eq!(committed, vec!["", " question", ""]);
    let effects = core.on_live(LiveEvent::Preview {
        turn: 5,
        step: 1,
        attempt: 1,
        preview: Preview::Text("final answer\n\nopen tail".to_string()).into(),
    });
    committed.extend(commits(&effects));
    assert_eq!(committed, vec!["", " question", "", "", " final answer"]);
    // Accepted entered history at pos 3 (an unrelated user
    // record at pos 2 came first) but was never read live.
    assert_eq!(
        commits(&core.on_live(LiveEvent::Overflow)),
        Vec::<String>::new()
    );
    let effects = core.on_attached(idle_snapshot(3));
    assert!(
        commits(&effects).is_empty(),
        "no duplicate on reattach: {effects:?}"
    );
    let token = match effects.iter().find_map(|effect| match effect {
        Effect::Page(token) => Some(token.clone()),
        _ => None,
    }) {
        Some(token) => token,
        None => panic!("expected catch-up page after idle reattach"),
    };
    let effects = core.on_page(
        &token,
        Ok(Page {
            records: vec![
                user(2, "another"),
                assistant(3, "final answer\n\nopen tail"),
            ],
            next: None,
        }),
    );
    committed.extend(commits(&effects));
    assert_eq!(
        committed,
        vec![
            "",
            " question",
            "",
            "",
            " final answer",
            "",
            "",
            " another",
            "",
            "",
            " open tail"
        ]
    );
    // The retained prefix is spent: a later identical reply
    // prints in full.
    let effects = core.on_live(LiveEvent::Accepted {
        turn: 6,
        record: assistant(4, "final answer\n\nopen tail"),
    });
    committed.extend(commits(&effects));
    assert_eq!(
        committed,
        vec![
            "",
            " question",
            "",
            "",
            " final answer",
            "",
            "",
            " another",
            "",
            "",
            " open tail",
            " final answer",
            "",
            " open tail"
        ]
    );
}

#[test]
fn retained_prefix_with_summary_rows_prints_only_streaming_suffix() {
    let mut core = TerminalCore::new(60, 12);
    let effects = core.on_attached(idle_snapshot(1));
    let token = match &effects[0] {
        Effect::Page(token) => token.clone(),
        other => panic!("expected catch-up page, got {other:?}"),
    };
    let effects = core.on_page(
        &token,
        Ok(Page {
            records: vec![user(1, "question")],
            next: None,
        }),
    );
    let mut committed = commits(&effects);
    let effects = core.on_live(LiveEvent::Preview {
        turn: 5,
        step: 1,
        attempt: 1,
        preview: Preview::Text("final answer\n\nopen tail".to_string()).into(),
    });
    committed.extend(commits(&effects));
    assert_eq!(committed, vec!["", " question", "", "", " final answer"]);
    assert_eq!(
        commits(&core.on_live(LiveEvent::Overflow)),
        Vec::<String>::new()
    );
    let effects = core.on_attached(idle_snapshot(2));
    assert!(
        commits(&effects).is_empty(),
        "no duplicate on reattach: {effects:?}"
    );
    let token = pages(&effects)
        .into_iter()
        .next()
        .expect("catch-up page requested");
    let record = Record {
        pos: 2,
        entry: Entry::Assistant(Reply {
            thinking: String::new(),
            sources: Vec::new(),
            effort: None,
            replay: None,

            usage: None,
            metadata: None,
            text: "final answer\n\nopen tail".to_string(),
            calls: vec![Call {
                id: "c1".to_string(),
                name: "read".to_string(),
                args: "a.rs".to_string(),
            }],
        }),
    };
    let full_summary = styled::from_plain_lines(&[
        "final answer".to_string(),
        String::new(),
        "open tail".to_string(),
    ]);
    let effects = core.on_page_styled(
        &token,
        Ok(Page {
            records: vec![record],
            next: None,
        }),
        Some(vec![(2, full_summary)]),
        None,
    );
    let committed = commits(&effects);
    assert_eq!(committed, vec!["", " open tail"]);
    assert!(
        !committed
            .iter()
            .any(|line| line.contains("→") || line.contains("read")),
        "summary-owned calls are not repeated by the streaming suffix: {committed:?}"
    );
}

#[test]
fn overflow_idle_snapshot_clears_stale_status() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let _ = core.on_live(LiveEvent::Retrying {
        turn: 5,
        step: 1,
        attempt: 2,
        wait: None,
    });
    let _ = core.on_live(LiveEvent::Overflow);
    let effects = core.on_attached(idle_snapshot(0));
    let live = effects.iter().rev().find_map(|effect| match effect {
        Effect::Live(lines) => Some(lines.clone()),
        _ => None,
    });
    let frame = live.unwrap_or_else(|| core.live_frame());
    assert!(
        !frame.iter().any(|line| line.contains("retrying")),
        "stale retrying status cleared on idle reattach: {frame:?}"
    );
}

#[test]
fn retained_prefix_survives_snapshot_with_newer_live_preview() {
    // Overflow after turn 5's Accepted (unread); by reattach a
    // new turn 6 is streaming. Catch-up must suffix-print turn
    // 5's accepted reply via the retained prefix, print older
    // history in full, and keep turn 6's snapshot preview as
    // the live preview.
    let mut core = TerminalCore::new(60, 12);
    let effects = core.on_attached(idle_snapshot(1));
    let token = match &effects[0] {
        Effect::Page(token) => token.clone(),
        other => panic!("expected catch-up page, got {other:?}"),
    };
    let effects = core.on_page(
        &token,
        Ok(Page {
            records: vec![user(1, "question")],
            next: None,
        }),
    );
    let mut committed = commits(&effects);
    let effects = core.on_live(LiveEvent::Preview {
        turn: 5,
        step: 1,
        attempt: 1,
        preview: Preview::Text("turn five\n\nopen tail".to_string()).into(),
    });
    committed.extend(commits(&effects));
    assert_eq!(committed, vec!["", " question", "", "", " turn five"]);
    let _ = core.on_live(LiveEvent::Overflow);
    let mut snap = idle_snapshot(3);
    snap.turn = Some(6);
    snap.phase = Phase::Executing;
    snap.step = 1;
    snap.attempt = 1;
    snap.partial_reply = "next preview".to_string();
    let effects = core.on_attached(snap);
    assert!(
        commits(&effects).is_empty(),
        "no duplicate on reattach: {effects:?}"
    );
    assert!(
        core.live_frame()
            .iter()
            .any(|line| line.contains("next preview")),
        "snapshot live preview adopted: {:?}",
        core.live_frame()
    );
    let token = match effects.iter().find_map(|effect| match effect {
        Effect::Page(token) => Some(token.clone()),
        _ => None,
    }) {
        Some(token) => token,
        None => panic!("expected catch-up page"),
    };
    let effects = core.on_page(
        &token,
        Ok(Page {
            records: vec![assistant(2, "turn five\n\nopen tail"), user(3, "follow-up")],
            next: None,
        }),
    );
    committed.extend(commits(&effects));
    assert_eq!(
        committed,
        vec![
            "",
            " question",
            "",
            "",
            " turn five",
            "",
            " open tail",
            "",
            "",
            " follow-up",
            ""
        ]
    );
    assert!(
        core.live_frame()
            .iter()
            .any(|line| line.contains("next preview")),
        "turn 6 preview survives older history: {:?}",
        core.live_frame()
    );
    // Turn 6 completes against its own tracked preview, in full.
    let effects = core.on_live(LiveEvent::Accepted {
        turn: 6,
        record: assistant(4, "next preview done"),
    });
    committed.extend(commits(&effects));
    assert_eq!(
        committed.last().map(String::as_str),
        Some(" next preview done")
    );
}

#[test]
fn transcript_boundary_tracks_preview_source_and_reattach() {
    let mut core = TerminalCore::new(80, 24);
    let effects = core.on_attached(idle_snapshot(0));
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, Effect::Live(_)))
    );
    let first = core.transcript_boundary();
    assert_eq!(first.session.as_deref(), Some("s1"));
    assert_eq!(first.through, 0);
    assert_eq!(first.preview, None);
    assert_eq!(first.committed_source_offset, 0);

    let _ = core.on_live(LiveEvent::Preview {
        turn: 11,
        step: 1,
        attempt: 1,
        preview: Preview::Text("ab".to_string()).into(),
    });
    let before = core.transcript_boundary();
    assert_eq!(before.preview, Some((11, 1, 1)));
    let _ = core.on_live(LiveEvent::Preview {
        turn: 11,
        step: 1,
        attempt: 1,
        preview: Preview::Text("cd".to_string()).into(),
    });
    let corrected = core.transcript_boundary();
    assert_eq!(corrected.preview, before.preview);
    assert_eq!(
        corrected.source_revision, before.source_revision,
        "tail-only preview edits do not invalidate a replacement"
    );
    let _ = core.on_live(LiveEvent::Preview {
        turn: 11,
        step: 1,
        attempt: 1,
        preview: Preview::Text("one\n\ntwo".to_string()).into(),
    });
    let committed = core.transcript_boundary();
    assert!(committed.committed_source_offset > 0);
    let _ = core.on_live(LiveEvent::Preview {
        turn: 11,
        step: 1,
        attempt: 1,
        preview: Preview::Text("ONE\n\ntwo".to_string()).into(),
    });
    let corrected_prefix = core.transcript_boundary();
    assert_eq!(
        corrected_prefix.committed_source_offset,
        committed.committed_source_offset
    );
    assert_ne!(
        corrected_prefix.source_revision, committed.source_revision,
        "same-length committed prefix corrections invalidate a replacement"
    );

    let accepted = Record {
        pos: 1,
        entry: Entry::Assistant(Reply {
            thinking: String::new(),
            sources: Vec::new(),
            effort: None,
            replay: None,

            usage: None,
            metadata: None,
            text: "cd".to_string(),
            calls: Vec::new(),
        }),
    };
    let _ = core.on_live(LiveEvent::Accepted {
        turn: 11,
        record: accepted,
    });
    let printed = core.transcript_boundary();
    assert!(printed.through >= 1);
    let _ = core.on_attached(idle_snapshot(1));
    assert!(core.transcript_boundary().source_revision > printed.source_revision);
}
