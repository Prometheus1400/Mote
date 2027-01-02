use super::*;

/// Plain text of every committed row in `effects`.
fn commit_text(effects: &[Effect]) -> Vec<String> {
    effects
        .iter()
        .flat_map(|effect| match effect {
            Effect::Commit(lines) => lines.clone(),
            _ => Vec::new(),
        })
        .collect()
}
use crate::contracts::{EffortState, EffortStatus, Phase, Snapshot};
use crate::providers::effort::{EffortChoice, EffortLevel, EffortSupport, ResolvedEffort};

fn snapshot(effort: EffortState) -> Snapshot {
    Snapshot {
        ended_undelivered: None,
        session: Some("s1".to_string()),
        turn: None,
        phase: Phase::Idle,
        step: 0,
        attempt: 0,
        through: 0,
        confirmed_through: 0,
        pending_input: Vec::new(),
        partial_reply: String::new(),
        partial_thinking: String::new(),
        provisional_tool: None,
        calls: Vec::new(),
        effort,
    }
}

fn level(value: EffortLevel) -> EffortChoice {
    EffortChoice::Level(value)
}

fn resolved(value: EffortLevel) -> ResolvedEffort {
    ResolvedEffort {
        requested: level(value),
        effective: Some(value),
        native: crate::providers::effort::NativeEffort::Level(value),
        output_reserve: 0,
        adjustment: None,
    }
}

#[test]
fn idle_extension_accepted_turn_zero_does_not_stick_active() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let effects = core.on_live(LiveEvent::Accepted {
        turn: 0,
        record: Record {
            pos: 1,
            entry: Entry::Extension(crate::contracts::ExtensionEntry {
                owner: "ext".to_string(),
                kind: "note".to_string(),
                payload: serde_json::Value::Null,
            }),
        },
    });
    assert!(
        commits(&effects).is_empty(),
        "extension entry prints no row"
    );
    // Idle Ctrl-C quits on the second press; an active turn would emit
    // Interrupt instead.
    let _ = core.on_input(InputEvent::InterruptKey);
    let effects = core.on_input(InputEvent::InterruptKey);
    assert!(
        effects.iter().any(|e| matches!(e, Effect::Quit)),
        "turn 0 must not mark the core active: {effects:?}"
    );
    assert!(!effects.iter().any(|e| matches!(e, Effect::Interrupt(_))));
}

#[test]
fn save_failure_is_fatal_effect() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let _ = core.on_live(LiveEvent::Preview {
        turn: 5,
        step: 1,
        attempt: 1,
        preview: Preview::Text("partial".to_string()).into(),
    });
    let effects = core.on_live(LiveEvent::Failed {
        turn: 5,
        fault: Fault::Save("disk full".to_string()),
        undelivered: None,
    });
    assert!(effects.iter().any(|e| matches!(e, Effect::Live(_))));
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::Fatal(Fault::Save(_)))),
        "a save failure must exit the terminal erroring: {effects:?}"
    );
}

#[test]
fn effort_command_submits_without_restoring_draft_on_error() {
    let mut core = TerminalCore::new(80, 24);
    let _ = core.on_attached(snapshot(EffortState::default()));
    for c in "/effort xhigh".chars() {
        let _ = core.on_input(InputEvent::Char(c));
    }
    let effects = core.on_input(InputEvent::Enter);
    assert!(effects.iter().any(|effect| matches!(
        effect,
        Effect::Effort { arguments } if arguments == &vec!["xhigh".to_string()]
    )));
    assert!(core.draft().is_empty(), "the command leaves the composer");
    let effects = core.on_effort_command(Err(Fault::Invalid(
        "effort xhigh is not available on this route; available: low, high".to_string(),
    )));
    assert!(core.draft().is_empty(), "errors never restore the draft");
    assert!(
        commit_text(&effects)
            .iter()
            .chain(commit_text(&core.take_notice_effects()).iter())
            .any(|t| t.contains("not available on this route")),
        "{effects:?}"
    );
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, Effect::EffortRefresh))
    );
}

#[test]
fn ctrl_o_toggles_expansion_twice_back_to_start_and_keeps_draft_and_cursor() {
    let mut core = TerminalCore::new(80, 24);
    let _ = core.on_attached(snapshot(EffortState::default()));
    for c in "half typed".chars() {
        let _ = core.on_input(InputEvent::Char(c));
    }
    let _ = core.on_input(InputEvent::Left);
    let cursor = core.composer.cursor();
    assert!(!core.expanded());

    let effects = core.on_input(InputEvent::Key(KeyStroke::named("ctrl+o", None)));
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, Effect::ReplayView))
    );
    assert!(core.expanded());
    assert_eq!(core.draft(), "half typed");
    assert_eq!(core.composer.cursor(), cursor);

    let effects = core.on_input(InputEvent::Key(KeyStroke::named("ctrl+o", None)));
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, Effect::ReplayView))
    );
    assert!(!core.expanded());
    assert_eq!(core.replay_view(), ReplayView::default());
    assert_eq!(core.draft(), "half typed");
    assert_eq!(core.composer.cursor(), cursor);
}

