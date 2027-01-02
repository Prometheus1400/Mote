//! `mote.ui.pick`: a list a plugin opens, in the terminal of a real session.

use std::time::Duration;

use mote::terminal::InputEvent;
use mote::terminal::frontend::composer::KeyStroke;

use crate::plugin_session;
use crate::plugin_terminal;
use plugin_session::Session;
use plugin_terminal::Terminal;

/// A terminal in which Ctrl+X runs `body`.
async fn open(body: &str, plugins: &str) -> (Session, Terminal) {
    let own = format!(
        "mote.ui.register_action('open', function(ctx) {body} end, {{ scope = 'global', shortcut = 'ctrl+x' }})"
    );
    let session = Session::open_with(&own, plugins, |_, headless| headless).await;
    let terminal = Terminal::open(&session);
    (session, terminal)
}

fn press(terminal: &Terminal, key: &str) {
    terminal.input.push(match key {
        "escape" => InputEvent::Escape,
        "enter" => InputEvent::Enter,
        "tab" => InputEvent::Tab,
        "up" => InputEvent::Up,
        "down" => InputEvent::Down,
        key => InputEvent::Key(KeyStroke::new(key)),
    });
}

async fn shows(terminal: &Terminal, wanted: &[&str], gone: &[&str]) -> String {
    let what = format!("showed {wanted:?} without {gone:?}");
    let ready = |live: &str| {
        wanted.iter().all(|text| live.contains(text))
            && !gone.iter().any(|text| live.contains(text))
    };
    terminal.until(&what, |_, live| ready(live)).await.1
}

