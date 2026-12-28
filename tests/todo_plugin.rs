//! `mote.todo` in the terminal of a real session, with a scripted model.

use mote::contracts::Status;
use mote::terminal::InputEvent;
use mote::terminal::frontend::composer::KeyStroke;
use serde_json::{Value, json};

#[path = "support/plugin_session.rs"]
mod plugin_session;
use plugin_session::Session;
#[path = "support/plugin_terminal.rs"]
mod plugin_terminal;
use plugin_terminal::Terminal;

async fn open(opts: &str, more: &str) -> Session {
    let plugins = format!("{{ 'mote.todo', opts = {opts} }}{more}");
    Session::open(&plugins, |_, headless| headless).await
}

/// Call the tool, which has to work.
async fn todo(session: &Session, args: Value) -> String {
    todo_with(session, args, 1).await
}

/// The same, when a reminder makes the model answer more than once.
async fn todo_with(session: &Session, args: Value, answers: usize) -> String {
    let (status, text) = session.call_with("todo", args, answers).await;
    assert_eq!(status, Status::Succeeded, "{text}");
    text
}

impl Terminal {
    /// Wait until the live rows have `wanted` next to each other.
    async fn shows(&self, wanted: &str) {
        self.until(&format!("showed\n{wanted}\n"), |_, live| {
            let rows: Vec<&str> = live.lines().map(str::trim_end).collect();
            rows.join("\n").contains(wanted)
        })
        .await;
    }

    async fn hides(&self, text: &str) {
        self.until(&format!("hid {text}"), |_, live| !live.contains(text))
            .await;
    }

    async fn reload(&self) {
        let count = |transcript: &str| transcript.matches("reloaded").count();
        let before = count(&self.screen().0);
        self.send("/reload");
        self.until("reloaded", |transcript, _| count(transcript) > before)
            .await;
    }
}

#[tokio::test]
async fn one_call_can_finish_start_and_add() {
    let session = open("{}", "").await;
    let text = todo(&session, json!({ "add": ["Read it", "  Write\n tests "] })).await;
    assert_eq!(text, "0 of 2 done\n1  open  Read it\n2  open  Write tests");
    todo(&session, json!({ "start": [1] })).await;
    let all = json!({ "done": [1], "start": [2], "add": ["Fix it"], "before": 2 });
    let text = todo(&session, all).await;
    assert_eq!(
        text,
        "1 of 3 done\n1  done  Read it\n3  open  Fix it\n2  now   Write tests"
    );
    // A call can start what it adds, here on an empty list.
    let fresh = open("{}", "").await;
    let text = todo(
        &fresh,
        json!({ "add": ["Read it", "Write it"], "start": [1] }),
    )
    .await;
    assert_eq!(text, "0 of 2 done\n1  now   Read it\n2  open  Write it");
    // What is finished stays when the same call starts it again.
    todo(&fresh, json!({ "done": [1, 2] })).await;
    let text = todo(&fresh, json!({ "start": [2], "add": ["Fix it"] })).await;
    assert!(
        text.contains("2  now   Write it") && text.contains("3  open  Fix it"),
        "{text}"
    );
    // Starting one puts the other back, and what was done before is left out.
    let text = todo(&session, json!({ "start": [3] })).await;
    assert_eq!(text, "1 of 3 done\n3  now   Fix it\n2  open  Write tests");
    let text = todo(&session, json!({ "start": [], "remove": [2] })).await;
    assert_eq!(text, "1 of 2 done\n3  open  Fix it");
    let text = todo(&session, json!({})).await;
    assert_eq!(text, "1 of 2 done\n1  done  Read it\n3  open  Fix it");

    // A finished list makes room for a new one, whose numbers are new too.
    todo(&session, json!({ "done": [3] })).await;
    let text = todo(&session, json!({ "add": ["Next"] })).await;
    assert_eq!(text, "0 of 1 done\n4  open  Next");
}

#[tokio::test]
async fn a_call_with_a_mistake_changes_nothing() {
    let session = open("{}", "").await;
    todo(&session, json!({ "add": ["Read it"] })).await;
    for (args, problem) in [
        (json!({ "done": [1, 7] }), "there is no todo 7"),
        (json!({ "start": [1], "remove": [8] }), "there is no todo 8"),
        (json!({ "add": ["x"], "before": 9 }), "there is no todo 9"),
        (json!({ "done": [1], "add": ["  "] }), "needs a title"),
        (json!({ "before": 1 }), "`before` needs `add`"),
    ] {
        let (status, text) = session.call("todo", args).await;
        assert_eq!(status, Status::Failed);
        assert!(text.contains(problem), "{text}");
    }
    let text = todo(&session, json!({})).await;
    assert_eq!(text, "0 of 1 done\n1  open  Read it");
}