#[test]
fn expanded_replay_uses_larger_row_and_byte_budgets_and_collapsed_keeps_today() {
    let collapsed = ReplayView::default().budget();
    assert_eq!(collapsed.rows, TRANSCRIPT_ROW_BUDGET);
    assert_eq!(collapsed.source_bytes, TRANSCRIPT_SOURCE_BYTE_BUDGET);
    let expanded = ReplayView {
        expanded: true,
        ..ReplayView::default()
    }
    .budget();
    assert_eq!(expanded.rows, EXPANDED_ROW_BUDGET);
    assert_eq!(expanded.source_bytes, EXPANDED_SOURCE_BYTE_BUDGET);
    assert_eq!(expanded.records, usize::MAX);
    let all = ReplayView {
        history: HistoryDepth::All,
        ..ReplayView::default()
    }
    .budget();
    assert_eq!(all.rows, usize::MAX);
    assert_eq!(all.source_bytes, usize::MAX);
    assert_eq!(all.records, usize::MAX);
}

#[test]
fn history_command_sets_depth_and_rejects_bad_arguments_without_replay() {
    let mut core = TerminalCore::new(80, 24);
    let _ = core.on_attached(snapshot(EffortState::default()));
    let effects = core.submit_history(&["12".to_string()]);
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, Effect::ReplayView))
    );
    assert_eq!(core.replay_view().history, HistoryDepth::Records(12));
    let effects = core.submit_history(&["all".to_string()]);
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, Effect::ReplayView))
    );
    assert_eq!(core.replay_view().history, HistoryDepth::All);
    for bad in [
        vec![],
        vec!["0".to_string()],
        vec!["x".to_string()],
        vec!["all".to_string(), "x".to_string()],
    ] {
        let effects = core.submit_history(&bad);
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, Effect::ReplayView))
        );
        assert_eq!(
            core.replay_view().history,
            HistoryDepth::All,
            "bad argument keeps the depth"
        );
        assert!(
            commit_text(&effects)
                .iter()
                .any(|t| t.contains("usage: /history")),
            "{effects:?}"
        );
    }
    let effects = core.submit_history(&["999999".to_string()]);
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, Effect::ReplayView))
    );
    assert_eq!(core.replay_view().history, HistoryDepth::Records(999999));
}

#[test]
fn badge_is_absent_until_route_capability_is_known() {
    let mut core = TerminalCore::new(80, 24);
    let _ = core.on_attached(snapshot(EffortState {
        selected: level(EffortLevel::Medium),
        pending: None,
        active: None,
    }));
    assert_eq!(core.effort_display(), Default::default());
    let _ = core.on_effort_status(Ok(EffortStatus {
        state: EffortState::default(),
        support: EffortSupport::validated(vec![
            EffortLevel::Low,
            EffortLevel::Medium,
            EffortLevel::High,
        ])
        .unwrap(),
        next: resolved(EffortLevel::Medium),
    }));
    let display = core.effort_display();
    assert_eq!(display.badge.as_deref(), Some("medium"));
    assert_eq!(display.requested.as_deref(), Some("medium"));
    assert_eq!(display.effective.as_deref(), Some("medium"));
    assert_eq!(display.next, None);
}

#[test]
fn unknown_route_support_shows_no_badge_text() {
    let mut core = TerminalCore::new(80, 24);
    let _ = core.on_attached(snapshot(EffortState {
        selected: level(EffortLevel::Medium),
        pending: None,
        active: None,
    }));
    let _ = core.on_effort_status(Ok(EffortStatus {
        state: EffortState::default(),
        support: EffortSupport::Unknown,
        next: resolved(EffortLevel::Medium),
    }));
    let display = core.effort_display();
    assert_eq!(
        display.badge, None,
        "no 'unknown' words in the default footer"
    );
    assert_eq!(display.requested.as_deref(), Some("medium"));
}

#[test]
fn pending_save_and_active_request_show_next_level_in_text() {
    let mut core = TerminalCore::new(80, 24);
    let _ = core.on_attached(snapshot(EffortState {
        selected: level(EffortLevel::Medium),
        pending: Some(level(EffortLevel::High)),
        active: Some(resolved(EffortLevel::Medium)),
    }));
    let _ = core.on_effort_status(Ok(EffortStatus {
        state: EffortState::default(),
        support: EffortSupport::validated(vec![
            EffortLevel::Low,
            EffortLevel::Medium,
            EffortLevel::High,
        ])
        .unwrap(),
        next: resolved(EffortLevel::Medium),
    }));
    let display = core.effort_display();
    assert_eq!(display.badge.as_deref(), Some("medium · next high"));
    assert_eq!(display.next.as_deref(), Some("high"));
}

#[test]
fn live_effort_event_updates_state_and_requests_refresh_without_transcript_rows() {
    let mut core = TerminalCore::new(80, 24);
    let _ = core.on_attached(snapshot(EffortState::default()));
    let effects = core.on_live(LiveEvent::Effort(EffortState {
        selected: level(EffortLevel::High),
        pending: None,
        active: None,
    }));
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, Effect::EffortRefresh))
    );
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, Effect::Commit(_))),
        "effort changes never commit scrollback rows"
    );
}
