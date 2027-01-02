use super::*;

#[test]
fn escape_stops_active_turn_and_keeps_draft() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    for c in "fix it".chars() {
        let _ = core.on_input(InputEvent::Char(c));
    }
    let _ = core.on_input(InputEvent::Enter);
    let _ = core.on_control_reply(Ok(ControlReply::Started(7)));
    for c in "keep me".chars() {
        let _ = core.on_input(InputEvent::Char(c));
    }
    let effects = core.on_input(InputEvent::Escape);
    assert!(effects.contains(&Effect::Interrupt(7)));
    assert!(!effects.contains(&Effect::Quit));
    assert_eq!(core.draft(), "keep me", "a stopped turn keeps the draft");
    core.on_control_reply(Ok(ControlReply::Stopping(7)));
    assert_eq!(
        core.draft(),
        "keep me",
        "and still does once it is confirmed"
    );
    assert!(!core.is_quit());
}

#[test]
fn escape_closes_collecting_prompt_before_stopping_the_turn() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let _ = core.on_input(InputEvent::Enter);
    let _ = core.on_control_reply(Ok(ControlReply::Started(8)));
    core.collecting = Some(Collecting {
        name: "name".to_string(),
        args: Vec::new(),
    });
    let effects = core.on_input(InputEvent::Escape);
    assert!(core.collecting.is_none());
    assert!(
        !effects.iter().any(|e| matches!(e, Effect::Interrupt(_))),
        "the first Escape only closes the prompt; the turn keeps running"
    );
    core.open_theme_picker(vec!["default".to_string()], "default");
    let effects = core.on_input(InputEvent::Escape);
    assert!(core.theme_picker.is_none());
    assert!(
        !effects.iter().any(|e| matches!(e, Effect::Interrupt(_))),
        "closing a picker does not stop the turn"
    );
    let effects = core.on_input(InputEvent::Escape);
    assert!(effects.contains(&Effect::Interrupt(8)));
}

#[test]
fn escape_when_idle_clears_the_draft_and_never_quits() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    for c in "scrap".chars() {
        let _ = core.on_input(InputEvent::Char(c));
    }
    let effects = core.on_input(InputEvent::Escape);
    assert_eq!(core.draft(), "");
    assert!(!effects.contains(&Effect::Quit));
    assert!(!effects.iter().any(|e| matches!(e, Effect::Interrupt(_))));
    let effects = core.on_input(InputEvent::Escape);
    assert!(effects.is_empty());
    assert!(!core.is_quit());
}

/// Steering the turn never delivered goes back into the composer ahead
/// of what the user has typed since, and the cursor keeps its place.
#[test]
fn undelivered_steering_goes_before_the_draft_and_keeps_the_cursor() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let _ = core.on_control_reply(Ok(ControlReply::Started(3)));
    core.composer.load_draft("keep it", 4);
    let effects = core.on_live(LiveEvent::Interrupted {
        turn: 3,
        through: 1,
        undelivered: Some(Undelivered::new(vec![
            "first".to_string(),
            "second\n  line".to_string(),
        ])),
    });
    assert_eq!(core.draft(), "first\nsecond\n  line\nkeep it");
    assert_eq!(
        core.composer.cursor(),
        4 + "first\nsecond\n  line".chars().count() + 1
    );
    assert!(effects.iter().any(|e| matches!(e, Effect::Live(_))));
}

/// A steering message the session refuses goes back in front of the text
/// typed while the reply was in flight, and the cursor keeps its place.
#[test]
fn refused_submission_goes_before_text_typed_since() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let _ = core.on_control_reply(Ok(ControlReply::Started(7)));
    for c in "fix this".chars() {
        let _ = core.on_input(InputEvent::Char(c));
    }
    let effects = core.on_input(InputEvent::Enter);
    assert!(effects.contains(&Effect::Steer(7, "fix this".into())));
    for c in "next".chars() {
        let _ = core.on_input(InputEvent::Char(c));
    }
    let _ = core.on_steer_reply(Err(Fault::StaleTurn));
    let notices = format!("{:?}", core.pending_notices);
    assert!(notices.contains(TOO_LATE), "{notices}");
    assert_eq!(core.draft(), "fix this\nnext");
    assert_eq!(core.composer.cursor(), "fix this\n".chars().count() + 4);
}