#[tokio::test]
async fn the_list_is_above_the_composer_until_the_turn_after_the_last_one() {
    let session = open("{ widget = { max_rows = 4 } }", "").await;
    let terminal = Terminal::open(&session);
    let titles = json!({ "add": ["one", "two", "three", "four", "five", "six"] });
    todo(&session, titles).await;
    todo(&session, json!({ "done": [1, 2], "start": [5] })).await;
    let full = " Todo 2/6\n │ ○ three\n │ ○ four\n │ ▸ five\n ╰ 1 more · 2 done";
    terminal.shows(full).await;

    let toggle = || InputEvent::Key(KeyStroke::new("ctrl+shift+t"));
    terminal.input.push(toggle());
    terminal.shows("Todo 2/6 · ▸ five").await;
    terminal.hides("three").await;
    terminal.input.push(toggle());
    terminal.shows(full).await;

    terminal.reload().await;
    terminal.shows(full).await;
    todo(&session, json!({ "done": [3, 4, 5] })).await;
    terminal
        .shows(" Todo 5/6\n │ ✓ four\n │ ✓ five\n │ ○ six\n ╰ 3 done")
        .await;
    todo(&session, json!({ "done": [6] })).await;
    terminal.shows("Todo 6/6").await;
    session.turn("next").await;
    terminal.hides("Todo").await;
    terminal.reload().await;
    terminal.hides("Todo").await;
}

#[tokio::test]
async fn a_fork_starts_with_the_list_of_then() {
    let session = open("{}", "").await;
    todo(&session, json!({ "add": ["Read it", "Write it"] })).await;
    let then = session.headless.confirmed_through();
    todo(&session, json!({ "done": [1, 2] })).await;
    session.headless.fork(then, None).await.unwrap();
    let text = todo(&session, json!({})).await;
    assert_eq!(text, "0 of 2 done\n1  open  Read it\n2  open  Write it");
}

#[tokio::test]
async fn it_reminds_once_a_turn_and_only_when_asked_to() {
    let asked = |session: &Session| {
        let requests = session.model.requests();
        let last = format!("{:?}", requests.last().unwrap());
        (requests.len(), last.matches("with todos left").count())
    };
    let session = open("{}", "").await;
    todo(&session, json!({ "add": ["Read it"] })).await;
    assert_eq!(asked(&session), (2, 0));

    let session = open("{ remind = true }", "").await;
    todo_with(&session, json!({ "add": ["Read it"] }), 2).await;
    assert_eq!(asked(&session), (3, 1));
    // This turn has not touched the list.
    session.turn("a question").await;
    assert_eq!(asked(&session).0, 4);
    todo(&session, json!({ "done": [1] })).await;
    assert_eq!(asked(&session).0, 6);

    let own = "{ remind = function(list) return 'LEFT ' .. list.total - list.done end }";
    let session = open(own, "").await;
    todo_with(&session, json!({ "add": ["a", "b"] }), 2).await;
    let requests = format!("{:?}", session.model.requests());
    assert!(requests.contains("LEFT 2"), "{requests}");
}

#[tokio::test]
async fn a_look_and_the_user_choose_how_it_looks() {
    let session = open("{ widget = { heading = 'Mine' } }", "").await;
    let terminal = Terminal::open(&session);
    todo(&session, json!({ "add": ["one"] })).await;
    terminal.shows(" Mine 0/1\n ╰ ○ one").await;
    for (name, wanted) in [
        ("codex", "Todo 0/2\n  □ one\n  □ two"),
        ("claude-code", "  ☐ one\n  ☐ two"),
        ("quiet", " Todo 0/2\n │ ○ one\n ╰ ○ two"),
    ] {
        let preset = format!(", {{ 'mote.ui.presets', opts = {{ preset = '{name}' }} }}");
        let session = open("{}", &preset).await;
        let terminal = Terminal::open(&session);
        todo(&session, json!({ "add": ["one", "two"] })).await;
        terminal.shows(wanted).await;
    }

    // The margin is the look's until the user sets one.
    let session = open("{ widget = { margin = { left = 3 } } }", "").await;
    let terminal = Terminal::open(&session);
    todo(&session, json!({ "add": ["one"] })).await;
    terminal.shows("   Todo 0/1\n   ╰ ○ one").await;

    let own = "{ widget = { render = function(list, ctx, default)
        return { text = ('%d left of %d'):format(list.total - list.done, list.total) } end } }";
    let session = open(own, "").await;
    let terminal = Terminal::open(&session);
    todo(&session, json!({ "add": ["one", "two"] })).await;
    terminal.shows("2 left of 2").await;
}
