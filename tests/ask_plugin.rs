//! `mote.ask` in the terminal of a real session, with a scripted model.

use std::sync::Arc;
use std::time::Duration;

use mote::contracts::Status;
use mote::terminal::frontend::composer::KeyStroke;
use mote::terminal::{InputEvent, ManualClock};
use serde_json::{Value, json};

#[path = "support/plugin_session.rs"]
mod plugin_session;
use plugin_session::Session;
#[path = "support/plugin_terminal.rs"]
mod plugin_terminal;
use plugin_terminal::Terminal;

/// Without the time in which a new question ignores Enter.
const QUICK: &str = "{ 'mote.ask', opts = { guard_ms = 0 } }";

async fn open(plugins: &str) -> (Session, Terminal) {
    let session = Session::open(plugins, |_, headless| headless).await;
    let terminal = Terminal::open(&session);
    (session, terminal)
}

fn cache() -> Value {
    json!({ "question": "Where should it keep the cache?", "name": "Cache", "options": [
        { "label": "In memory", "description": "Fast" },
        { "label": "On disk", "description": "Survives a restart" },
    ] })
}

fn parts() -> Value {
    json!({ "question": "Which parts?", "name": "Parts", "multiple": true,
        "options": [{ "label": "Parser" }, { "label": "Store" }, { "label": "Terminal" }] })
}

fn questions(list: &[Value]) -> Value {
    json!({ "questions": list })
}

impl Terminal {
    fn press(&self, keys: &[&str]) {
        for key in keys {
            self.input.push(match *key {
                "enter" => InputEvent::Enter,
                "escape" => InputEvent::Escape,
                "up" => InputEvent::Up,
                "down" => InputEvent::Down,
                "left" => InputEvent::Left,
                "space" => InputEvent::Char(' '),
                key => InputEvent::Key(KeyStroke::new(key)),
            });
        }
    }

    async fn shows(&self, wanted: &[&str], gone: &[&str]) {
        let what = format!("showed {wanted:?} without {gone:?}");
        self.until(&what, |_, live| {
            wanted.iter().all(|text| live.contains(text))
                && !gone.iter().any(|text| live.contains(text))
        })
        .await;
    }
}

/// Ask `list`, do `act` when the first question shows, and return the result.
async fn answered(
    session: &Session,
    terminal: &Terminal,
    list: &[Value],
    act: impl Future<Output = ()>,
) -> String {
    // With its mark: the row of the running call has the same words.
    let first = format!("? {}", list[0]["question"].as_str().unwrap());
    let act = async {
        terminal.shows(&[&first], &[]).await;
        // The timer of `guard_ms` ends with the next frame.
        terminal.handled().await;
        act.await;
    };
    let ((status, text), ()) = tokio::join!(session.call("ask", questions(list)), act);
    assert_eq!(status, Status::Succeeded, "{text}");
    terminal.shows(&[], &[&first]).await;
    text
}

#[tokio::test]
async fn an_option_is_chosen_with_the_arrows_or_by_its_number() {
    let (session, terminal) = open(QUICK).await;
    let text = answered(&session, &terminal, &[cache()], async {
        terminal
            .shows(
                &[
                    "? Where should it keep the cache?",
                    "  ▸ 1 In memory  Fast",
                    "    2 On disk    Survives a restart",
                    "      Type your own answer",
                    "enter answer",
                ],
                &["space check", "1 of"],
            )
            .await;
        terminal.press(&["down"]);
        terminal.shows(&["▸ 2 On disk"], &[]).await;
        terminal.press(&["down", "up", "enter"]);
    })
    .await;
    assert_eq!(text, "Cache: On disk");
    let text = answered(&session, &terminal, &[cache()], async {
        terminal.send("2");
    })
    .await;
    assert_eq!(text, "Cache: On disk");
}