/// Ctrl+C can come just as the turn ends. That is no error, and what the
/// user has sent or typed stays where it is.
#[test]
fn interrupting_a_turn_that_is_over_says_nothing() {
    for fault in [Fault::StaleTurn, Fault::Busy] {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        let _ = core.on_control_reply(Ok(ControlReply::Started(7)));
        for c in "next".chars() {
            let _ = core.on_input(InputEvent::Char(c));
        }
        let effects = core.on_input(InputEvent::InterruptKey);
        assert!(effects.contains(&Effect::Interrupt(7)));
        let effects = core.on_interrupt_reply(Err(fault));
        assert!(matches!(effects[..], [Effect::Live(_)]), "{effects:?}");
        assert!(core.take_notice_effects().is_empty());
        assert_eq!(core.draft(), "next");
    }
}

/// A save fault ends the session, so the unsent steering goes to the
/// transcript (one block, line breaks kept) and not into the composer.
#[test]
fn save_fault_writes_unsent_steering_to_the_transcript_not_the_composer() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let _ = core.on_control_reply(Ok(ControlReply::Started(8)));
    core.composer.load_draft("typed", 5);
    let effects = core.on_live(LiveEvent::Failed {
        turn: 8,
        fault: Fault::Save("disk full".to_string()),
        undelivered: Some(Undelivered::new(vec![
            "first".to_string(),
            "second\n  line".to_string(),
        ])),
    });
    assert_eq!(core.draft(), "typed");
    assert!(matches!(
        effects.last(),
        Some(Effect::Fatal(Fault::Save(_)))
    ));
    let block = effects
        .iter()
        .find_map(|effect| match effect {
            Effect::Commit(lines) if lines.iter().any(|l| l.contains("first")) => {
                Some(lines.clone())
            }
            _ => None,
        })
        .expect("the unsent text is committed to the transcript");
    assert!(block[0].contains("Not sent:"), "{block:?}");
    // Each row keeps its text exactly: the transcript gutter is the only
    // addition, and the indentation of the second line survives.
    let body: Vec<&str> = block[1..]
        .iter()
        .map(|l| l.strip_prefix(' ').unwrap_or(l))
        .collect();
    assert_eq!(body, ["first", "second", "  line"]);
}

/// An attach snapshot restores the last ended turn's undelivered steering
/// once: a reattach, or a late live event for the same turn, adds nothing.
/// A different session is restored separately, and returning to the first
/// session does not restore it again.
#[test]
fn attach_restores_undelivered_once_per_session_and_turn() {
    let mut core = TerminalCore::new(60, 12);
    let batch = Undelivered::new(vec!["first".to_string(), "second".to_string()]);
    let mut snapshot = idle_snapshot(0);
    snapshot.ended_undelivered = Some(batch.clone());
    let _ = core.on_attached(snapshot.clone());
    assert_eq!(core.draft(), "first\nsecond");
    let _ = core.on_attached(snapshot.clone());
    let _ = core.on_live(LiveEvent::Interrupted {
        turn: 5,
        through: 1,
        undelivered: Some(batch),
    });
    assert_eq!(core.draft(), "first\nsecond");

    let mut other = idle_snapshot(0);
    other.session = Some("s2".to_string());
    other.ended_undelivered = Some(Undelivered::new(vec!["other".to_string()]));
    let _ = core.on_attached(other);
    assert_eq!(core.draft(), "other\nfirst\nsecond");
    let _ = core.on_attached(snapshot);
    assert_eq!(core.draft(), "other\nfirst\nsecond");
}

