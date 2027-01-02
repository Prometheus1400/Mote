//! `/rewind` and the double Escape, through the real session port and the
//! real terminal loop.

use mote::clients::tui::InputEvent;

use super::picker::{
    RunningTerminal, finish_terminal, latest_live_contains, prompt_events, start_terminal,
    trace_contains, typed_events, wait_for,
};
use super::{Fixture, QueueModel, session_records, turn_ok, within};

const PICKER: &str = "Rewind · files on disk are not changed";

/// The conversation `s1` with the prompts "first question", "second question"
/// and "third question".
async fn three_prompts() -> (
    Fixture,
    crate::scripted::Scripted,
    std::sync::Arc<mote::clients::local::LocalClient>,
) {
    let fx = Fixture::new();
    let model = QueueModel::new();
    model.reply("first answer", vec![]);
    model.reply("second answer", vec![]);
    model.reply("third answer", vec![]);
    let hl = fx.headless(model.clone(), None);
    within(hl.create("s1")).await.unwrap();
    for prompt in ["first question", "second question", "third question"] {
        turn_ok(&hl, prompt).await;
    }
    (fx, model, hl)
}

fn saved(fx: &Fixture) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(&fx.store_root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.ends_with(".jsonl"))
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn a_rewind_ends_before_the_prompt_and_keeps_the_original() {
    let (fx, model, hl) = three_prompts().await;
    let file = fx.write("work/edited.txt", "changed by the agent");
    let original = std::fs::read(fx.store_root.join("s1.jsonl")).unwrap();

    let targets = within(hl.rewind_targets()).await.unwrap();
    let prompts: Vec<_> = targets
        .iter()
        .map(|target| (target.prompt, target.text.as_str(), target.fork_at))
        .collect();
    assert_eq!(
        prompts,
        [
            (1, "first question", None),
            (3, "second question", Some(2)),
            (5, "third question", Some(4)),
        ]
    );

    let rewound = within(hl.rewind(3)).await.unwrap();
    assert_eq!(rewound.draft, "second question");
    assert_eq!(rewound.original.as_deref(), Some("first question"));
    let fork = hl.session_id().unwrap();
    assert_ne!(fork, "s1");
    assert_eq!(hl.confirmed_through(), 2);
    assert_eq!(
        saved(&fx),
        ["s1.jsonl"],
        "nothing is copied until it is used"
    );
    assert!(
        hl.resume_command()
            .unwrap()
            .starts_with("mote --session s1"),
        "quitting now points at the original"
    );
    assert!(
        within(hl.session_info())
            .await
            .unwrap()
            .contains("resume     nothing saved yet")
    );
    assert!(within(hl.has_prompt()).await.unwrap());

    model.reply("new answer", vec![]);
    turn_ok(&hl, "second, changed").await;
    let sent = format!("{:?}", model.requests().last().unwrap().input);
    for kept in ["first question", "first answer", "second, changed"] {
        assert!(sent.contains(kept), "{sent}");
    }
    for gone in ["second question", "second answer", "third question"] {
        assert!(!sent.contains(gone), "{sent}");
    }
    assert_eq!(
        session_records(&fx.store_root, &format!("{fork}.jsonl")).len(),
        4
    );
    assert_eq!(
        std::fs::read(fx.store_root.join("s1.jsonl")).unwrap(),
        original
    );
    assert_eq!(
        std::fs::read_to_string(file).unwrap(),
        "changed by the agent"
    );

    let rows = within(hl.session_rows(false)).await.unwrap();
    let row = rows.iter().find(|row| row.descriptor.id == fork).unwrap();
    assert_eq!(row.descriptor.lineage.parent.as_deref(), Some("s1"));
    assert_eq!(row.descriptor.lineage.forked_through, Some(2));
    assert_eq!(row.label(), "second, changed", "forks are told apart");
    let parent = rows.iter().find(|row| row.descriptor.id == "s1").unwrap();
    assert_eq!(parent.label(), "first question");
    within(hl.switch_session("s1")).await.unwrap();
    assert_eq!(hl.confirmed_through(), 6);
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn rewinding_to_the_first_prompt_starts_a_new_session() {
    let (fx, model, hl) = three_prompts().await;
    within(hl.rename_session("parser work")).await.unwrap();
    let rewound = within(hl.rewind(1)).await.unwrap();
    assert_eq!(rewound.draft, "first question");
    assert_eq!(rewound.original.as_deref(), Some("parser work"));
    assert_eq!(hl.confirmed_through(), 0);
    assert_eq!(hl.resume_command(), None);
    assert_eq!(within(hl.session_title()).await.unwrap(), None);
    assert!(within(hl.rewind_targets()).await.unwrap().is_empty());
    assert_eq!(saved(&fx), ["s1.jsonl"]);

    model.reply("new answer", vec![]);
    turn_ok(&hl, "start over").await;
    let id = hl.session_id().unwrap();
    let rows = within(hl.session_rows(false)).await.unwrap();
    let row = rows.iter().find(|row| row.descriptor.id == id).unwrap();
    assert_eq!(row.descriptor.lineage.parent, None);
    within(hl.shutdown()).await;
}

/// Until it is saved, a rewound session is read from its parent, and
/// everything that enters it again still works.
#[tokio::test]
async fn an_unsaved_rewind_can_be_rewound_reloaded_and_named() {
    let (fx, model, hl) = three_prompts().await;
    within(hl.rewind(5)).await.unwrap();
    let targets = within(hl.rewind_targets()).await.unwrap();
    assert_eq!(targets.len(), 2);
    within(hl.rewind(3)).await.unwrap();
    let id = hl.session_id().unwrap();
    assert_eq!(saved(&fx), ["s1.jsonl"]);

    within(hl.reload()).await.unwrap();
    assert_eq!(hl.session_id(), Some(id.clone()));
    assert_eq!(hl.confirmed_through(), 2);

    // A switch that fails comes back to the unsaved fork.
    std::fs::write(fx.store_root.join("broken.jsonl"), "").unwrap();
    within(hl.switch_session("broken")).await.unwrap_err();
    assert_eq!(hl.confirmed_through(), 2);
    assert_eq!(within(hl.rewind_targets()).await.unwrap().len(), 1);

    // A name is worth keeping, so it saves the fork. Reload waits for that.
    within(hl.rename_session("other way")).await.unwrap();
    within(hl.reload()).await.unwrap();
    let id = hl.session_id().unwrap();
    let rows = within(hl.session_rows(false)).await.unwrap();
    let row = rows.iter().find(|row| row.descriptor.id == id).unwrap();
    assert_eq!(row.descriptor.lineage.parent.as_deref(), Some("s1"));
    assert_eq!(row.descriptor.lineage.forked_through, Some(2));
    model.reply("new answer", vec![]);
    turn_ok(&hl, "again").await;
    assert_eq!(hl.confirmed_through(), 5);
    within(hl.shutdown()).await;
}

/// `/fork <position>` of an unsaved rewind copies the original.
#[tokio::test]
async fn an_unsaved_rewind_can_be_forked() {
    let (_fx, _model, hl) = three_prompts().await;
    within(hl.rewind(5)).await.unwrap();
    let child = within(hl.fork(2, None)).await.unwrap();
    assert_eq!(child.lineage.parent.as_deref(), Some("s1"));
    assert_eq!(hl.confirmed_through(), 2);
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn a_double_escape_picks_a_prompt_and_puts_it_back_in_the_composer() {
    let (_fx, model, hl) = three_prompts().await;
    model.reply("new answer", vec![]);
    let RunningTerminal {
        input,
        trace,
        handle,
    } = start_terminal(&hl);
    wait_for(|| trace_contains(&trace, "third answer")).await;

    // Anything between two Escapes starts the count again, although the
    // test's clock does not move.
    input.push(InputEvent::Escape);
    input.push(InputEvent::Char('x'));
    input.push(InputEvent::Backspace);
    input.push(InputEvent::Escape);
    input.push(InputEvent::Char('z'));
    // The blank cell after it is where the cursor is.
    wait_for(|| latest_live_contains(&trace, "z ")).await;
    assert!(!trace_contains(&trace, PICKER));
    input.push(InputEvent::Backspace);

    input.push(InputEvent::Escape);
    input.push(InputEvent::Escape);
    wait_for(|| latest_live_contains(&trace, PICKER)).await;
    assert!(latest_live_contains(&trace, "prompt 3"));
    // Newest first, so one step down is the second prompt.
    input.push(InputEvent::Down);
    input.push(InputEvent::Enter);
    wait_for(|| hl.session_id().as_deref() != Some("s1") && hl.session_id().is_some()).await;
    wait_for(|| {
        trace_contains(
            &trace,
            "rewound · files on disk are not changed · \"first question\" is kept in /resume",
        )
    })
    .await;
    wait_for(|| latest_live_contains(&trace, "second question")).await;
    assert!(!latest_live_contains(&trace, PICKER));

    typed_events(" again")
        .into_iter()
        .for_each(|event| input.push(event));
    input.push(InputEvent::Enter);
    wait_for(|| trace_contains(&trace, "new answer") && !hl.is_busy()).await;
    let sent = format!("{:?}", model.requests().last().unwrap().input);
    assert!(sent.contains("second question again"), "{sent}");
    assert!(!sent.contains("third question"), "{sent}");

    // Escape closes the list and leaves the session as it is.
    let fork = hl.session_id();
    prompt_events("/rewind")
        .into_iter()
        .for_each(|event| input.push(event));
    wait_for(|| latest_live_contains(&trace, PICKER)).await;
    input.push(InputEvent::Escape);
    wait_for(|| !latest_live_contains(&trace, PICKER)).await;
    assert_eq!(hl.session_id(), fork);
    within(finish_terminal(input, handle)).await.unwrap();
    within(hl.shutdown()).await;
}