#[tokio::test]
async fn what_the_user_types_is_an_answer_and_a_command_is_not() {
    let (session, terminal) = open(QUICK).await;
    let text = answered(&session, &terminal, &[cache()], async {
        terminal.send("/nothing-like-this");
        terminal
            .until("refused the command", |transcript, _| {
                transcript.contains("nothing-like-this")
            })
            .await;
        terminal.shows(&["? Where should it"], &[]).await;
        terminal.press(&["ctrl+u"]);
        terminal.send("3 of them, on tape");
    })
    .await;
    assert_eq!(text, "Cache: 3 of them, on tape (in the user's own words)");

    let free = json!({ "question": "What is it called?", "name": "Name" });
    let text = answered(&session, &terminal, &[free], async {
        terminal
            .shows(
                &["▸ ▏ Type your answer", "  enter answer · esc skip"],
                &["select", "own"],
            )
            .await;
        terminal.press(&["enter"]);
        terminal.send("Mote");
    })
    .await;
    assert_eq!(text, "Name: Mote (in the user's own words)");
}

#[tokio::test]
async fn several_questions_come_in_order_with_a_way_back() {
    let (session, terminal) = open(QUICK).await;
    let text = answered(&session, &terminal, &[cache(), parts()], async {
        terminal.shows(&["1 of 2"], &["back"]).await;
        terminal.press(&["enter"]);
        terminal
            .shows(
                &["✓ Cache · In memory", "Which parts?", "2 of 2", "← back"],
                &[],
            )
            .await;
        terminal.press(&["left"]);
        terminal.shows(&["▸ 1 In memory"], &["✓ Cache"]).await;
        terminal.send("on tape");
        terminal.shows(&["✓ Cache · on tape"], &[]).await;
        terminal.press(&["left"]);
        terminal.shows(&["▸ on tape"], &["✓ Cache"]).await;
        terminal.press(&["ctrl+u"]);
        terminal.press(&["down", "enter"]);
        terminal
            .shows(&["✓ Cache · On disk", "space check"], &[])
            .await;
        terminal.press(&["space", "down", "down", "space"]);
        terminal
            .shows(&["◉ 1 Parser", "○ 2 Store", "◉ 3 Terminal"], &[])
            .await;
        terminal.send("and the docs");
    })
    .await;
    let own = "Parts: Parser; Terminal; and the docs (in the user's own words)";
    assert_eq!(text, format!("Cache: On disk\n{own}"));

    let text = answered(&session, &terminal, &[parts()], async {
        terminal.send("1, 3");
    })
    .await;
    assert_eq!(text, "Parts: Parser; Terminal");
}

#[tokio::test]
async fn escape_closes_it_and_the_turn_goes_on() {
    let (session, terminal) = open(QUICK).await;
    let text = answered(&session, &terminal, &[cache(), parts()], async {
        terminal.press(&["escape"]);
    })
    .await;
    assert!(
        text.starts_with("The user closed the question without an answer."),
        "{text}"
    );
    let text = answered(&session, &terminal, &[cache(), parts()], async {
        terminal.press(&["enter"]);
        terminal.shows(&["Which parts?"], &[]).await;
        terminal.press(&["escape"]);
    })
    .await;
    assert_eq!(
        text,
        "Cache: In memory\nThe user closed the rest without an answer."
    );
}

#[tokio::test]
async fn stopping_the_turn_takes_the_question_away() {
    let (session, terminal) = open(QUICK).await;
    session.expect_call("ask", questions(&[cache()]));
    terminal.send("go");
    terminal.shows(&["? Where should it"], &[]).await;
    terminal.input.push(InputEvent::InterruptKey);
    terminal.shows(&[], &["? Where should it"]).await;
    while session.headless.is_busy() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // Nothing is left behind that would hold up the next one.
    let text = answered(&session, &terminal, &[cache()], async {
        terminal.press(&["enter"]);
    })
    .await;
    assert_eq!(text, "Cache: In memory");
}