/// Two different batches that end the same turn number of the same session
/// (a reopened session counts from 1 again) are both restored. One batch
/// seen twice, live and then in a snapshot, is restored once.
#[test]
fn distinct_batches_with_the_same_turn_are_each_restored_once() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let _ = core.on_live(LiveEvent::Interrupted {
        turn: 1,
        through: 1,
        undelivered: Some(Undelivered::new(vec!["first".to_string()])),
    });
    assert_eq!(core.draft(), "first");
    let second = Undelivered::new(vec!["second".to_string()]);
    let _ = core.on_live(LiveEvent::Interrupted {
        turn: 1,
        through: 1,
        undelivered: Some(second.clone()),
    });
    assert_eq!(core.draft(), "second\nfirst");

    let mut snapshot = idle_snapshot(0);
    snapshot.ended_undelivered = Some(second);
    let _ = core.on_attached(snapshot);
    assert_eq!(core.draft(), "second\nfirst");
}

/// A failed turn restores its undelivered steering into an empty composer
/// and the queue no longer shows it.
#[test]
fn failed_turn_restores_undelivered_steering_into_an_empty_composer() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let _ = core.on_control_reply(Ok(ControlReply::Started(4)));
    let _ = core.on_live(LiveEvent::PendingInput {
        pending_input: vec![
            queued(PendingKind::Steering, "lost"),
            queued(PendingKind::FollowUp { held: true }, "held"),
        ],
    });
    let _ = core.on_live(LiveEvent::PendingInput {
        pending_input: vec![queued(PendingKind::FollowUp { held: true }, "held")],
    });
    let _ = core.on_live(LiveEvent::Failed {
        turn: 4,
        fault: Fault::Invalid("boom".to_string()),
        undelivered: Some(Undelivered::new(vec!["lost".to_string()])),
    });
    assert_eq!(core.draft(), "lost");
    assert_eq!(
        core.pending_input(),
        &[queued(PendingKind::FollowUp { held: true }, "held")]
    );
}

#[test]
fn a_queued_command_keeps_the_chips_of_its_text() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    for c in "/followup see ".chars() {
        let _ = core.on_input(InputEvent::Char(c));
    }
    let chip = serde_json::json!({ "label": "Image", "text": "/a.png", "keep_chip": true });
    core.composer_mut().paste_answered("path", &chip);
    let effects = core.on_input(InputEvent::Enter);
    let Some(Effect::FollowUp(message)) = effects.first() else {
        panic!("{effects:?}");
    };
    assert_eq!(message.text, "see /a.png");
    assert_eq!(message.shown(), "see [Image #1]");
}

#[test]
fn a_large_paste_stays_small_on_screen_and_is_sent_in_full() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    for c in "why? ".chars() {
        let _ = core.on_input(InputEvent::Char(c));
    }
    collapse_paste(&mut core, &pasted_log());
    let rows = core.live_frame();
    assert!(
        rows.iter()
            .any(|row| row.contains("why? [Pasted text #1, 500 lines]")),
        "{rows:?}"
    );
    assert!(!rows.iter().any(|row| row.contains("log line")), "{rows:?}");
    let effects = core.on_input(InputEvent::Enter);
    assert!(effects.contains(&Effect::Prompt(format!("why? {}", pasted_log()).into())));
    assert_eq!(core.draft(), "");
}

#[test]
fn a_refused_prompt_comes_back_with_its_paste_collapsed() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    collapse_paste(&mut core, &pasted_log());
    let collapsed = core.draft().to_string();
    let _ = core.on_input(InputEvent::Enter);
    let _ = core.on_control_reply(Err(Fault::extension("test", "refused")));
    assert_eq!(core.draft(), collapsed);
    assert_eq!(core.composer().expanded_draft(), pasted_log());
}

