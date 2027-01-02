//! Finding, opening, starting and naming sessions, through the real session
//! port and the real terminal loop.

use mote::clients::port::SessionPort as _;
use mote::clients::tui::composer::KeyStroke;
use mote::clients::tui::{InputEvent, TerminalCore};
use mote::contracts::{ControlReply, Stop};
use mote::session::catalog::SessionRow;

use super::picker::{
    RunningTerminal, finish_terminal, latest_live_contains, prompt_events, start_terminal,
    trace_contains, typed_events, wait_for,
};
use super::{
    Attempt, Fixture, Gate, QueueModel, session_with_held_follow_up, turn_ok, wait_idle, within,
};

fn labels(rows: &[SessionRow]) -> Vec<&str> {
    rows.iter().map(SessionRow::label).collect()
}

/// JSONL lists neither names nor prompts, so Mote reads them itself. A
/// session nothing was said in is left out, and a damaged one is not.
#[tokio::test]
async fn rows_have_names_or_prompts_and_leave_out_empty_sessions() {
    let fx = Fixture::new();
    let model = QueueModel::new();
    model.reply("one", vec![]);
    model.reply("two", vec![]);
    let hl = fx.headless(model.clone(), None);
    within(hl.create("a")).await.unwrap();
    turn_ok(&hl, "\nfirst line\nsecond line").await;
    within(hl.create("b")).await.unwrap();
    turn_ok(&hl, "other prompt").await;
    assert_eq!(
        within(hl.rename_session("  my\tname ")).await.unwrap(),
        "my name"
    );
    within(hl.rename_session(" \n ")).await.unwrap_err();
    std::fs::write(
        fx.store_root.join("damaged.jsonl"),
        std::fs::read_to_string(fx.store_root.join("a.jsonl"))
            .unwrap()
            .replace("\"id\":\"a\"", "\"id\":\"damaged\"")
            .replace("\"kind\":\"user\"", "\"kind\":\"unknown\""),
    )
    .unwrap();
    within(hl.create("empty")).await.unwrap();

    let rows = within(hl.session_rows(false)).await.unwrap();
    assert_eq!(labels(&rows), ["first line", "my name", "damaged"]);
    assert!(
        rows.iter()
            .all(|row| !row.current && !row.missing_directory)
    );

    let fault = within(hl.latest_session()).await.unwrap_err();
    assert!(
        format!("{fault:?}").contains("no saved session here has a time of last use"),
        "{fault:?}"
    );
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn a_session_name_never_reaches_the_model() {
    let fx = Fixture::new();
    let model = QueueModel::new();
    model.reply("one", vec![]);
    model.reply("two", vec![]);
    let hl = fx.headless(model.clone(), None);
    within(hl.create("a")).await.unwrap();
    turn_ok(&hl, "hello").await;
    within(hl.rename_session("secret-name")).await.unwrap();
    turn_ok(&hl, "again").await;
    let sent = format!("{:?}", model.requests());
    assert!(sent.contains("again"));
    assert!(!sent.contains("secret-name"), "{sent}");
    assert_eq!(
        within(hl.session_title()).await.unwrap().as_deref(),
        Some("secret-name")
    );
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn a_failed_switch_keeps_or_reopens_the_previous_session() {
    let fx = Fixture::new();
    let model = QueueModel::new();
    model.reply("one", vec![]);
    model.reply("two", vec![]);
    model.reply("three", vec![]);
    let hl = fx.headless(model.clone(), None);
    within(hl.create("a")).await.unwrap();
    turn_ok(&hl, "hello").await;
    within(hl.create("b")).await.unwrap();
    turn_ok(&hl, "hello b").await;

    // An unknown ID is refused before the open session closes.
    let host = hl.ui_host().unwrap();
    within(hl.switch_session("nope")).await.unwrap_err();
    assert!(std::sync::Arc::ptr_eq(&host, &hl.ui_host().unwrap()));

    // A damaged one fails only after that, so `b` has to come back.
    let path = fx.store_root.join("a.jsonl");
    let damaged = std::fs::read_to_string(&path)
        .unwrap()
        .replace("\"kind\":\"user\"", "\"kind\":\"unknown\"");
    std::fs::write(&path, damaged).unwrap();
    within(hl.switch_session("a")).await.unwrap_err();
    assert_eq!(hl.session_id().as_deref(), Some("b"));
    assert_eq!(hl.confirmed_through(), 2);
    turn_ok(&hl, "still works").await;
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn a_session_whose_directory_is_gone_is_listed_but_not_opened() {
    let fx = Fixture::new();
    let model = QueueModel::new();
    model.reply("one", vec![]);
    let hl = fx.headless(model.clone(), None);
    within(hl.create("a")).await.unwrap();
    turn_ok(&hl, "hello").await;
    let elsewhere = fx.root.path().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let child = within(hl.fork(2, Some(elsewhere.clone()))).await.unwrap();
    within(hl.switch_session("a")).await.unwrap();
    std::fs::remove_dir(&elsewhere).unwrap();

    assert_eq!(within(hl.session_rows(false)).await.unwrap().len(), 1);
    let rows = within(hl.session_rows(true)).await.unwrap();
    let gone = rows
        .iter()
        .find(|row| row.descriptor.id == child.id)
        .unwrap();
    assert!(gone.missing_directory);
    let fault = within(hl.switch_session(&child.id)).await.unwrap_err();
    assert!(format!("{fault:?}").contains("no longer exists"));
    assert_eq!(hl.session_id().as_deref(), Some("a"));
    within(hl.shutdown()).await;
}

/// `/new`, a prompt, `/resume` and choosing the first session, by keyboard.
#[tokio::test]
async fn new_resume_and_name_work_from_the_terminal() {
    let fx = Fixture::new();
    let model = QueueModel::new();
    model.reply("first answer", vec![]);
    model.reply("second answer", vec![]);
    model.reply("third answer", vec![]);
    let hl = fx.headless(model.clone(), None);
    within(hl.create("s1")).await.unwrap();
    let RunningTerminal {
        input,
        trace,
        handle,
    } = start_terminal(&hl);
    let send = |events: Vec<InputEvent>| events.into_iter().for_each(|event| input.push(event));

    send(prompt_events("first question"));
    wait_for(|| trace_contains(&trace, "first answer") && !hl.is_busy()).await;
    send(prompt_events("/name  parser work"));
    wait_for(|| trace_contains(&trace, "session named: parser work")).await;
    send(prompt_events("/new"));
    wait_for(|| hl.session_id().as_deref() != Some("s1") && hl.session_id().is_some()).await;
    let second = hl.session_id().unwrap();
    wait_for(|| trace_contains(&trace, &format!("session {second}"))).await;
    send(prompt_events("second question"));
    wait_for(|| trace_contains(&trace, "second answer") && !hl.is_busy()).await;

    send(prompt_events("/resume"));
    wait_for(|| latest_live_contains(&trace, "Resume session · this directory")).await;
    assert!(latest_live_contains(&trace, "parser work"));
    assert!(latest_live_contains(&trace, "open now"));
    input.push(InputEvent::Key(KeyStroke::named("ctrl+a", None)));
    wait_for(|| latest_live_contains(&trace, "Resume session · every directory")).await;
    send(typed_events("parser"));
    wait_for(|| {
        latest_live_contains(&trace, "filter> parser")
            && !latest_live_contains(&trace, "second question")
    })
    .await;
    input.push(InputEvent::Enter);
    wait_for(|| hl.session_id().as_deref() == Some("s1")).await;
    wait_for(|| trace_contains(&trace, "session s1")).await;

    // Straight to a session by ID, then back by name.
    send(prompt_events(&format!("/resume {second}")));
    wait_for(|| hl.session_id() == Some(second.clone())).await;
    send(prompt_events("/resume parser work"));
    wait_for(|| hl.session_id().as_deref() == Some("s1")).await;
    send(prompt_events("/resume nothing-like-it"));
    wait_for(|| trace_contains(&trace, "no session has the ID or name nothing-like-it")).await;
    wait_for(|| latest_live_contains(&trace, "/resume nothing-like-it")).await;
    within(finish_terminal(input, handle)).await.unwrap();

    let through = hl.confirmed_through();
    turn_ok(&hl, "third question").await;
    assert_eq!(hl.confirmed_through(), through + 2);
    assert!(
        format!("{:?}", model.requests().last().unwrap()).contains("first question"),
        "the resumed history is sent"
    );
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn quit_and_ctrl_d_leave_mote() {
    let ctrl_d = || InputEvent::Key(KeyStroke::named("ctrl+d", None));
    let fx = Fixture::new();
    let no_model = QueueModel::new();
    let hl = fx.headless(no_model.clone(), None);
    within(hl.create("s1")).await.unwrap();

    for command in ["/quit", "/exit"] {
        let RunningTerminal {
            input,
            trace: _trace,
            handle,
        } = start_terminal(&hl);
        prompt_events(command)
            .into_iter()
            .for_each(|event| input.push(event));
        within(handle).await.unwrap().unwrap();
    }

    let RunningTerminal {
        input,
        trace,
        handle,
    } = start_terminal(&hl);
    typed_events("xyz")
        .into_iter()
        .for_each(|event| input.push(event));
    input.push(InputEvent::Home);
    input.push(ctrl_d());
    wait_for(|| latest_live_contains(&trace, "yz") && !latest_live_contains(&trace, "xyz")).await;
    assert!(!handle.is_finished(), "with text it deletes");
    input.push(ctrl_d());
    input.push(ctrl_d());
    input.push(ctrl_d());
    within(handle).await.unwrap().unwrap();
    within(hl.shutdown()).await;
}

/// `/resume`, `/new` and `/rewind` would end the turn or drop queued messages,
/// so they refuse and leave the command in the composer.
#[tokio::test]
async fn leaving_a_session_waits_for_the_turn_and_the_queue() {
    let fx = Fixture::new();
    let model = QueueModel::new();
    let gate = Gate::new();
    model.attempt_with(Attempt::fail(Stop::Failed).hold(&gate));
    let hl = fx.headless(model.clone(), None);
    within(hl.create("s1")).await.unwrap();
    assert!(matches!(
        within(hl.prompt("question".to_string().into()))
            .await
            .unwrap(),
        ControlReply::Started(_)
    ));
    within(hl.followup("queued".to_string().into()))
        .await
        .unwrap();

    let refused = async |command: &str| {
        let mut core = TerminalCore::new(100, 24);
        core.on_attached(within(hl.attach()).await.unwrap().snapshot);
        core.on_definitions(hl.command_definitions().await);
        for event in prompt_events(command) {
            let effects = core.on_input(event);
            assert!(
                !format!("{effects:?}").contains("Session"),
                "{command}: {effects:?}"
            );
        }
        assert_eq!(core.draft(), command);
        format!("{:?}", core.take_notice_effects())
    };
    for command in ["/resume", "/new", "/rewind"] {
        assert!(
            refused(command)
                .await
                .contains("finish or interrupt the current turn first")
        );
    }
    gate.release();
    wait_idle(&hl).await;
    for command in ["/resume s2", "/new", "/rewind"] {
        let notice = refused(command).await;
        assert!(
            notice.contains("1 queued message would be lost"),
            "{notice}"
        );
    }
    within(hl.shutdown()).await;
}

/// `/fork` and `/reload` would drop queued messages too. The operations
/// themselves refuse, so the answer comes back through the terminal loop.
#[tokio::test]
async fn a_refused_fork_or_reload_keeps_the_queue_on_screen() {
    let fx = Fixture::new();
    let model = QueueModel::new();
    let hl = session_with_held_follow_up(&fx, &model).await;

    for command in ["/fork 2", "/reload"] {
        let RunningTerminal {
            input,
            trace,
            handle,
        } = start_terminal(&hl);
        wait_for(|| latest_live_contains(&trace, "waiting words")).await;
        for event in prompt_events(command) {
            input.push(event);
        }
        wait_for(|| trace_contains(&trace, "queued message would be lost")).await;
        // The command is back in the composer, as `/new` leaves it, so what
        // is typed next follows it.
        input.push(InputEvent::Char('x'));
        let typed = format!("{command}x");
        wait_for(|| {
            latest_live_contains(&trace, &typed) && latest_live_contains(&trace, "waiting words")
        })
        .await;
        assert!(!trace_contains(&trace, "invalid:"), "{command}");
        assert!(!trace_contains(&trace, "reloaded"), "{command}");
        assert_eq!(hl.session_id().as_deref(), Some("s1"), "{command}");
        assert_eq!(hl.queue().len(), 1, "{command}");
        within(finish_terminal(input, handle)).await.unwrap();
    }
    within(hl.shutdown()).await;
}

/// `mote --resume` opens the list over a fresh session.
#[tokio::test]
async fn a_list_asked_for_at_launch_opens_once() {
    let fx = Fixture::new();
    let model = QueueModel::new();
    model.reply("one", vec![]);
    let hl = fx.headless(model.clone(), None);
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, "hello").await;
    within(hl.create("s2")).await.unwrap();
    hl.request_session_picker(String::new());
    let RunningTerminal {
        input,
        trace,
        handle,
    } = start_terminal(&hl);
    wait_for(|| latest_live_contains(&trace, "Resume session")).await;
    assert!(latest_live_contains(&trace, "hello"));
    input.push(InputEvent::Enter);
    wait_for(|| hl.session_id().as_deref() == Some("s1")).await;
    wait_for(|| !latest_live_contains(&trace, "Resume session")).await;
    within(finish_terminal(input, handle)).await.unwrap();
    within(hl.shutdown()).await;
}

/// Opening Mote is not using it: the store hears of a session with its first
/// record, and until then everything that enters it again still works.
#[tokio::test]
async fn a_fresh_session_is_saved_with_its_first_record() {
    let fx = Fixture::new();
    let model = QueueModel::new();
    model.reply("one", vec![]);
    model.reply("two", vec![]);
    let hl = fx.headless(model.clone(), None);
    let saved = || std::fs::read_dir(&fx.store_root).unwrap().count();
    let before = saved();

    let first = within(hl.start()).await.unwrap().id;
    assert_eq!(hl.resume_command(), None);
    assert_eq!(within(hl.session_title()).await.unwrap(), None);
    within(hl.reload()).await.unwrap();
    assert_eq!(hl.session_id(), Some(first.clone()));
    let fault = within(hl.fork(0, None)).await.unwrap_err();
    assert!(
        format!("{fault:?}").contains("nothing to fork"),
        "{fault:?}"
    );
    let second = within(hl.new_session(None)).await.unwrap().id;
    assert_ne!(first, second);
    assert_eq!(saved(), before, "nothing was said, so nothing is saved");

    turn_ok(&hl, "hello").await;
    assert_eq!(saved(), before + 1);
    let records = super::session_records(&fx.store_root, &format!("{second}.jsonl"));
    assert_eq!(records.len(), 2);
    assert!(hl.resume_command().unwrap().contains(&second));

    // A failed switch comes back to a session that is still not saved.
    let third = within(hl.new_session(None)).await.unwrap().id;
    let path = fx.store_root.join(format!("{second}.jsonl"));
    let damaged = std::fs::read_to_string(&path)
        .unwrap()
        .replace("\"kind\":\"user\"", "\"kind\":\"unknown\"");
    std::fs::write(&path, damaged).unwrap();
    within(hl.switch_session(&second)).await.unwrap_err();
    assert_eq!(hl.session_id(), Some(third.clone()));
    assert_eq!(saved(), before + 1);

    // A name is worth keeping, so it saves the session too.
    within(hl.rename_session("later")).await.unwrap();
    within(hl.reload()).await.unwrap();
    assert_eq!(saved(), before + 2);
    turn_ok(&hl, "hello again").await;
    assert_eq!(hl.confirmed_through(), 3);
    within(hl.shutdown()).await;
}
