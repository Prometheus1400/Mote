//! `mote.stash` in the terminal of a real session, with a scripted model.

use std::time::Duration;

use mote::contracts::Status;
use mote::terminal::InputEvent;
use mote::terminal::frontend::composer::KeyStroke;
use serde_json::json;

#[path = "support/plugin_session.rs"]
mod plugin_session;
use plugin_session::Session;
#[path = "support/plugin_terminal.rs"]
mod plugin_terminal;
use plugin_terminal::Terminal;

const KEY: &str = "ctrl+shift+s";

async fn open(opts: &str) -> Session {
    // Only the stash is in the footer, so its text is not cut.
    let line = "{ 'mote.line', opts = { lines = { { left = { '*' } } } } }";
    let plugins = format!("{{ 'mote.stash', opts = {opts} }}, {line}");
    Session::open(&plugins, |_, headless| headless).await
}

impl Terminal {
    fn press(&self, key: &str) {
        self.input.push(InputEvent::Key(KeyStroke::new(key)));
    }

    async fn reload(&self) {
        let count = |transcript: &str| transcript.matches("reloaded").count();
        let before = count(&self.screen().0);
        self.send("/reload");
        self.until("reloaded", |transcript, _| count(transcript) > before)
            .await;
    }

    /// Wait until the live rows have all of `wanted` and none of `gone`.
    async fn shows(&self, wanted: &[&str], gone: &[&str]) {
        let what = format!("showed {wanted:?} without {gone:?}");
        let ready = |live: &str| {
            wanted.iter().all(|text| live.contains(text))
                && !gone.iter().any(|text| live.contains(text))
        };
        self.until(&what, |_, live| ready(live)).await;
    }
}

#[tokio::test]
async fn the_key_puts_text_aside_swaps_it_and_takes_it_back() {
    let session = open("{}").await;
    let terminal = Terminal::open(&session);
    terminal.press(KEY);
    terminal
        .input
        .push(InputEvent::Paste("first\n  idea".into()));
    terminal.shows(&["first", "idea"], &["stash"]).await;
    terminal.press(KEY);
    terminal.shows(&["stash · first idea"], &["  idea"]).await;

    terminal.write("second");
    terminal.press(KEY);
    terminal.shows(&["stash · second", "first"], &[]).await;
    // The swap is one step of undo. The stash is not part of it.
    terminal.press("ctrl+-");
    terminal.shows(&["stash · second"], &["first"]).await;

    terminal.press("ctrl+u");
    terminal.press(KEY);
    terminal.shows(&["second"], &["stash", "first"]).await;
}

#[tokio::test]
async fn the_command_takes_it_back_or_discards_it() {
    let session = open("{}").await;
    let terminal = Terminal::open(&session);
    terminal.write("an idea");
    terminal.press(KEY);
    terminal.shows(&["stash · an idea"], &[]).await;
    terminal.send("/stash pop");
    terminal.shows(&["an idea"], &["stash"]).await;
    terminal.press(KEY);
    terminal.shows(&["stash · an idea"], &[]).await;
    terminal.send("/stash clear");
    terminal.shows(&[], &["stash", "an idea"]).await;
    terminal.send("/stash what");
    terminal
        .until("explained the command", |transcript, _| {
            transcript.contains("use /stash pop or /stash clear")
        })
        .await;
}

#[tokio::test]
async fn what_is_stashed_during_a_turn_is_there_after_a_reload() {
    let session = open("{}").await;
    let terminal = Terminal::open(&session);
    let during = async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        terminal.write("for later");
        terminal.press(KEY);
        terminal.shows(&["stash · for later"], &[]).await;
        assert!(session.headless.is_busy(), "the turn still runs");
    };
    let command = json!({ "command": "sleep 1.5" });
    let ((status, _), ()) = tokio::join!(session.call("shell", command), during);
    assert_eq!(status, Status::Succeeded);
    terminal.reload().await;
    terminal.shows(&["stash · for later"], &[]).await;

    // It stays gone too, and the model never reads it.
    terminal.press(KEY);
    terminal.shows(&["for later"], &["stash"]).await;
    terminal.press("ctrl+u");
    terminal.reload().await;
    terminal.press(KEY);
    terminal.shows(&[], &["stash", "for later"]).await;
    session.headless.turn("next".into()).await.unwrap();
    let requests = format!("{:?}", session.model.requests.lock().unwrap());
    assert!(!requests.contains("for later"), "{requests}");
}

#[tokio::test]
async fn its_key_words_and_item_can_be_changed() {
    let own = "{ key = 'ctrl+y', command = 'aside', line = { label = 'kept', separator = ': ', preview_columns = 6 } }";
    let session = open(own).await;
    let terminal = Terminal::open(&session);
    terminal.write("a long idea");
    terminal.press("ctrl+y");
    terminal.shows(&["kept: a lon…"], &["stash"]).await;
    terminal.send("/aside pop");
    terminal.shows(&["a long idea"], &["kept"]).await;

    let drawn =
        "{ line = { render = function(text, ctx, default) return '[' .. #text .. ']' end } }";
    let session = open(drawn).await;
    let terminal = Terminal::open(&session);
    terminal.write("four");
    terminal.press(KEY);
    terminal.shows(&["[4]"], &["four"]).await;
}

#[tokio::test]
async fn a_large_paste_is_stashed_in_full_and_comes_back_collapsed() {
    let session = open("{}").await;
    let terminal = Terminal::open(&session);
    let log: String = (1..=40).map(|line| format!("log {line}\n")).collect();
    terminal.write("why ");
    terminal.input.push(InputEvent::Paste(log));
    let label = "why [Pasted text #1, 40 lines]";
    terminal.shows(&[label], &["log 1"]).await;
    // The plugin has the text itself, so it outlives this composer.
    terminal.press(KEY);
    terminal.shows(&["stash · why log 1"], &[label]).await;
    terminal.press(KEY);
    terminal.shows(&[label], &["stash"]).await;
}