#[test]
fn a_shell_command_inside_a_large_paste_never_runs() {
    let pasted = format!("!echo hidden\n{}", pasted_log());
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    collapse_paste(&mut core, &pasted.clone());
    let effects = core.on_input(InputEvent::Enter);
    assert!(
        effects.contains(&Effect::Prompt(pasted.into())),
        "{effects:?}"
    );

    // With a `!` that is on screen, the paste is part of the command.
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let _ = core.on_input(InputEvent::Char('!'));
    collapse_paste(&mut core, &pasted_log());
    let effects = core.on_input(InputEvent::Enter);
    assert!(
        effects.iter().any(|effect| matches!(
            effect,
            Effect::RunShell(shell) if shell.command.contains("log line 500")
        )),
        "{effects:?}"
    );
}

#[test]
fn a_paste_is_never_a_command_but_can_be_its_argument() {
    let command = format!("/help\n{}", pasted_log());
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    collapse_paste(&mut core, &command.clone());
    let effects = core.on_input(InputEvent::Enter);
    assert!(
        effects.contains(&Effect::Prompt(command.clone().into())),
        "{effects:?}"
    );

    for c in "/followup ".chars() {
        let _ = core.on_input(InputEvent::Char(c));
    }
    collapse_paste(&mut core, &pasted_log());
    let effects = core.on_input(InputEvent::Enter);
    // A command's text is trimmed, as when typed.
    let argument = pasted_log().trim_end().to_string();
    assert!(
        effects.contains(&Effect::FollowUp(argument.into())),
        "{effects:?}"
    );
}

/// `/remove-followup N` counts follow-ups only, as the queue numbers
/// them, and the notice names the message removed.
#[test]
fn remove_followup_numbers_follow_ups_only_and_names_the_message() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let _ = core.on_pending_input(vec![
        queued(PendingKind::Steering, "next step"),
        queued(PendingKind::FollowUp { held: false }, "first"),
        PendingInput {
            id: 13,
            ..queued(
                PendingKind::FollowUp { held: false },
                "second\n  with a long tail",
            )
        },
    ]);
    let rows = core.live_frame();
    assert!(rows.iter().any(|l| l.contains("↳ next step")), "{rows:?}");
    assert!(rows.iter().any(|l| l.contains("↳ 1. first")), "{rows:?}");
    assert!(rows.iter().any(|l| l.contains("↳ 2. second")), "{rows:?}");
    for c in "/remove-followup 2".chars() {
        let _ = core.on_input(InputEvent::Char(c));
    }
    let effects = core.on_input(InputEvent::Enter);
    assert!(effects.contains(&Effect::RemoveFollowUp { number: 2, id: 13 }));
    let _ = core.on_removed_followup(2, Ok(vec!["second\n  with a long tail".to_string()]));
    let posted: Vec<String> = core.pending_notices.drain(..).map(|n| n.text).collect();
    assert_eq!(
        posted,
        vec!["removed follow-up 2: second with a long tail".to_string()]
    );
}

#[test]
fn remove_followup_without_that_follow_up_warns_and_sends_nothing() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let _ = core.on_pending_input(vec![queued(PendingKind::Steering, "only steering")]);
    for c in "/remove-followup 1".chars() {
        let _ = core.on_input(InputEvent::Char(c));
    }
    let effects = core.on_input(InputEvent::Enter);
    assert!(
        !effects
            .iter()
            .any(|e| matches!(e, Effect::RemoveFollowUp { .. })),
        "steering is not a follow-up: {effects:?}"
    );
    let posted: Vec<String> = core.pending_notices.drain(..).map(|n| n.text).collect();
    assert_eq!(posted, vec!["no follow-up 1 to remove".to_string()]);
}

/// `/steer` and `/followup` send the text as typed after the command word.
#[test]
fn steer_and_followup_keep_inner_spacing_and_newlines() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let _ = core.on_control_reply(Ok(ControlReply::Started(9)));
    core.composer.load_draft("/steer alpha  beta\n  gamma  ", 0);
    let effects = core.on_input(InputEvent::Enter);
    assert!(
        effects.contains(&Effect::Steer(9, "alpha  beta\n  gamma".into())),
        "{effects:?}"
    );
    core.composer
        .load_draft("/followup  first  line\n\tsecond ", 0);
    let effects = core.on_input(InputEvent::Enter);
    assert!(
        effects.contains(&Effect::FollowUp("first  line\n\tsecond".into())),
        "{effects:?}"
    );
}

