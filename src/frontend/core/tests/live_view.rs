use super::*;

#[test]
fn start_and_completion_do_not_flash_routine_status() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    for c in "hello".chars() {
        let _ = core.on_input(InputEvent::Char(c));
    }
    let effects = core.on_input(InputEvent::Enter);
    assert!(effects.contains(&Effect::Prompt("hello".into())));
    assert!(
        commits(&core.take_notice_effects()).is_empty(),
        "submission must not set a sending status"
    );
    assert!(
        !core
            .live_frame()
            .iter()
            .any(|line| line.contains("sending")),
        "submission must not flash a sending row"
    );
    let effects = core.on_control_reply(Ok(ControlReply::Started(7)));
    assert_eq!(core.active_turn, Some(7));
    assert!(
        commits(&core.take_notice_effects()).is_empty(),
        "turn start must not set a routine status"
    );
    assert!(
        !core
            .live_frame()
            .iter()
            .any(|line| line.contains("started")),
        "turn start must not render a started row"
    );
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, Effect::Live(_)))
    );
    let _ = core.on_live(LiveEvent::Preview {
        turn: 7,
        step: 1,
        attempt: 1,
        preview: Preview::Text("answer".to_string()).into(),
    });
    let effects = core.on_live(LiveEvent::Completed {
        turn: 7,
        through: 1,
    });
    assert!(
        commits(&core.take_notice_effects()).is_empty(),
        "completion must clear routine status"
    );
    assert!(
        !core.live_frame().iter().any(|line| line.trim() == "done"),
        "completion must not render a done marker"
    );
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, Effect::Live(_)))
    );
}

#[test]
fn pending_input_and_calls_render_live_only() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let effects = core.on_pending_input(vec![PendingInput {
        id: 1,
        kind: PendingKind::FollowUp { held: false },
        text: "run the tests".to_string(),
        chips: Vec::new(),
    }]);
    assert!(commits(&effects).is_empty());
    assert!(
        core.live_frame()
            .iter()
            .any(|l| l.contains("1. run the tests"))
    );
    let effects = core.on_live(LiveEvent::Preview {
        turn: 2,
        step: 1,
        attempt: 1,
        preview: Preview::Tool(ToolPreview::new(
            "deploy",
            r#"{"path":"src/main.rs","password":"hunter2","token":"abc"#,
        ))
        .into(),
    });
    assert!(commits(&effects).is_empty());
    let live = core.live_frame().join("\n");
    assert!(
        live.contains(r#"deploy path="src/main.rs" password="hunter2""#),
        "{live}"
    );
    // The argument still arriving is left out.
    assert!(!live.contains("abc"), "{live}");
}