#[tokio::test]
async fn a_new_question_ignores_enter_for_a_moment() {
    let clock = Arc::new(ManualClock::new());
    let plugin = "{ 'mote.ask', opts = { guard_ms = 600 } }";
    let session = Session::open(plugin, |_, headless| headless).await;
    let terminal = Terminal::open_at(&session, clock.clone());
    let text = answered(&session, &terminal, &[cache()], async {
        terminal.press(&["enter", "down"]);
        terminal.shows(&["▸ 2 On disk"], &[]).await;
        clock.advance(Duration::from_millis(599));
        terminal.handled().await;
        terminal.press(&["enter"]);
        terminal.handled().await;
        terminal.shows(&["▸ 2 On disk"], &[]).await;
        clock.advance(Duration::from_millis(1));
        terminal.handled().await;
        terminal.press(&["enter"]);
    })
    .await;
    assert_eq!(text, "Cache: On disk");
}

#[tokio::test]
async fn it_works_with_the_queue_the_history_and_vim() {
    let others = "'mote.queue', 'mote.history', 'mote.vim', 'mote.widgets', 'mote.activity'";
    let (session, terminal) = open(&format!("{QUICK}, {others}")).await;
    let text = answered(&session, &terminal, &[cache()], async {
        terminal.press(&["up", "up"]);
        terminal
            .shows(&["waiting for you", "▸ 2 On disk"], &["Prompt history"])
            .await;
        terminal.press(&["enter"]);
    })
    .await;
    assert_eq!(text, "Cache: On disk");
    let text = answered(&session, &terminal, &[parts()], async {
        terminal.press(&["space"]);
        terminal.shows(&["◉ 1 Parser"], &[]).await;
        terminal.send("not the store");
    })
    .await;
    assert_eq!(
        text,
        "Parts: Parser; not the store (in the user's own words)"
    );
}

#[tokio::test]
async fn the_tool_exists_only_with_a_terminal() {
    let session = Session::open(QUICK, |_, headless| headless).await;
    let (status, text) = session.call("ask", questions(&[cache()])).await;
    assert_ne!(status, Status::Succeeded);
    assert!(!text.contains("Cache"), "{text}");
}

#[tokio::test]
async fn another_plugin_can_ask_and_a_user_can_draw_it() {
    let plugins = "{ 'mote.ask', opts = { guard_ms = 0, widget = { mark = '¿ ', hint = false,
        render = function(shown, ctx, default)
            default.lines[#default.lines + 1] = { text = shown.index .. ' von ' .. shown.count }
            return default
        end } } }";
    let guard = "mote.register_tool_check('shell', function(ctx)
            local result = mote.extensions.get('mote.ask', 'ask')({ questions = { {
                question = 'Run ' .. ctx.tool.args.command .. '?', options = { 'Yes', 'No' } } } })
            local answer = result.answers[1]
            if not answer or answer.chosen[1] ~= 'Yes' then return { rejected = true, reason = 'the user said no' } end
        end)";
    let session = Session::open_with(guard, plugins, |_, headless| headless).await;
    let terminal = Terminal::open(&session);
    for (keys, wanted) in [
        (&["enter"][..], Status::Succeeded),
        (&["down", "enter"], Status::Rejected),
    ] {
        let act = async {
            terminal
                .shows(&["¿ Run true?", "1 von 1"], &["esc skip"])
                .await;
            terminal.handled().await;
            terminal.press(keys);
        };
        let command = json!({ "command": "true" });
        let ((status, text), ()) = tokio::join!(session.call("shell", command), act);
        assert_eq!(status, wanted, "{text}");
    }
}

/// The rows of the question, from the terminal.
async fn question_rows(terminal: &Terminal, wanted: &str) -> Vec<String> {
    let (_, live) = terminal
        .until("showed the preview", |_, live| live.contains(wanted))
        .await;
    let rows = live
        .lines()
        .skip_while(|row| !row.contains("? Which layout?"));
    let rows = rows.take_while(|row| !row.contains("esc skip"));
    rows.map(|row| row.trim_end().to_string()).collect()
}