#[test]
fn composer_routes_prompt_steer_followup_interrupt_and_quit() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    for c in "fix it".chars() {
        let _ = core.on_input(InputEvent::Char(c));
    }
    let effects = core.on_input(InputEvent::Enter);
    assert!(effects.contains(&Effect::Prompt("fix it".into())));
    assert_eq!(core.draft(), "");
    // Session rejects the turn: draft is retained.
    let effects = core.on_control_reply(Err(Fault::Busy));
    assert_eq!(core.draft(), "fix it");
    assert!(effects.iter().any(|e| matches!(e, Effect::Live(_))));
    // Resubmit the restored text and accept it; now Enter steers,
    // Alt+Enter follows up, Ctrl-C stops.
    let effects = core.on_input(InputEvent::Enter);
    assert!(effects.contains(&Effect::Prompt("fix it".into())));
    assert_eq!(core.draft(), "");
    let _ = core.on_control_reply(Ok(ControlReply::Started(11)));
    for c in "also this".chars() {
        let _ = core.on_input(InputEvent::Char(c));
    }
    let effects = core.on_input(InputEvent::Enter);
    assert!(effects.contains(&Effect::Steer(11, "also this".into())));
    let _ = core.on_control_reply(Ok(ControlReply::Queued(11)));
    for c in "later".chars() {
        let _ = core.on_input(InputEvent::Char(c));
    }
    let effects = core.on_input(InputEvent::FollowUpSubmit);
    assert!(effects.contains(&Effect::FollowUp("later".into())));
    let effects = core.on_input(InputEvent::InterruptKey);
    assert!(effects.contains(&Effect::Interrupt(11)));
    // Idle + empty draft: Ctrl-C quits on the second press; Escape does
    // nothing and never quits.
    let _ = core.on_live(LiveEvent::Completed {
        turn: 11,
        through: 3,
    });
    let effects = core.on_input(InputEvent::Escape);
    assert!(!effects.contains(&Effect::Quit));
    assert!(effects.is_empty());
    let effects = core.on_input(InputEvent::InterruptKey);
    assert!(!effects.contains(&Effect::Quit));
    let effects = core.on_input(InputEvent::InterruptKey);
    assert!(effects.contains(&Effect::Quit));
    assert!(core.is_quit());
}

#[test]
fn a_started_turn_can_be_interrupted_and_keeps_the_sent_prompt_held() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    for ch in "go".chars() {
        let _ = core.on_input(InputEvent::Char(ch));
    }
    let _ = core.on_input(InputEvent::Enter);
    let effects = core.on_live(LiveEvent::Started {
        turn: 4,
        cause: crate::contracts::TurnCause::Prompt,
    });
    // The prompt is not printed yet, so this draws nothing.
    assert!(effects.is_empty(), "{effects:?}");
    assert!(core.prompt_in_flight());
    assert_eq!(core.active_turn(), Some(4));
}

#[test]
fn a_message_that_starts_with_a_path_is_sent() {
    for (draft, sent) in [
        ("/Users/me/my\\ shot.png what is this", true),
        ("/tmp/a.png", true),
        ("/nonsense and more", false),
    ] {
        let mut core = TerminalCore::new(60, 12);
        let _ = core.on_attached(idle_snapshot(0));
        core.set_draft(draft);
        let effects = core.on_input(InputEvent::Enter);
        let prompt = effects
            .iter()
            .any(|effect| matches!(effect, Effect::Prompt(text) if text == draft));
        assert_eq!(prompt, sent, "{draft}: {effects:?}");
    }
}
