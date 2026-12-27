//! `mote.history` in the terminal of a real session, over saved sessions of
//! several folders.

use std::path::Path;
use std::process::Command;

use mote::terminal::InputEvent;
use mote::terminal::frontend::composer::KeyStroke;
use serde_json::json;

#[path = "support/plugin_session.rs"]
mod plugin_session;
use plugin_session::Session;
#[path = "support/plugin_terminal.rs"]
mod plugin_terminal;
use plugin_terminal::Terminal;

/// Save a session with these prompts, as if used from `directory`.
fn save(root: &Path, id: &str, directory: &Path, prompts: &[&str]) {
    std::fs::create_dir_all(directory).unwrap();
    let mut file = format!(
        "{}\n",
        json!({ "mote_header": 1, "id": id, "directory": directory })
    );
    for (index, text) in prompts.iter().enumerate() {
        let entry = json!({ "kind": "user", "text": text });
        file += &format!("{}\n", json!({ "pos": index + 1, "entry": entry }));
    }
    std::fs::write(root.join("store").join(format!("{id}.jsonl")), file).unwrap();
}

/// A session in `work`, with others saved in `work/sub` and `other`.
async fn open(opts: &str, more: &str, repository: bool) -> (Session, Terminal) {
    let plugins = format!("{{ 'mote.history', opts = {opts} }}{more}");
    let session = Session::open(&plugins, |root, headless| {
        let work = root.join("work");
        if repository {
            let mut git = Command::new("git");
            let git = git.args(["init", "--quiet"]).arg(&work).status().unwrap();
            assert!(git.success());
        }
        let long = "fix the retry countdown\n\none\ntwo\nthree\nfour\nfive\nsix";
        save(root, "a", &work.join("sub"), &["from below", long]);
        save(root, "b", &root.join("other"), &["elsewhere"]);
        headless
    })
    .await;
    session.headless.turn("first here".into()).await.unwrap();
    session.headless.turn("second here".into()).await.unwrap();
    let terminal = Terminal::open(&session);
    (session, terminal)
}

impl Terminal {
    fn press(&self, key: &str) {
        self.input.push(match key {
            "escape" => InputEvent::Escape,
            "tab" => InputEvent::Tab,
            "up" => InputEvent::Up,
            "down" => InputEvent::Down,
            key => InputEvent::Key(KeyStroke::new(key)),
        });
    }

    async fn shows(&self, wanted: &[&str], gone: &[&str]) -> String {
        let what = format!("showed {wanted:?} without {gone:?}");
        let ready = |live: &str| {
            wanted.iter().all(|text| live.contains(text))
                && !gone.iter().any(|text| live.contains(text))
        };
        self.until(&what, |_, live| ready(live)).await.1
    }
}

#[tokio::test]
async fn up_on_an_empty_composer_finds_a_prompt_by_any_word_in_it() {
    let (session, terminal) = open("{}", "", true).await;
    terminal.press("up");
    let live = terminal
        .shows(
            &[
                "Prompt history · repo",
                "first here",
                "from below",
                "Tab all",
            ],
            &["elsewhere", "loading"],
        )
        .await;
    assert!(
        live.find("second here").unwrap() < live.find("first here").unwrap(),
        "the newest first: {live}"
    );
    terminal.press("tab");
    let live = terminal
        .shows(&["Prompt history · all", "elsewhere"], &["loading"])
        .await;
    let folder = |prompt: &str, folder: &str| {
        let row = live.lines().find(|row| row.contains(prompt));
        assert!(row.is_some_and(|row| row.ends_with(folder)), "{live}");
    };
    folder("elsewhere", "other");
    folder("from below", "sub");
    terminal.press("tab");
    terminal
        .shows(
            &["Prompt history · session", "second here"],
            &["below", "loading"],
        )
        .await;

    // Found by what is not in its first line, and read before it is taken.
    terminal.press("tab");
    terminal.write("five");
    terminal
        .shows(&["fix the retry countdown", "two"], &["second here", "six"])
        .await;
    let asked = session.model.requests.lock().unwrap().len();
    terminal.input.push(InputEvent::Enter);
    terminal
        .shows(&["3 more draft lines", "six"], &["Prompt history"])
        .await;
    assert_eq!(session.model.requests.lock().unwrap().len(), asked);

    // With text in the composer, Up is Up.
    terminal.press("up");
    terminal.press("escape");
    terminal.shows(&["Write a message"], &["six"]).await;
    terminal.write("draft");
    terminal.press("up");
    terminal.shows(&["second here"], &["Prompt history"]).await;
}

#[tokio::test]
async fn it_works_outside_a_repository_and_beside_the_queue() {
    let (session, terminal) = open("{ command = 'history' }", ", 'mote.queue'", false).await;
    terminal.send("/history below");
    terminal
        .shows(&["Prompt history · repo", "from below"], &["here"])
        .await;
    terminal.press("escape");
    terminal.shows(&[], &["Prompt history"]).await;

    session
        .model
        .replies
        .lock()
        .unwrap()
        .push_back(vec![mote::contracts::Call {
            id: "c1".into(),
            name: "shell".into(),
            args: json!({ "command": "while [ ! -e done ]; do sleep 0.02; done" }).to_string(),
        }]);
    terminal.send("go");
    terminal.shows(&["sleep 0.02"], &[]).await;
    terminal.send("waits");
    terminal.shows(&["↳ 1 queued"], &[]).await;
    terminal.press("up");
    terminal
        .shows(&["▸ queue waits"], &["Prompt history"])
        .await;
    std::fs::write(session.work().join("done"), "").unwrap();
}

#[tokio::test]
async fn its_parts_can_be_changed() {
    let opts =
        "{ key = 'ctrl+x', tabs = { 'all' }, tab = 'all', preview_rows = 0, hint = 'hint of mine',
        words = { title = 'Earlier', all = '' }, style = { max_rows = 2 },
        row = function(prompt, scope, row) row.title = '<' .. row.title .. '>' return row end }";
    let (_session, terminal) = open(opts, "", false).await;
    terminal.press("ctrl+x");
    let live = terminal
        .shows(&["Earlier", "<second here>", "hint of mine"], &["·"])
        .await;
    assert_eq!(live.matches('<').count(), 2, "{live}");
    terminal.input.push(InputEvent::Enter);
    terminal.shows(&["second here"], &["<"]).await;
}