/// The text without its line breaks.
fn words(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

const FRUIT: &str = r#"
    mote.ui.pick({
        title = "Fruit",
        preview_rows = 3,
        rows = {
            { title = "apple", detail = "red", preview = "one\ntwo\nthree\nfour\nfive", value = { 1, 2 } },
            { title = "banana", detail = "yellow", preview = "a curved one" },
            { title = "cherry", disabled = "out of season" },
        },
        on_choose = function(row, about)
            return { draft = row.title .. " " .. #(row.value or {}) .. " " .. about.tab .. " " .. about.query }
        end,
    })
"#;

#[tokio::test]
async fn a_row_is_found_previewed_and_chosen() {
    let (_session, terminal) = open(FRUIT, "").await;
    terminal.write("kept");
    press(&terminal, "ctrl+x");
    let live = shows(
        &terminal,
        &["Fruit", "filter> ", "apple", "red", "three"],
        &["four"],
    )
    .await;
    assert!(
        live.contains("Enter choose · Esc close · Shift+Up/Down preview"),
        "{live}"
    );
    press(&terminal, "shift+down");
    shows(&terminal, &["three", "four", "five"], &["two"]).await;
    press(&terminal, "shift+up");
    shows(&terminal, &["one", "two"], &["four"]).await;
    // The list does not move when the preview gets shorter.
    let place = |live: &str| live.lines().rev().position(|row| row.contains("banana"));
    let before = place(&terminal.screen().1);
    press(&terminal, "down");
    let live = shows(&terminal, &["a curved one"], &["two"]).await;
    assert_eq!(place(&live), before, "{live}");

    // What only the preview says is found too.
    terminal.write("three");
    shows(&terminal, &["apple"], &["banana"]).await;
    press(&terminal, "enter");
    shows(&terminal, &["apple 2 1 three"], &["Fruit", "kept"]).await;

    // A row that cannot be chosen says why, and Escape changes nothing.
    press(&terminal, "ctrl+x");
    shows(&terminal, &["Fruit"], &[]).await;
    terminal.write("cherry");
    press(&terminal, "enter");
    terminal
        .until("said why", |transcript, live| {
            transcript.contains("out of season") && live.contains("Fruit")
        })
        .await;
    press(&terminal, "escape");
    shows(&terminal, &["apple 2 1 three"], &["Fruit"]).await;
}

#[tokio::test]
async fn tabs_ask_for_their_rows_and_keep_what_was_typed() {
    let body = r#"
        local asked = 0
        mote.ui.pick({
            title = "Things", query = "o", query_prefix = "find ",
            tabs = {
                { title = "here", rows = { { title = "one" }, { title = "six" } } },
                { title = "slow", rows = function()
                    mote.process.spawn({ command = "while [ ! -e go ]; do sleep 0.02; done" }):wait()
                    return { { title = "two" } }
                end },
                { title = "broken", rows = function()
                    asked = asked + 1
                    if asked == 1 then error("no luck") end
                    return {}
                end },
            },
            empty = "nothing there",
            on_choose = function(row, about) return { draft = row.title .. about.tab, submit = "send" } end,
        })
    "#;
    let (session, terminal) = open(body, "").await;
    press(&terminal, "ctrl+x");
    shows(
        &terminal,
        &["Things · here", "find o", "one", "Tab slow"],
        &["six"],
    )
    .await;
    press(&terminal, "tab");
    shows(&terminal, &["Things · slow · loading…"], &["one"]).await;
    // The terminal goes on meanwhile.
    press(&terminal, "tab");
    terminal
        .until("said why", |transcript, live| {
            transcript.contains("no luck") && live.contains("could not load")
        })
        .await;
    press(&terminal, "shift+tab");
    shows(&terminal, &["loading…"], &["could not load"]).await;
    press(&terminal, "tab");
    shows(&terminal, &["nothing there"], &["could not load"]).await;
    press(&terminal, "shift+tab");
    std::fs::write(session.work().join("go"), "").unwrap();
    shows(&terminal, &["two", "find o"], &["loading"]).await;
    session.expect_answers(1);
    press(&terminal, "enter");
    terminal
        .until("sent it", |transcript, _| transcript.contains("two2"))
        .await;
    session.settled_after(1).await;
}

#[tokio::test]
async fn a_choice_with_a_mistake_leaves_the_draft_unsent() {
    let body = r#"
        mote.ui.pick({
            title = "Fruit", rows = { { title = "apple" } },
            on_choose = function() return { drfat = "apple", submit = "send" } end,
        })
    "#;
    let (_session, terminal) = open(body, "").await;
    terminal.write("/help");
    press(&terminal, "ctrl+x");
    shows(&terminal, &["Fruit", "apple"], &[]).await;
    press(&terminal, "enter");
    terminal
        .until("said why", |transcript, live| {
            words(transcript).contains(r#"unknown field "drfat""#) && !live.contains("Fruit")
        })
        .await;
    terminal.handled().await;
    let (transcript, live) = terminal.screen();
    assert!(live.contains("/help‸"), "{live}");
    assert!(!transcript.contains("Commands"), "{transcript}");
}

/// A rows function that never returns. It leaves a file once it runs, and
/// another when it is stopped.
const ENDLESS: &str = r#"
    local function endless(name, first)
        return function()
            local _ <close> = setmetatable({}, { __close = function()
                mote.process.spawn({ command = "touch " .. name .. ".stopped" })
            end })
            mote.process.spawn({ command = "touch " .. name .. ".started" })
            if first then first() end
            mote.promise():wait()
        end
    end
"#;

/// Wait for a file that a rows function of `ENDLESS` leaves.
async fn left(session: &Session, file: &str) {
    let marker = session.work().join(file);
    tokio::time::timeout(Duration::from_secs(10), async {
        while !marker.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no rows function left {file}"));
}

#[tokio::test]
async fn closing_a_list_stops_the_rows_it_still_waits_for() {
    let body = format!(
        r#"{ENDLESS}
        mote.ui.pick({{
            title = "Things",
            tabs = {{ {{ title = "slow", rows = endless("slow") }} }},
            on_choose = function() end,
        }})"#
    );
    let (session, terminal) = open(&body, "").await;
    press(&terminal, "ctrl+x");
    shows(&terminal, &["Things · slow", "loading…"], &[]).await;
    left(&session, "slow.started").await;
    assert!(!session.work().join("slow.stopped").exists());
    press(&terminal, "escape");
    left(&session, "slow.stopped").await;
}

#[tokio::test]
async fn a_new_list_stops_the_rows_of_the_one_it_replaces() {
    let body = format!(
        r#"{ENDLESS}
        local function second()
            mote.ui.pick({{ title = "Second", rows = {{ {{ title = "kept" }} }}, on_choose = function() end }})
        end
        mote.ui.pick({{
            title = "First",
            tabs = {{ {{ title = "slow", rows = endless("first", second) }} }},
            on_choose = function() end,
        }})"#
    );
    let (session, terminal) = open(&body, "").await;
    press(&terminal, "ctrl+x");
    shows(&terminal, &["Second", "kept"], &["First · slow"]).await;
    left(&session, "first.stopped").await;
}

#[tokio::test]
async fn mistakes_are_reported() {
    for (body, message) in [
        (
            "mote.ui.pick({ rows = {} })",
            "`on_choose` must be a function",
        ),
        (
            "mote.ui.pick({ rows = { { detail = 'x' } }, on_choose = print })",
            "a row needs a `title`",
        ),
        (
            "mote.ui.pick({ tabs = {}, on_choose = print })",
            "`tabs` is empty",
        ),
        (
            "mote.ui.pick({ rows = {}, tab = 2, on_choose = print })",
            "there is no tab 2",
        ),
        (
            "mote.ui.pick({ rows = {}, style = { tokens = { title = 'x' } }, on_choose = print })",
            "unknown token",
        ),
    ] {
        let (_session, terminal) = open(body, "").await;
        press(&terminal, "ctrl+x");
        terminal
            .until(message, |transcript, _| words(transcript).contains(message))
            .await;
    }
}
