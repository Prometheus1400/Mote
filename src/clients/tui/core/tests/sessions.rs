use super::*;

#[test]
fn keys_that_stop_or_quit_go_back_from_a_shown_session() {
    let shown = |turn| {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        core.show(Some(ShownAs {
            title: "helper".into(),
            ..ShownAs::default()
        }));
        let mut snapshot = idle_snapshot(0);
        snapshot.session = Some("other".into());
        snapshot.turn = turn;
        let _ = core.on_attached(snapshot);
        core
    };
    let ctrl_d = InputEvent::Key(KeyStroke::named("ctrl+d", None));
    for key in [InputEvent::Escape, InputEvent::InterruptKey, ctrl_d] {
        let mut core = shown(None);
        assert_eq!(core.on_input(key), [Effect::ShowMain]);
        assert!(!core.is_quit());
    }
    let mut core = shown(Some(3));
    assert_eq!(core.on_input(InputEvent::Escape), [Effect::ShowMain]);
    let stopped = core.on_input(InputEvent::InterruptKey);
    assert!(stopped.contains(&Effect::Interrupt(3)), "{stopped:?}");
}

#[test]
fn notices_and_drafts_stay_with_their_session_while_another_is_shown() {
    let other = || Snapshot {
        session: Some("other".into()),
        ..idle_snapshot(0)
    };
    let of = |core: &TerminalCore, session: &Option<SessionId>| {
        let mine = |notice: &&ReplayNotice| &notice.session == session;
        core.notices.records().iter().filter(mine).count()
    };
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let main = core.session.clone();
    let _ = core.notify_text(NoticeLevel::Info, "kept");
    let _ = core.on_input(InputEvent::Char('m'));
    core.show(Some(ShownAs {
        title: "helper".into(),
        ..ShownAs::default()
    }));
    let _ = core.on_attached(other());
    assert_eq!((core.draft(), of(&core, &main)), ("", 1));
    let _ = core.on_input(InputEvent::Char('h'));
    core.show(None);
    let _ = core.on_attached(idle_snapshot(0));
    assert_eq!((core.draft(), core.shown()), ("m", None));
    // Changing the open session keeps the draft and drops the notices.
    let _ = core.on_attached(other());
    assert_eq!((core.draft(), of(&core, &main)), ("m", 0));
}

#[test]
fn attach_requests_initial_page_then_prints_once() {
    let mut core = TerminalCore::new(40, 10);
    let effects = core.on_attached(idle_snapshot(2));
    let requested = pages(&effects);
    assert_eq!(requested.len(), 1);
    assert_eq!(requested[0].cursor, 1);
    assert_eq!(requested[0].through, 2);
    let token = requested.into_iter().next().unwrap();
    let effects = core.on_page(
        &token,
        Ok(Page {
            records: vec![user(1, "hello"), assistant(2, "hi there")],
            next: None,
        }),
    );
    assert_eq!(commits(&effects), vec!["", " hello", "", "", " hi there"]);
    assert_eq!(core.printed_through(&Some("s1".to_string())), 2);
}

#[test]
fn live_accepted_during_initial_page_is_buffered_and_printed_once() {
    let mut core = TerminalCore::new(40, 10);
    let _ = core.on_attached(idle_snapshot(2));
    // Live record 3 arrives before the page for 1..=2 returns.
    let effects = core.on_live(LiveEvent::Accepted {
        turn: 1,
        record: user(3, "third"),
    });
    assert!(commits(&effects).is_empty());
    let token = PageToken {
        purpose: PagePurpose::CatchUp,
        session: Some("s1".to_string()),
        through: 2,
        cursor: 1,
    };
    let effects = core.on_page(
        &token,
        Ok(Page {
            records: vec![user(1, "one"), user(2, "two")],
            next: None,
        }),
    );
    assert_eq!(
        commits(&effects),
        vec!["", " one", "", "", "", " two", "", "", "", " third", ""]
    );
    // A duplicate delivery of 3 (page/subscription overlap) is dropped.
    let effects = core.on_live(LiveEvent::Accepted {
        turn: 1,
        record: user(3, "third"),
    });
    assert!(commits(&effects).is_empty());
}