#[tokio::test]
async fn an_option_can_have_a_preview() {
    let long: Vec<String> = (1..=20).map(|row| format!("row {row}")).collect();
    let layouts = json!({ "question": "Which layout?", "name": "Layout", "options": [
        { "label": "Split", "description": "Files stay in view", "preview": "```text\n+--+-----+\n|a\t| b |\n+--+-----+\n```" },
        { "label": "Long", "preview": long.join("\n") },
        { "label": "Plain" },
    ] });
    // The terminal of these tests has 90 columns.
    for (beside, rows, split) in [(90, 4, true), (91, 4, false)] {
        let plugin = format!(
            "{{ 'mote.ask', opts = {{ guard_ms = 0, widget = {{ margin = 0, preview = {{ beside = {beside}, max_rows = {rows} }} }} }} }}"
        );
        let (session, terminal) = open(&plugin).await;
        let text = answered(&session, &terminal, std::slice::from_ref(&layouts), async {
            let first = question_rows(&terminal, "+--+-----+").await;
            assert!(
                first.iter().any(|row| row.contains("│ |a    | b |")),
                "{first:#?}"
            );
            assert!(!first.iter().any(|row| row.contains("```")), "{first:#?}");
            let beside_options = first[1].contains("Split") && first[1].contains('╭');
            assert_eq!(beside_options, split, "{first:#?}");
            terminal.press(&["down"]);
            let long = question_rows(&terminal, "17 more rows").await;
            assert!(long.iter().any(|row| row.contains("│ row 3")), "{long:#?}");
            assert!(!long.iter().any(|row| row.contains("row 4 ")), "{long:#?}");
            terminal.press(&["down"]);
            let none = question_rows(&terminal, "no preview").await;
            // The composer stays where it is.
            assert_eq!(
                (first.len(), long.len()),
                (none.len(), none.len()),
                "{none:#?}"
            );
            for rows in [&first, &long, &none] {
                assert!(
                    rows.iter().all(|row| row.chars().count() <= 90),
                    "{rows:#?}"
                );
                let edges = rows.iter().filter(|row| row.contains(['╭', '╰', '│']));
                let ends: std::collections::BTreeSet<_> =
                    edges.map(|row| row.chars().count()).collect();
                assert_eq!(ends.len(), 1, "the box is straight: {rows:#?}");
            }
            terminal.press(&["enter"]);
        })
        .await;
        assert_eq!(text, "Layout: Plain", "the model wrote the preview itself");
    }

    let off = "{ 'mote.ask', opts = { guard_ms = 0, widget = { preview = false } } }";
    let (session, terminal) = open(off).await;
    answered(&session, &terminal, &[layouts], async {
        terminal.shows(&["1 Split"], &["+--+", "╭"]).await;
        terminal.press(&["enter"]);
    })
    .await;
}

#[tokio::test]
async fn it_takes_the_place_of_the_composer_and_gives_it_back() {
    let (session, terminal) = open(QUICK).await;
    terminal
        .input
        .push(InputEvent::Paste("half a message".into()));
    terminal.press(&["left", "left"]);
    terminal.shows(&["half a messa▏ge"], &[]).await;
    let text = answered(&session, &terminal, &[cache()], async {
        terminal
            .shows(&["▸ 1 In memory", "Type your own answer"], &["half a"])
            .await;
        // Up from the first option is the row for the user's own words.
        terminal.press(&["up", "enter"]);
        terminal
            .shows(&["▸ ▏ Type your own answer", "  1 In memory"], &[])
            .await;
        terminal.press(&["down"]);
        terminal.input.push(InputEvent::Paste("on tape".into()));
        terminal
            .shows(&["▸ on tape▏", "    1 In memory"], &["select", "▸ 1"])
            .await;
        terminal.press(&["escape"]);
    })
    .await;
    assert!(text.starts_with("The user closed"), "{text}");
    terminal
        .shows(&["half a messa▏ge"], &["on tape", "own answer"])
        .await;
}