#[test]
fn no_plugin_running_turn_shows_activity_and_queue_rows() {
    let mut core = TerminalCore::new(80, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let _ = core.on_live(LiveEvent::Call {
        turn: 1,
        step: 1,
        attempt: 1,
        call: CallActivity {
            id: "c1".to_string(),
            name: "shell".to_string(),
            parent: None,
            state: CallState::Accepted,
            preview: None,
        },
    });
    let _ = core.on_live(LiveEvent::PendingInput {
        pending_input: vec![PendingInput {
            id: 1,
            kind: PendingKind::FollowUp { held: false },
            text: "after this".to_string(),
            chips: Vec::new(),
        }],
    });
    let frame = core.live_frame();
    assert!(
        frame.iter().any(|line| line.starts_with(" · ")),
        "activity row above the composer: {frame:?}"
    );
    assert!(
        frame.iter().any(|line| line == " ↳ 1. after this"),
        "queued message row: {frame:?}"
    );
    assert!(
        styled::plain_with_caret(&core.live_frame_styled())
            .iter()
            .any(|line| line.contains("‸Write a message")),
        "native composer placeholder: {frame:?}"
    );
}

#[test]
fn live_parent_outcome_renders_child_records_in_frame() {
    let mut core = TerminalCore::new(120, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let mut outcome = Outcome::new("c1", Status::Succeeded, "review complete");
    outcome.children = vec![
        ChildCallRecord::new("r1", "read", "c1", Status::Rejected),
        ChildCallRecord::new("r2", "edit", "c1", Status::Succeeded),
    ];
    let effects = core.on_live(LiveEvent::Call {
        turn: 1,
        step: 1,
        attempt: 1,
        call: CallActivity {
            id: "c1".to_string(),
            name: "review".to_string(),
            parent: None,
            state: CallState::Settled(outcome),
            preview: None,
        },
    });
    assert!(commits(&effects).is_empty(), "live calls never commit");
    let frame = core.live_frame();
    assert!(
        frame.iter().any(|line| line == " • review")
            && frame.iter().any(|line| line == "   × read  denied")
            && frame.iter().any(|line| line == "   • edit"),
        "{frame:?}"
    );
}

#[test]
fn pending_input_and_interrupted_live_events_update_core() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let _ = core.on_live(LiveEvent::Preview {
        turn: 5,
        step: 1,
        attempt: 1,
        preview: Preview::Text("kept\n\nopen tail".to_string()).into(),
    });
    let effects = core.on_live(LiveEvent::PendingInput {
        pending_input: vec![
            PendingInput {
                id: 1,
                kind: PendingKind::Steering,
                text: "steer this".to_string(),
                chips: Vec::new(),
            },
            PendingInput {
                id: 1,
                kind: PendingKind::FollowUp { held: true },
                text: "later".to_string(),
                chips: Vec::new(),
            },
        ],
    });
    assert!(core.live_frame().iter().any(|l| l.contains("steer this")));
    assert!(effects.iter().any(|e| matches!(e, Effect::Live(_))));
    let effects = core.on_live(LiveEvent::Interrupted {
        turn: 5,
        through: 1,
        undelivered: None,
    });
    // Printed stable block is marked; the open tail is discarded.
    assert!(commits(&effects).iter().any(|l| l.contains("interrupted")));
    assert!(!core.live_frame().iter().any(|l| l.contains("open tail")));
    assert!(core.live_frame().iter().any(|l| l.contains("later")));
}

#[test]
fn a_retry_wait_is_one_row_that_counts_down_and_goes() {
    let clock = Arc::new(ManualClock::new());
    let mut core = TerminalCore::new(80, 12);
    core.set_clock(clock.clone());
    core.on_attached(idle_snapshot(0));
    core.on_control_reply(Ok(ControlReply::Started(1)));
    let error = crate::contracts::ModelError {
        http_status: Some(529),
        ..crate::contracts::ModelError::new(crate::contracts::Stop::Transient)
            .with_provider("openai")
    };
    core.on_live(LiveEvent::Retrying {
        turn: 1,
        step: 1,
        attempt: 2,
        wait: Some(crate::contracts::RetryWait {
            attempt: 2,
            max_attempts: 5,
            delay: Duration::from_secs(8),
            error,
        }),
    });
    let row = |core: &TerminalCore| {
        core.live_frame()
            .into_iter()
            .filter(|line| line.contains("retrying in"))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        row(&core),
        [" openai overloaded · retrying in 8s · attempt 2 of 5 · Esc to stop"]
    );
    clock.advance(Duration::from_millis(6500));
    assert!(row(&core)[0].contains("retrying in 2s"), "{:?}", row(&core));
    clock.advance(Duration::from_millis(1500));
    assert!(row(&core).is_empty());
}

#[test]
fn a_masked_prompt_has_the_cursor_after_its_dots() {
    let mut core = TerminalCore::new(60, 20);
    let _ = core.on_attached(idle_snapshot(0));
    let _ = core.on_provider_login(Ok(ProviderActionReply::Secret {
        prompt: "API key".to_string(),
    }));
    let rows = caret_rows(&core);
    assert!(rows.contains(&"API key: ‸ ".to_string()), "{rows:?}");
    let _ = core.on_input(InputEvent::Char('k'));
    let rows = caret_rows(&core);
    assert!(rows.contains(&"API key: •‸ ".to_string()), "{rows:?}");
}

#[test]
fn a_text_picker_has_the_cursor_after_its_query() {
    let mut core = TerminalCore::new(40, 10);
    core.open_theme_picker(vec!["default".to_string()], "default");
    assert!(
        caret_rows(&core).contains(&"theme> ‸ ".to_string()),
        "{:?}",
        caret_rows(&core)
    );
    let _ = core.on_input(InputEvent::Char('d'));
    assert!(
        caret_rows(&core).contains(&"theme> d‸ ".to_string()),
        "{:?}",
        caret_rows(&core)
    );
}

#[test]
fn no_composer_asks_for_idle_ticks_and_a_legacy_one_has_no_cursor() {
    let clock = Arc::new(ManualClock::new());
    let mut core = TerminalCore::new(40, 10);
    core.set_clock(clock.clone());
    assert!(!core.wants_tick());
    assert!(
        caret_rows(&core)
            .iter()
            .any(|line| line.contains("‸Write a message…"))
    );

    core.set_composer_style(Some(ComposerStyle::Legacy(vec![StyledLine::new(vec![
        Span::new("legacy composer", Token::new(tokens::TEXT_PRIMARY)),
    ])])));
    clock.advance(Duration::from_millis(2_000));
    assert!(!core.wants_tick());
    assert!(core.on_input(InputEvent::Tick).is_empty());
    let rows = caret_rows(&core);
    assert!(rows.iter().any(|line| line.contains("legacy composer")));
    assert!(!rows.iter().any(|line| line.contains('‸')), "{rows:?}");
}

#[test]
fn thinking_toggles_live_and_retries_without_changing_draft_queue_or_effort() {
    let mut core = TerminalCore::new(80, 20);
    core.on_attached(idle_snapshot(0));
    core.composer_mut().replace_edited("draft stays");
    core.composer_mut().set_cursor(3);
    let queue = vec![PendingInput {
        id: 1,
        kind: PendingKind::FollowUp { held: false },
        text: "later".into(),
        chips: Vec::new(),
    }];
    core.on_live(LiveEvent::PendingInput {
        pending_input: queue.clone(),
    });
    let effort = core.effort.clone();
    let preview = |thinking: &str, attempt| LiveEvent::Preview {
        turn: 1,
        step: 1,
        attempt,
        preview: PreviewState {
            text: "answer prefix\n\nanswer tail".into(),
            thinking: thinking.into(),
            tool: Some(ToolPreview::new("read", "{}")),
        },
    };
    assert!(
        commits(&core.on_live(preview("first thought", 1)))
            .iter()
            .any(|row| row.contains("answer prefix"))
    );
    assert!(
        core.on_live(preview("first thought updated", 1)).is_empty(),
        "a hidden update needs no frame"
    );
    let effects = core.on_input(InputEvent::Key(KeyStroke::named("ctrl+t", None)));
    assert!(matches!(effects[0], Effect::ReplayView));
    assert!(core.thinking_visible());
    assert!(!core.expanded());
    assert_eq!(core.composer().draft(), "draft stays");
    assert_eq!(core.composer().cursor(), 3);
    assert_eq!(core.pending_input(), queue);
    assert_eq!(core.effort, effort);
    core.on_transcript_replaced(None);
    let frame = core.live_frame().join("\n");
    assert!(
        frame.find("first thought updated").unwrap() < frame.find("answer prefix").unwrap(),
        "{frame}"
    );
    assert!(frame.contains("read"), "{frame}");
    core.on_input(InputEvent::Resize {
        width: 41,
        height: 20,
    });
    assert!(
        core.live_frame()
            .join("\n")
            .contains("first thought updated")
    );
    core.on_live(LiveEvent::Retrying {
        turn: 1,
        step: 1,
        attempt: 2,
        wait: None,
    });
    assert!(!core.live_frame().join("\n").contains("first thought"));
    core.on_live(preview("second thought", 2));
    core.on_live(LiveEvent::Interrupted {
        turn: 1,
        through: 0,
        undelivered: None,
    });
    assert!(!core.live_frame().join("\n").contains("second thought"));
    let mut shown = idle_snapshot(0);
    shown.session = Some("another session".into());
    shown.turn = Some(2);
    shown.step = 1;
    shown.attempt = 1;
    shown.partial_thinking = "shown-session thought".into();
    core.on_attached(shown);
    assert!(
        core.live_frame()
            .join("\n")
            .contains("shown-session thought")
    );
    core.toggle_thinking();
    assert!(
        !core
            .live_frame()
            .join("\n")
            .contains("shown-session thought")
    );
}

#[test]
fn accepted_history_cannot_consume_the_thinking_preview_from_an_attach() {
    let mut core = TerminalCore::new(80, 20);
    core.toggle_thinking();
    let mut snapshot = idle_snapshot(2);
    snapshot.turn = Some(1);
    snapshot.step = 2;
    snapshot.attempt = 1;
    snapshot.partial_thinking = "working on the next step".into();
    let token = pages(&core.on_attached(snapshot)).pop().unwrap();
    let effects = core.on_page(
        &token,
        Ok(Page {
            records: vec![user(1, "prompt"), assistant(2, "previous answer")],
            next: None,
        }),
    );
    assert!(
        commits(&effects)
            .iter()
            .any(|row| row.contains("previous answer"))
    );
    assert!(
        core.live_frame()
            .join("\n")
            .contains("working on the next step")
    );
}

#[test]
fn shown_thinking_bounds_live_answer_but_late_summary_precedes_the_whole_accepted_answer() {
    let mut core = TerminalCore::new(80, 20);
    core.on_attached(idle_snapshot(0));
    core.toggle_thinking();
    let text = format!(
        "answer start\n\n{}answer end",
        "paragraph with a é\n\n".repeat(6000)
    );
    let effects = core.on_live(LiveEvent::Preview {
        turn: 1,
        step: 1,
        attempt: 1,
        preview: Preview::Text(text.clone()).into(),
    });
    assert!(commits(&effects).is_empty());
    assert!(core.markdown_live.len() <= core.height());
    assert!(core.live_frame().join("\n").contains("answer end"));
    let mut record = assistant(1, &text);
    let Entry::Assistant(reply) = &mut record.entry else {
        unreachable!()
    };
    reply.thinking = "late summary".into();
    let joined = commits(&core.on_live(LiveEvent::Accepted { turn: 1, record })).join("\n");
    assert!(joined.find("late summary").unwrap() < joined.find("answer start").unwrap());
    assert!(joined.contains("answer end"));
    assert_eq!(joined.matches("paragraph with a é").count(), 6000);
}