#[test]
fn buffered_live_record_keeps_tracker_ownership_from_arrival() {
    let mut core = TerminalCore::new(40, 10);
    let effects = core.on_attached(idle_snapshot(1));
    let token = pages(&effects).into_iter().next().unwrap();
    core.set_tracker_active(true);
    let _ = core.on_live(LiveEvent::Accepted {
        turn: 1,
        record: Record {
            pos: 2,
            entry: Entry::Assistant(Reply {
                thinking: String::new(),
                sources: Vec::new(),
                effort: None,
                replay: None,
                usage: None,
                metadata: None,
                text: "reply text".to_string(),
                calls: vec![Call {
                    id: "c1".into(),
                    name: "read".into(),
                    args: "{}".into(),
                }],
            }),
        },
    });

    // The tracker stops owning new events while the older page is still
    // in flight. The buffered record must retain its arrival ownership.
    core.set_tracker_active(false);
    let effects = core.on_page(
        &token,
        Ok(Page {
            records: vec![user(1, "prompt")],
            next: None,
        }),
    );
    let output = commits(&effects).join("\n");
    assert!(output.contains("reply text"), "{output}");
    assert!(!output.contains("· read"), "{output}");
}

#[test]
fn overflow_reattaches_and_session_switch_prints_boundary() {
    let mut core = TerminalCore::new(60, 12);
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
            records: vec![user(1, "in s1")],
            next: None,
        }),
    );
    let effects = core.on_live(LiveEvent::Overflow);
    assert_eq!(effects, vec![Effect::Attach]);
    // Re-attach same session: resume after last printed (1).
    let mut snap = idle_snapshot(3);
    snap.session = Some("s1".to_string());
    let effects = core.on_attached(snap);
    let requested = pages(&effects);
    assert_eq!(requested[0].cursor, 2);
    assert!(commits(&effects).is_empty());
    // Switch sessions: boundary committed, resume per-session.
    let mut snap2 = idle_snapshot(5);
    snap2.session = Some("s2".to_string());
    let effects = core.on_attached(snap2);
    assert!(
        commits(&effects)
            .iter()
            .any(|line| line.contains("session s2"))
    );
    let requested = pages(&effects);
    assert_eq!(requested[0].cursor, 1);
    assert_eq!(requested[0].session, Some("s2".to_string()));
    // Back to s1: resumes after its own last printed position.
    let effects = core.on_attached(idle_snapshot(1));
    let requested = pages(&effects);
    assert!(requested.is_empty(), "s1 already printed through bound");
}

#[test]
fn resume_catchup_page_renders_persisted_children() {
    // After resume, history arrives through catch-up paging;
    // the commit must include the parent outcome's compact
    // child records (Decision 0038), not just its content.
    let mut core = TerminalCore::new(120, 12);
    let _ = core.on_attached(idle_snapshot(1));
    let token = PageToken {
        purpose: PagePurpose::CatchUp,
        session: Some("s1".to_string()),
        through: 1,
        cursor: 1,
    };
    let effects = core.on_page(
        &token,
        Ok(Page {
            records: vec![tool_record(1)],
            next: None,
        }),
    );
    assert_eq!(
        commits(&effects),
        vec![
            " • tool",
            TOOL_CHILD_LINES[0],
            TOOL_CHILD_LINES[1],
            "   review complete",
        ]
    );
}

#[test]
fn reload_and_fork_handled_reattach_but_unavailable_does_not() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let effects = core.on_invoke_reply("reload", Ok(InvokeOutcome::Handled));
    assert!(
        matches!(effects.first(), Some(Effect::Attach)),
        "handled reload reattaches first: {effects:?}"
    );
    let effects = core.on_invoke_reply("fork", Ok(InvokeOutcome::Unavailable));
    assert!(
        !effects.iter().any(|e| matches!(e, Effect::Attach)),
        "unavailable fork keeps the current attachment: {effects:?}"
    );
}
