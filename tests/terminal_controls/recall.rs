//! Recalling and searching earlier prompts, through the real session port and
//! the real terminal loop, with the prompts read back from either store.

use std::path::Path;
use std::sync::Arc;

use mote::contracts::{Entry, ExtensionEntry, Limits, Model, ModelResolver, Record, RecordData};
use mote::headless::{PersistentConfig, PersistentHeadless, PreparedRoute};
use mote::terminal::frontend::composer::KeyStroke;
use mote::terminal::{InputEvent, SessionPort as _};

use super::picker::{
    RunningTerminal, finish_terminal, latest_live_contains, prompt_events, start_terminal,
    trace_contains, typed_events, wait_for,
};
use super::{Fixture, QueueModel, Resolver, jsonl, turn_ok, within};

const STORES: [&str; 2] = ["sqlite", "jsonl"];

/// A fresh session over the fixture's store, in `directory`.
async fn open(
    fx: &Fixture,
    store: &str,
    directory: &Path,
    model: Arc<QueueModel>,
) -> Arc<PersistentHeadless> {
    let headless = Arc::new(PersistentHeadless::new(PersistentConfig {
        init: (store == "jsonl").then(|| jsonl::init(&fx.store_root, None)),
        home: Some(fx.home.clone()),
        store_root: fx.store_root.clone(),
        directory: directory.to_path_buf(),
        route: Some(PreparedRoute {
            effort: Default::default(),
            model: model as Arc<dyn Model>,
            resolver: Arc::new(Resolver) as Arc<dyn ModelResolver>,
            limits: Limits {
                window: 100_000,
                reserve: 1_000,
                framing: 100,
            },
        }),
        model_alias: None,
        observe: Arc::new(|_, _| {}),
    }));
    within(headless.start()).await.unwrap();
    headless
}

/// Save one session per list of prompts.
async fn save(fx: &Fixture, store: &str, directory: &Path, prompts: &[&str]) -> String {
    let model = QueueModel::new();
    for _ in prompts {
        model.reply("answer", vec![]);
    }
    let hl = open(fx, store, directory, model.clone()).await;
    for prompt in prompts {
        turn_ok(&hl, prompt).await;
    }
    let id = hl.session_id().unwrap();
    within(hl.shutdown()).await;
    id
}

fn key(name: &str) -> InputEvent {
    InputEvent::Key(KeyStroke::named(name, None))
}

#[tokio::test]
async fn up_recalls_prompts_of_this_directory_after_a_restart() {
    for store in STORES {
        let fx = Fixture::new();
        let elsewhere = fx.root.path().join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        save(&fx, store, &elsewhere, &["unrelated question"]).await;
        save(&fx, store, &fx.work, &["first question", "second question"]).await;

        let model = QueueModel::new();
        model.reply("answer", vec![]);
        let hl = open(&fx, store, &fx.work, model.clone()).await;
        let RunningTerminal {
            input,
            trace,
            handle,
        } = start_terminal(&hl);
        let live = |needle: &'static str| latest_live_contains(&trace, needle);

        typed_events("half a draft")
            .into_iter()
            .for_each(|event| input.push(event));
        input.push(InputEvent::Up);
        wait_for(|| live("second question")).await;
        input.push(InputEvent::Up);
        wait_for(|| live("first question")).await;
        input.push(InputEvent::Up);
        input.push(InputEvent::Down);
        wait_for(|| live("second question")).await;
        input.push(InputEvent::Down);
        wait_for(|| live("half a draft")).await;
        assert!(
            !trace_contains(&trace, "unrelated question"),
            "{store}: another directory stays out"
        );

        input.push(InputEvent::Enter);
        wait_for(|| trace_contains(&trace, "answer") && !hl.is_busy()).await;
        within(finish_terminal(input, handle)).await.unwrap();
        let sent = format!("{:?}", model.requests()[0]);
        assert!(sent.contains("half a draft"), "{store}: {sent}");
        assert!(!sent.contains("question"), "{store}: {sent}");
        within(hl.shutdown()).await;
    }
}

