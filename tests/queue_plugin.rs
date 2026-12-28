//! `mote.queue` in the terminal of a real session, with a scripted model. A
//! turn runs for as long as its `sh` call does.

use std::time::Duration;

use mote::contracts::{Entry, Message};
use mote::terminal::InputEvent;
use mote::terminal::frontend::composer::KeyStroke;
use serde_json::json;

#[path = "support/plugin_session.rs"]
mod plugin_session;
use plugin_session::Session;
#[path = "support/plugin_terminal.rs"]
mod plugin_terminal;
use plugin_terminal::Terminal;

struct Run {
    session: Session,
    terminal: Terminal,
}

impl Run {
    async fn open(opts: &str, more: &str) -> Run {
        let plugins = format!("{{ 'mote.queue', opts = {opts} }}{more}");
        let session = Session::open(&plugins, |_, headless| headless).await;
        let terminal = Terminal::open(&session);
        Run { session, terminal }
    }

    fn press(&self, key: &str) {
        self.terminal.input.push(match key {
            "escape" => InputEvent::Escape,
            key => InputEvent::Key(KeyStroke::new(key)),
        });
    }

    /// Send `text`, and wait until the turn runs a command that ends when the
    /// turn is stopped or the test calls [`Run::finish`].
    async fn start(&self, text: &str) {
        let wait = "while [ ! -e done ]; do sleep 0.02; done; rm done";
        self.session
            .expect_call("shell", json!({ "command": wait }));
        let before = self.asked().len();
        self.terminal.send(text);
        self.until_asked(before + 1).await;
    }

    fn finish(&self) {
        std::fs::write(self.session.work().join("done"), "").unwrap();
    }

    /// The user messages that were new in each request.
    fn asked(&self) -> Vec<Vec<String>> {
        let requests = self.session.model.requests();
        let mut seen = 0;
        let mut asked = Vec::new();
        for request in requests.iter() {
            let texts: Vec<String> = request
                .input
                .iter()
                .filter_map(|message| match message {
                    Message::Conversation(Entry::User(text)) => Some(text.clone()),
                    _ => None,
                })
                .collect();
            asked.push(texts[seen..].to_vec());
            seen = texts.len();
        }
        asked
    }

