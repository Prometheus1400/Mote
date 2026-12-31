//! Leaving Mote and clearing a draft: the second press before Mote exits, what
//! it says, and undo after Escape or Ctrl+C.

use std::sync::Arc;
use std::time::Duration;

use mote::commands::builtin_definitions;
use mote::contracts::{LiveEvent, PendingInput, PendingKind};
use mote::terminal::frontend::composer::KeyStroke;
use mote::terminal::{Effect, InputEvent, ManualClock, TerminalCore};

fn core() -> (TerminalCore, Arc<ManualClock>) {
    let clock = Arc::new(ManualClock::new());
    let mut core = TerminalCore::new(80, 24);
    core.set_clock(clock.clone());
    core.on_definitions(Ok(builtin_definitions()));
    (core, clock)
}

fn ctrl_c(core: &mut TerminalCore) -> Vec<Effect> {
    core.on_input(InputEvent::InterruptKey)
}

fn ctrl_d(core: &mut TerminalCore) -> Vec<Effect> {
    core.on_input(InputEvent::Key(KeyStroke::named("ctrl+d", None)))
}

fn typed(core: &mut TerminalCore, text: &str) {
    for c in text.chars() {
        core.on_input(InputEvent::Char(c));
    }
}

/// Type `/quit` unless it is still there, and send it.
fn slash_quit(core: &mut TerminalCore) -> Vec<Effect> {
    if core.draft().is_empty() {
        typed(core, "/quit");
    }
    core.on_input(InputEvent::Enter)
}

fn queue(core: &mut TerminalCore, texts: &[&str]) {
    core.on_live(LiveEvent::PendingInput {
        pending_input: texts
            .iter()
            .enumerate()
            .map(|(id, text)| PendingInput {
                id: id as u64,
                chips: Vec::new(),
                kind: PendingKind::FollowUp,
                text: text.to_string(),
                held: true,
            })
            .collect(),
    });
}

/// The live rows and any notice posted since the last call.
fn seen(core: &mut TerminalCore) -> String {
    let notices = format!("{:?}", core.take_notice_effects());
    notices + &core.live_frame().join("\n")
}

#[test]
fn ctrl_c_quits_only_on_a_second_press_in_time() {
    let (mut core, clock) = core();

    assert!(!ctrl_c(&mut core).contains(&Effect::Quit));
    assert!(seen(&mut core).contains("Press Ctrl+C again to exit"));
    assert!(core.wants_tick(), "a tick removes the hint");

    clock.advance(Duration::from_secs(3));
    assert!(!core.on_input(InputEvent::Tick).is_empty());
    assert!(!seen(&mut core).contains("again to exit"));
    assert!(!core.wants_tick());
    assert!(!ctrl_c(&mut core).contains(&Effect::Quit), "it expired");

    // Any other key withdraws it, even when the draft ends up empty.
    typed(&mut core, "a");
    core.on_input(InputEvent::Backspace);
    assert!(!seen(&mut core).contains("again to exit"));
    assert!(!ctrl_c(&mut core).contains(&Effect::Quit));
    assert!(ctrl_c(&mut core).contains(&Effect::Quit));
}

/// A press that stops a turn or clears a draft is not the first of the two,
/// and does not count as the second.
#[test]
fn a_press_that_does_something_else_does_not_count() {
    let (mut core, _) = core();
    ctrl_c(&mut core);
    core.on_control_reply(Ok(mote::contracts::ControlReply::Started(2)));
    assert!(ctrl_c(&mut core).contains(&Effect::Interrupt(2)));
    core.on_live(LiveEvent::Interrupted {
        turn: 2,
        through: 0,
        undelivered: None,
    });
    assert!(!ctrl_c(&mut core).contains(&Effect::Quit));

    let (mut core, _) = self::core();
    typed(&mut core, "draft");
    ctrl_c(&mut core);
    assert!(!ctrl_c(&mut core).contains(&Effect::Quit));
    assert!(ctrl_c(&mut core).contains(&Effect::Quit));
}

/// Ctrl+D and `/quit` leave at once, unless queued messages would be lost.
#[test]
fn every_way_out_warns_before_losing_queued_messages() {
    type Way = fn(&mut TerminalCore) -> Vec<Effect>;
    let ways: [(&str, Way); 3] = [
        ("ctrl+c", ctrl_c),
        ("ctrl+d", ctrl_d),
        ("/quit", slash_quit),
    ];
    for (name, quit) in &ways[1..] {
        let (mut core, _) = core();
        assert!(quit(&mut core).contains(&Effect::Quit), "{name}");
    }
    for (name, quit) in ways {
        let (mut core, _) = core();
        queue(&mut core, &["one", "two"]);
        assert!(!quit(&mut core).contains(&Effect::Quit), "{name}");
        let shown = seen(&mut core);
        assert!(shown.contains("2 queued messages will be lost"), "{shown}");
        assert!(quit(&mut core).contains(&Effect::Quit), "{name}");
    }
}

#[test]
fn clearing_a_draft_can_be_undone() {
    for clear in [InputEvent::Escape, InputEvent::InterruptKey] {
        let (mut core, _) = core();
        typed(&mut core, "keep me");
        core.on_input(InputEvent::Left);
        core.on_input(clear.clone());
        assert_eq!(core.draft(), "", "{clear:?}");
        core.on_input(InputEvent::Key(KeyStroke::named("ctrl+-", None)));
        assert_eq!(core.draft(), "keep me", "{clear:?}");
        assert_eq!(core.composer().cursor(), 6, "{clear:?}");
    }
}