#[tokio::test]
async fn the_open_session_offers_its_own_prompts_first() {
    for store in STORES {
        let fx = Fixture::new();
        let a = save(&fx, store, &fx.work, &["shared", "from a"]).await;
        let b = save(&fx, store, &fx.work, &["from b", "shared"]).await;
        let no_model = QueueModel::new();
        let hl = open(&fx, store, &fx.work, no_model.clone()).await;

        for (id, expected) in [
            (&a, ["from a", "shared", "from b"]),
            (&b, ["shared", "from b", "from a"]),
        ] {
            within(hl.switch_session(id)).await.unwrap();
            let texts: Vec<String> = within(hl.saved_prompts(false))
                .await
                .unwrap()
                .into_iter()
                .map(|prompt| prompt.text)
                .collect();
            assert_eq!(texts, expected, "{store}: each once");
        }
        within(hl.shutdown()).await;
    }
}

#[tokio::test]
async fn ctrl_r_searches_and_never_sends() {
    let fx = Fixture::new();
    let elsewhere = fx.root.path().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    save(&fx, "sqlite", &elsewhere, &["unrelated question"]).await;
    save(&fx, "sqlite", &fx.work, &["fix the parser", "add a test"]).await;

    let model = QueueModel::new();
    let hl = open(&fx, "sqlite", &fx.work, model.clone()).await;
    let RunningTerminal {
        input,
        trace,
        handle,
    } = start_terminal(&hl);
    let send = |events: Vec<InputEvent>| events.into_iter().for_each(|event| input.push(event));
    let live = |needle: &str| latest_live_contains(&trace, needle);

    send(typed_events("my draft"));
    send(vec![key("ctrl+r")]);
    wait_for(|| live("Prompt history · this directory") && live("fix the parser")).await;
    assert!(live("add a test") && !live("unrelated question"));
    send(typed_events("pars"));
    wait_for(|| live("filter> pars") && !live("add a test")).await;
    send(vec![InputEvent::Escape]);
    wait_for(|| live("my draft") && !live("Prompt history")).await;

    send(vec![key("ctrl+r"), key("ctrl+a")]);
    wait_for(|| live("every directory") && live("unrelated question")).await;
    send(typed_events("unrel"));
    send(vec![InputEvent::Enter]);
    wait_for(|| live("unrelated question") && !live("Prompt history")).await;
    assert!(!live("my draft"), "the chosen prompt replaced the draft");
    // Choosing is one undo step, so the draft comes back.
    send(vec![key("ctrl+-")]);
    wait_for(|| live("my draft")).await;

    within(finish_terminal(input, handle)).await.unwrap();
    assert!(model.requests().is_empty(), "nothing was sent");
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn commands_are_recalled_without_the_menu_taking_the_next_up() {
    let fx = Fixture::new();
    let no_model = QueueModel::new();
    let hl = open(&fx, "sqlite", &fx.work, no_model.clone()).await;
    let RunningTerminal {
        input,
        trace,
        handle,
    } = start_terminal(&hl);
    let send = |events: Vec<InputEvent>| events.into_iter().for_each(|event| input.push(event));
    let live = |needle: &str| latest_live_contains(&trace, needle);

    send(prompt_events("/name parser"));
    wait_for(|| trace_contains(&trace, "session named: parser")).await;
    send(prompt_events("/session"));
    wait_for(|| trace_contains(&trace, "directory  ")).await;

    send(vec![InputEvent::Up, InputEvent::Up]);
    wait_for(|| live("/name parser")).await;
    send(vec![InputEvent::Down, InputEvent::Down]);
    wait_for(|| !live("/name parser") && !live("/session")).await;

    // An open menu still takes Up and Down.
    send(typed_events("/"));
    wait_for(|| live("/compact  ")).await;
    send(vec![InputEvent::Up]);
    send(typed_events("zz"));
    wait_for(|| live("/zz")).await;

    within(finish_terminal(input, handle)).await.unwrap();
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn a_search_history_action_moves_the_key() {
    let fx = Fixture::new();
    fx.write(
        "plugins/search.lua",
        r#"return { setup = function()
    mote.ui.register_action("search-history", function() end, { scope = "global", shortcut = "ctrl+x" })
end }"#,
    );
    let init = fx.write("plugins/init.lua", r#"return { "./search.lua" }"#);
    let no_model = QueueModel::new();
    let hl = fx.headless(no_model.clone(), Some(init));
    within(hl.create("s1")).await.unwrap();
    let RunningTerminal {
        input,
        trace,
        handle,
    } = start_terminal(&hl);
    let live = |needle: &str| latest_live_contains(&trace, needle);

    input.push(key("ctrl+r"));
    input.push(InputEvent::Char('q'));
    wait_for(|| live("q")).await;
    assert!(!trace_contains(&trace, "Prompt history"));
    input.push(key("ctrl+x"));
    wait_for(|| live("Prompt history · this directory")).await;
    input.push(InputEvent::Escape);

    within(finish_terminal(input, handle)).await.unwrap();
    within(hl.shutdown()).await;
}

/// What a first Up or Ctrl+R costs, run by hand:
/// `cargo test --release --locked --test ui recall::time_reading -- --ignored --nocapture`
#[tokio::test]
#[ignore = "measurement"]
async fn time_reading_saved_prompts() {
    // (sessions, records each). One record in ten is a prompt; the rest are
    // 2 KiB of other history.
    for (sessions, records) in [(1, 10_000), (20, 500), (100, 20), (500, 20)] {
        for store in STORES {
            let fx = Fixture::new();
            seed(&fx, store, sessions, records).await;
            let no_model = QueueModel::new();
            let hl = open(&fx, store, &fx.work, no_model.clone()).await;
            let start = std::time::Instant::now();
            let prompts = hl.saved_prompts(false).await.unwrap();
            let name = format!("saved prompts of {sessions} sessions of {records}: {store}");
            crate::measure::times(&name, &[start.elapsed()]);
            assert!(!prompts.is_empty());
            hl.shutdown().await;
        }
    }
}

async fn seed(fx: &Fixture, store: &str, sessions: usize, records: usize) {
    let filler = "x".repeat(2048);
    let line = |session: usize, pos: usize| {
        let entry = if pos % 10 == 1 {
            Entry::User(format!("prompt {session} {pos}").into())
        } else {
            Entry::Extension(ExtensionEntry {
                owner: "bench".into(),
                kind: "filler".into(),
                payload: serde_json::json!({ "text": filler }),
            })
        };
        let record = Record {
            pos: pos as u64,
            entry,
        };
        serde_json::to_string(&RecordData::from(&record)).unwrap()
    };
    let directory = fx.work.display().to_string();
    if store == "jsonl" {
        for session in 0..sessions {
            let id = format!("seed-{session:04}");
            let header = serde_json::json!({"mote_header": 1, "id": id, "directory": directory});
            let mut text = format!("{header}\n");
            for pos in 1..=records {
                text.push_str(&line(session, pos));
                text.push('\n');
            }
            std::fs::write(fx.store_root.join(format!("{id}.jsonl")), text).unwrap();
        }
        return;
    }
    // One real turn makes the database.
    save(fx, store, &fx.work, &["template"]).await;
    let mut database = rusqlite::Connection::open(fx.store_root.join("sessions.sqlite3")).unwrap();
    let transaction = database.transaction().unwrap();
    for session in 0..sessions {
        let id = format!("seed-{session:04}");
        transaction
            .execute(
                "INSERT INTO sessions(id,directory,confirmed,created_at,updated_at) \
                 VALUES(?1,?2,?3,1,1)",
                rusqlite::params![id, directory, records as i64],
            )
            .unwrap();
        for pos in 1..=records {
            transaction
                .execute(
                    "INSERT INTO records(session_id,pos,encoded,metadata) VALUES(?1,?2,?3,'{}')",
                    rusqlite::params![id, pos as i64, line(session, pos)],
                )
                .unwrap();
        }
    }
    transaction.commit().unwrap();
}