    async fn until_asked(&self, count: usize) -> Vec<Vec<String>> {
        for _ in 0..1000 {
            let asked = self.asked();
            if asked.len() >= count {
                return asked;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("only {:?}\n{:?}", self.asked(), self.terminal.screen());
    }

    /// Wait for `count` requests, the last of which ends its turn.
    async fn until_answered(&self, count: usize) -> Vec<Vec<String>> {
        self.session.settled_after(count).await;
        self.asked()
    }

    async fn idle(&self) {
        for _ in 0..1000 {
            if !self.session.headless.is_busy() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("still busy");
    }

    /// Wait until the live rows have all of `wanted` and none of `gone`.
    async fn shows(&self, wanted: &[&str], gone: &[&str]) -> String {
        let what = format!("showed {wanted:?} without {gone:?}");
        let ready = |live: &str| {
            wanted.iter().all(|text| live.contains(text))
                && !gone.iter().any(|text| live.contains(text))
        };
        self.terminal.until(&what, |_, live| ready(live)).await.1
    }
}

#[tokio::test]
async fn enter_queues_then_steers_then_stops_the_turn() {
    let run = Run::open("{}", "").await;
    run.start("go").await;
    run.terminal.send("first");
    run.terminal.send("second\nline");
    let live = run
        .shows(
            &[
                "↳ 2 queued",
                "queue first",
                "queue second line",
                "enter to steer · up to manage",
            ],
            &["1. first"],
        )
        .await;
    assert_eq!(live.matches("first").count(), 1, "{live}");
    // While something is typed, Enter is about that.
    run.terminal.write("x");
    run.shows(&["↳ 2 queued"], &["enter to"]).await;
    run.press("backspace");

    run.press("enter");
    run.shows(
        &["steer first", "steer second line", "enter to stop and send"],
        &["queue "],
    )
    .await;
    assert_eq!(run.asked().len(), 1, "the turn still runs");
    run.session.expect_answers(1);
    run.press("enter");
    let asked = run.until_answered(2).await;
    assert_eq!(asked, [vec!["go"], vec!["first\n\nsecond\nline"]]);
    run.shows(&[], &["queued", "steer"]).await;
}

#[tokio::test]
async fn a_steered_message_reaches_the_running_turn_and_a_queued_one_waits() {
    let run = Run::open("{}", "").await;
    run.start("go").await;
    run.terminal.send("later");
    run.terminal.send("sooner");
    run.shows(&["queue later", "queue sooner"], &[]).await;
    // The newest is selected first.
    run.press("up");
    run.shows(&["▸ queue sooner", "up/down select · enter steer"], &[])
        .await;
    run.press("enter");
    run.shows(
        &["▸ steer sooner", "queue later", "enter stop and send now"],
        &[],
    )
    .await;
    run.press("escape");
    run.shows(&["steer sooner"], &["▸"]).await;
    run.session.expect_answers(2);
    run.finish();
    let asked = run.until_answered(3).await;
    assert_eq!(asked, [vec!["go"], vec!["sooner"], vec!["later"]]);
}

#[tokio::test]
async fn messages_are_selected_edited_and_removed() {
    let run = Run::open("{ keys = { remove = 'x' } }", "").await;
    run.start("go").await;
    for text in ["one", "two", "three"] {
        run.terminal.send(text);
    }
    run.shows(&["↳ 3 queued"], &[]).await;
    run.press("up");
    run.press("up");
    run.shows(&["▸ queue two", "x remove"], &[]).await;
    run.press("x");
    // The one that takes its place is selected.
    run.shows(&["↳ 2 queued", "▸ queue three"], &["two"]).await;
    run.press("up");
    run.shows(&["▸ queue one"], &[]).await;
    run.press("e");
    let live = run.shows(&["↳ 1 queued", "one"], &["queue one", "▸"]).await;
    assert!(live.contains("queue three"), "{live}");
    // It is a draft now, and goes to the end when sent again.
    run.terminal.send(" more");
    run.shows(&["queue one more"], &[]).await;
    run.session.expect_answers(3);
    run.finish();
    let asked = run.until_answered(4).await;
    assert_eq!(asked[2..], [vec!["three"], vec!["one more"]]);
}

#[tokio::test]
async fn a_stopped_turn_leaves_the_queue_until_enter_sends_it() {
    let run = Run::open("{}", "").await;
    run.start("go").await;
    run.terminal.send("a");
    run.terminal.send("b");
    run.shows(&["queue a", "queue b"], &[]).await;
    run.press("escape");
    run.idle().await;
    run.shows(&["↳ 2 queued · paused", "enter to send now"], &[])
        .await;
    assert_eq!(run.asked().len(), 1, "nothing is sent by itself");

    // One of them, before the rest, which then follows by itself.
    run.session.expect_answers(2);
    run.press("up");
    run.press("enter");
    let asked = run.until_answered(3).await;
    assert_eq!(asked[1..], [vec!["b"], vec!["a"]]);
}

#[tokio::test]
async fn commands_run_at_once_and_enter_can_go_on_steering() {
    let run = Run::open("{ enter = false, keys = { send = false } }", "").await;
    run.start("go").await;
    run.terminal.send("steers");
    run.shows(&["steer steers"], &["enter to"]).await;
    run.session.expect_answers(1);
    run.finish();
    run.until_answered(2).await;

    let run = Run::open("{}", "").await;
    run.start("go").await;
    run.terminal.send("/followup by command");
    run.shows(&["queue by command"], &["/followup"]).await;
    run.terminal.send("!echo refused");
    run.shows(&["↳ 1 queued"], &["queue !echo"]).await;
}

#[tokio::test]
async fn a_look_and_the_user_choose_how_it_looks() {
    for (look, wanted, gone) in [
        ("claude-code", "⎿   Queued: idea", "queued"),
        ("codex", "↳ idea", "queued"),
        ("quiet", "↳ 1 queued", "⧗"),
    ] {
        let preset = format!(", {{ 'mote.ui.presets', opts = {{ preset = '{look}' }} }}");
        let run = Run::open("{}", &preset).await;
        run.start("go").await;
        run.terminal.send("idea");
        let live = run.shows(&[wanted], &[gone]).await;
        assert_eq!(live.matches("idea").count(), 1, "{look}: {live}");
    }
    let opts = "{ max_rows = 1, hints = false, words = { follow_up = '' }, render = function(items, ctx, default)
        default.lines[#default.lines + 1] = 'own row for ' .. #items
        return default
    end }";
    let run = Run::open(opts, "").await;
    run.start("go").await;
    run.terminal.send("alpha");
    run.terminal.send("beta");
    run.shows(
        &["↳ 2 queued · 1 more", "    beta", "own row for 2"],
        &["alpha", "to manage"],
    )
    .await;
}

#[tokio::test]
async fn any_plugin_hears_of_the_queue_and_can_send_the_draft() {
    let own = "mote.on('queue_changed', function(event)
        local texts = {}
        for i, item in ipairs(event.items) do texts[i] = item.kind .. ' ' .. item.text end
        mote.ui.notify('waiting: ' .. table.concat(texts, ', ') .. '.')
    end)
    mote.register_action('good', function() return { draft = 'from a key', submit = 'follow_up' } end,
        { scope = 'global', shortcut = 'ctrl+x' })
    mote.register_action('bad', function() return { submit = 'later' } end,
        { scope = 'global', shortcut = 'ctrl+l' })";
    let session = Session::open_with(own, "'mote.queue'", |_, headless| headless).await;
    let terminal = Terminal::open(&session);
    let run = Run { session, terminal };
    run.start("go").await;
    run.press("ctrl+x");
    run.shows(&["queue from a key"], &[]).await;
    run.press("ctrl+l");
    run.session.expect_answers(2);
    run.finish();
    let all = [
        "waiting: follow_up from a key.",
        "waiting: .",
        "submit is \"send\" or \"follow_up\", not \"later\"",
    ];
    let heard = |transcript: &str, _: &str| all.iter().all(|text| transcript.contains(text));
    run.terminal.until("told of each change", heard).await;
    run.until_answered(3).await;
}

/// The rows for work in progress come from one place, whatever is installed.
#[tokio::test]
async fn a_look_leaves_the_working_row_to_the_activity_plugin() {
    for look in ["claude-code", "codex", "quiet", "mote"] {
        let more = format!(
            ", 'mote.activity', 'mote.tools', {{ 'mote.ui.presets', opts = {{ preset = '{look}' }} }}"
        );
        let run = Run::open("{}", &more).await;
        run.start("go").await;
        run.terminal.send("idea");
        let live = run.shows(&["idea"], &[]).await;
        let rows = live.lines().filter(|row| !row.contains("while ["));
        let working = rows
            .filter(|row| row.contains("shell") || row.to_lowercase().contains("working"))
            .count();
        assert_eq!(working, 1, "{look}\n{live}");
    }
}
