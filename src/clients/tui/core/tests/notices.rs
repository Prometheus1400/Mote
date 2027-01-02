use super::*;

#[test]
fn notify_text_keeps_the_level_the_caller_gives_and_notices_stay_bounded() {
    let mut core = TerminalCore::new(60, 12);
    // The wording never changes the level: "no name" is still information.
    let _ = core.notify_text(NoticeLevel::Info, "theme saved: no name");
    let _ = core.notify_text(NoticeLevel::Error, "saved as default");
    let levels: Vec<NoticeLevel> = core
        .notices
        .records()
        .iter()
        .map(|notice| notice.level)
        .collect();
    assert_eq!(levels, vec![NoticeLevel::Info, NoticeLevel::Error]);

    let noisy = format!("bell\u{7}\n{}", "x".repeat(NOTICE_MAX_CHARS + 50));
    let cleaned = clean_notice_text(&noisy);
    assert!(
        !cleaned.contains('\u{7}'),
        "control characters are replaced"
    );
    assert!(cleaned.starts_with("bell\n"), "{cleaned:?}");
    assert!(cleaned.chars().count() <= NOTICE_MAX_CHARS + 1, "bounded");
    assert!(cleaned.ends_with('…'), "truncation is visible");
}

/// The gutter is added to wrapped rows, so they must leave room for it:
/// a long address has to survive whole.
#[test]
fn a_long_notice_keeps_every_character_beside_the_gutter() {
    let mut core = TerminalCore::new(40, 12);
    let address = "x".repeat(200);
    let rows = commits(&core.notify_text(NoticeLevel::Info, &address));
    assert!(rows.iter().all(|row| row.chars().count() <= 40), "{rows:?}");
    assert_eq!(rows.concat().matches('x').count(), 200, "{rows:?}");
}

/// A burst larger than the in-memory bounds is still saved and drawn:
/// trimming waits for both.
#[test]
fn a_notice_burst_past_the_bounds_is_saved_and_drawn_before_it_is_trimmed() {
    for (count, chars) in [(REPLAY_NOTICE_LIMIT + 88, 10), (40, NOTICE_MAX_CHARS)] {
        let mut core = TerminalCore::new(60, 12);
        core.set_notifier_active(true);
        let mut drawn = Vec::new();
        for i in 0..count {
            for effect in core.notice(Notice {
                text: format!("{i:04}{}", "x".repeat(chars - 4)),
                level: NoticeLevel::Info,
                owner: Some("test.burst".to_string()),
                persist: true,
            }) {
                match effect {
                    Effect::Notice(order) => drawn.push(order),
                    other => panic!("a notifier is active: {other:?}"),
                }
            }
        }
        let saves = core.take_persist_queue();
        assert_eq!(saves.len(), count);
        for order in saves {
            assert!(core.saved_notice_payload(order).is_some(), "{order} lost");
            core.notice_saved(order);
        }
        for order in drawn {
            assert!(!core.commit_notice(order, None).is_empty(), "{order} lost");
        }
        assert!(core.notices.records().len() <= REPLAY_NOTICE_LIMIT);
        assert!(!core.replay_truncated, "the session still has all of them");
    }
}

/// A persisted notice whose save fails stays for this run, and its owner
/// gets a diagnostic. A saved one leaves the in-memory replay list.
#[test]
fn persisted_notice_save_failure_keeps_it_for_this_run_with_a_diagnostic() {
    let mut core = TerminalCore::new(60, 12);
    let effects = core.notice(Notice {
        text: "saved note".to_string(),
        level: NoticeLevel::Info,
        owner: Some("test.notes".to_string()),
        persist: true,
    });
    assert_eq!(commits(&effects).len(), 1, "shown at once");
    let orders = core.take_persist_queue();
    assert_eq!(orders.len(), 1);
    let payload = core.saved_notice_payload(orders[0]).expect("payload");
    assert_eq!(payload["text"], "saved note");
    assert_eq!(payload["owner"], "test.notes");
    core.notice_not_saved(orders[0], "no session is open");
    let diagnostics = commits(&core.take_notice_effects());
    assert!(
        diagnostics
            .iter()
            .any(|line| line.contains("test.notes: notice not saved, shown for this run only")),
        "{diagnostics:?}"
    );
    core.notice_saved(orders[0]);
    // Saved: it is marked, so replay does not draw it twice.
    assert!(
        core.recorded_notice(orders[0])
            .is_some_and(|record| record.saved)
    );
}

#[test]
fn builtin_commands_post_only_the_notice_they_own() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let posted = |core: &mut TerminalCore| -> Vec<String> {
        core.pending_notices.drain(..).map(|n| n.text).collect()
    };
    // Succeeding without a message of their own: nothing.
    let _ = core.on_invoke_reply("fork", Ok(InvokeOutcome::Handled));
    let _ = core.on_ui_reply("theme", Ok(None));
    let _ = core.on_ui_reply("editor", Ok(Some("draft".to_string())));
    assert!(posted(&mut core).is_empty());
    // Built-ins whose success is otherwise silent say so once.
    let _ = core.on_invoke_reply("reload", Ok(InvokeOutcome::Handled));
    let _ = core.on_invoke_reply("compact", Ok(InvokeOutcome::Handled));
    assert_eq!(posted(&mut core), vec!["reloaded", "history compacted"]);
    // Errors still post.
    let _ = core.on_ui_reply("theme", Err(Fault::Invalid("nope".to_string())));
    assert_eq!(posted(&mut core).len(), 1);
}
