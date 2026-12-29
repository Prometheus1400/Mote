//! The examples of `docs/book/writing-extensions.md` run as they are written there.
//!
//! A Lua block that starts with a file name is that file, and the JSON block
//! with an `api` is the manifest of `tally`.

use std::path::Path;

use mote::contracts::Status;
use mote::terminal::InputEvent;
use mote::terminal::frontend::composer::KeyStroke;
use serde_json::json;

use crate::plugin_session::{Session, Store};
use crate::plugin_terminal::Terminal;

const GUIDE: &str = include_str!("../docs/book/writing-extensions.md");

/// The code blocks of the guide in `language`.
fn blocks(language: &str) -> Vec<&'static str> {
    let start = format!("```{language}\n");
    let after = GUIDE.split(start.as_str()).skip(1);
    after
        .map(|rest| rest.split("```").next().unwrap())
        .collect()
}

/// The blocks that are the file `name`, in order.
fn files(name: &str) -> Vec<&'static str> {
    let title = format!("-- {name}\n");
    let blocks = blocks("lua").into_iter();
    let found: Vec<_> = blocks.filter(|text| text.starts_with(&title)).collect();
    assert!(!found.is_empty(), "the guide has no {name}");
    found
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// What an `init.lua` of the guide loads, without `return { }` around it.
fn entries(init: &str) -> &str {
    let list = init.split_once("return {").unwrap().1;
    list.trim_end().strip_suffix('}').unwrap()
}

#[tokio::test]
async fn the_examples_of_the_guide_work() {
    let init = files("init.lua");
    let [hello, greet, who_is, tally, _published] = init[..] else {
        panic!("the guide has {} init.lua, not 5", init.len());
    };
    let manifest = blocks("json")
        .into_iter()
        .find(|text| text.contains("\"api\""))
        .unwrap();
    let list = [
        entries(greet),
        entries(who_is),
        &entries(tally).replace("~/code/tally", "./tally"),
        "{ './careful.lua', opts = { slow_ms = 0 } }, './report.lua',",
    ]
    .concat();
    let session = Session::open_on(Store::usual(), hello, &list, "", "", |root, headless| {
        for name in [
            "greet.lua",
            "who_is.lua",
            "careful.lua",
            "tally/init.lua",
            "report.lua",
        ] {
            write(&root.join(name), files(name)[0]);
        }
        write(&root.join("tally/mote-plugins.json"), manifest);
        headless
    })
    .await;
    let terminal = Terminal::open(&session);
    let shows = async |text: &str| {
        terminal
            .until(text, |transcript, live| {
                transcript.contains(text) || live.contains(text)
            })
            .await
    };

    terminal.send("/hello Ada");
    shows("Hello, Ada!").await;
    terminal.send("/greet");
    shows("Moin, you!").await;
    terminal.send("/report");
    shows("0 tool calls").await;

    let ada = session.call("who_is", json!({ "name": "Ada" })).await;
    assert_eq!(
        ada,
        (Status::Succeeded, "Ada Obi, billing, in Lagos".into())
    );
    let (status, text) = session.call("who_is", json!({ "name": "Bob" })).await;
    assert_eq!(status, Status::Failed);
    assert!(text.contains("nobody here is called Bob"), "{text}");
    let push = json!({ "command": "git push --force" });
    let (status, text) = session.call("shell", push).await;
    assert_eq!(status, Status::Rejected);
    assert!(text.contains("Ask the user to do it"), "{text}");

    shows("That took 0 s and 1 tool calls").await;
    shows("Calls: 3").await;
    terminal.send("/report");
    shows("3 tool calls").await;
    let toggle = || InputEvent::Key(KeyStroke::named("alt+t", None));
    terminal.input.push(toggle());
    terminal
        .until("hid the count", |_, live| !live.contains("Calls: "))
        .await;
    terminal.input.push(toggle());
    shows("Calls: 3").await;
    let problems = session.headless.ui_host().unwrap().live_diagnostics();
    assert!(problems.is_empty(), "{problems:?}");
}
