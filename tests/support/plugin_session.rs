//! A real session with first-party plugins and a scripted model.

use crate::scripted::Resolver;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use mote::contracts::{Call, Entry, Fault, Limits, Message, Model, ResultOf, Status};
use mote::headless::{PersistentConfig, PersistentHeadless, PreparedRoute};
use serde_json::Value;

use crate::jsonl;
use crate::scripted::{QueueModel, Scripted};

/// Where a session is kept. Mote's own choice is SQLite.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Store {
    Sqlite,
    Jsonl,
}

impl Store {
    /// The store of a test that does not choose one: Mote's own, or that of
    /// `MOTE_TEST_STORE`, with which GitHub runs the tests again each night.
    pub fn usual() -> Store {
        match std::env::var("MOTE_TEST_STORE").as_deref() {
            Err(_) | Ok("sqlite") => Store::Sqlite,
            Ok("jsonl") => Store::Jsonl,
            Ok(other) => panic!("MOTE_TEST_STORE is {other:?}, not \"sqlite\" or \"jsonl\""),
        }
    }
}

const LIMITS: Limits = Limits {
    window: 100_000,
    reserve: 1_000,
    framing: 100,
};

/// Plugins hear of events in order, but later than the session goes on. This
/// one hears last and writes down which of the test's own events reached it.
const LISTENER: &str = r#"{ name = "test.listener", setup = function()
    mote.on("test.heard", function(event)
        local file = assert(io.open(event.path, "w"))
        file:write(event.number)
        file:close()
    end)
end }"#;

pub struct Session {
    _root: tempfile::TempDir,
    store: Store,
    /// Every request needs a reply queued here first. What is missing or left
    /// over fails the test when the session is dropped.
    pub model: Scripted,
    pub headless: Arc<PersistentHeadless>,
    calls: AtomicUsize,
    events: AtomicUsize,
    limits: Limits,
}

impl Session {
    /// Open session `s1` in the folder `work`. `plugins` lists entries of this
    /// repository as Lua. `finish` adds what a test needs before that.
    pub async fn open(
        plugins: &str,
        finish: impl FnOnce(&Path, PersistentHeadless) -> PersistentHeadless,
    ) -> Session {
        Self::open_with("", plugins, finish).await
    }

    /// The same, with Lua that the user's `init.lua` runs first.
    pub async fn open_with(
        before: &str,
        plugins: &str,
        finish: impl FnOnce(&Path, PersistentHeadless) -> PersistentHeadless,
    ) -> Session {
        Self::open_on(Store::usual(), before, "", plugins, "", finish).await
    }

    /// The same on a chosen store. `entries` go before those of this repository,
    /// and `after` behind them.
    pub async fn open_on(
        store: Store,
        before: &str,
        entries: &str,
        plugins: &str,
        after: &str,
        finish: impl FnOnce(&Path, PersistentHeadless) -> PersistentHeadless,
    ) -> Session {
        let parts = [entries, plugins, after];
        Self::open_limited(LIMITS, store, before, parts, finish).await
    }

    /// The same, with a model of these limits. `parts` are `entries`,
    /// `plugins` and `after`.
    pub async fn open_limited(
        limits: Limits,
        store: Store,
        before: &str,
        parts: [&str; 3],
        finish: impl FnOnce(&Path, PersistentHeadless) -> PersistentHeadless,
    ) -> Session {
        let [entries, plugins, after] = parts;
        let root = tempfile::tempdir().unwrap();
        let path = |name: &str| -> PathBuf { root.path().join(name) };
        for dir in ["work", "store", "home"] {
            std::fs::create_dir_all(path(dir)).unwrap();
        }
        let source = format!(
            "{before}\nreturn {{ {entries} {{ dir = {:?}, plugins = {{ {plugins} }} }}, {LISTENER}, {after} }}",
            env!("CARGO_MANIFEST_DIR")
        );
        std::fs::write(path("user.lua"), source).unwrap();
        let model = QueueModel::new();
        let headless = Self::process(root.path(), store, &model, limits.clone());
        let headless = Arc::new(finish(root.path(), headless));
        headless.create("s1").await.unwrap();
        let problems = headless.ui_host().unwrap().live_diagnostics();
        assert!(problems.is_empty(), "{problems:?}");
        Session {
            _root: root,
            store,
            model,
            headless,
            calls: Default::default(),
            events: Default::default(),
            limits,
        }
    }

    /// Mote as one process runs it, over the files in `root`.
    fn process(
        root: &Path,
        store: Store,
        model: &Arc<QueueModel>,
        limits: Limits,
    ) -> PersistentHeadless {
        let user = root.join("user.lua");
        PersistentHeadless::new(PersistentConfig {
            init: Some(match store {
                Store::Sqlite => user,
                Store::Jsonl => jsonl::init(&root.join("store"), Some(user)),
            }),
            home: Some(root.join("home")),
            store_root: root.join("store"),
            directory: root.join("work"),
            route: Some(PreparedRoute {
                effort: Default::default(),
                model: Arc::clone(model) as Arc<dyn Model>,
                resolver: Arc::new(Resolver),
                limits,
            }),
            model_alias: None,
            observe: Arc::new(|_, _| {}),
        })
        .with_settings_root(root.join("settings"))
    }

    /// End this process and resume `id` in a new one, as after a restart.
    /// What `finish` added is gone.
    pub async fn restart(&mut self, id: &str) {
        self.headless.shutdown().await;
        let headless = Self::process(
            self._root.path(),
            self.store,
            &self.model,
            self.limits.clone(),
        );
        headless.resume(id).await.unwrap();
        self.headless = Arc::new(headless);
    }

    /// The folder the session works in.
    pub fn work(&self) -> PathBuf {
        self._root.path().join("work")
    }

    /// Queue a reply that calls `name`, and return the id of the call.
    pub fn expect_call(&self, name: &str, args: &Value) -> String {
        let call = self.new_call(name, args);
        let id = call.id.clone();
        self.model.reply("ok", vec![call]);
        id
    }

    /// A call with an id of its own, for a reply the test builds.
    pub fn new_call(&self, name: &str, args: &Value) -> Call {
        let number = self.calls.fetch_add(1, Ordering::SeqCst);
        Call {
            id: format!("c{number}"),
            name: name.into(),
            args: args.to_string(),
        }
    }

    /// Queue `count` plain answers, each of which ends a turn or a step.
    pub fn expect_answers(&self, count: usize) {
        for _ in 0..count {
            self.model.reply("ok", Vec::new());
        }
    }

    /// Run a turn whose replies are queued, after the one before it. Plugins
    /// have heard how it ended when this returns.
    pub async fn drive(&self, text: &str) -> ResultOf<()> {
        self.idle().await;
        let ended = self.headless.turn(text.into()).await.map(|_| ());
        self.heard().await;
        ended
    }

    /// Wait until plugins have heard every event published so far.
    pub async fn heard(&self) {
        let host = self.headless.ui_host().expect("no plugins are loaded");
        let number = self.events.fetch_add(1, Ordering::SeqCst).to_string();
        let path = self._root.path().join("heard");
        let event = serde_json::json!({ "path": path, "number": number });
        host.publish("test.heard", event);
        for _ in 0..5000 {
            if std::fs::read_to_string(&path).is_ok_and(|seen| seen == number) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        panic!("plugins did not hear event {number}");
    }

    /// Wait until no turn runs and the task that drove the last one has let go
    /// of the session. That is a moment after `is_busy` ends, and until then a
    /// turn or a reload is refused as busy. `list` needs the same guard.
    pub async fn idle(&self) {
        for _ in 0..1000 {
            let held = || async { matches!(self.headless.list().await, Err(Fault::Busy)) };
            if !self.headless.is_busy() && !held().await {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("the session stayed busy");
    }

    /// Run a turn that the model answers at once.
    pub async fn turn(&self, text: &str) {
        self.expect_answers(1);
        self.drive(text).await.unwrap();
    }

    /// Run one turn in which the model calls `name` and then answers, and
    /// return the result of the call.
    pub async fn call(&self, name: &str, args: Value) -> (Status, String) {
        self.call_with(name, args, 1).await
    }

    /// The same, when the turn takes `answers` replies after the call.
    pub async fn call_with(&self, name: &str, args: Value, answers: usize) -> (Status, String) {
        let id = self.expect_call(name, &args);
        drop(args);
        self.expect_answers(answers);
        self.drive("go").await.unwrap();
        let requests = self.model.requests();
        requests
            .iter()
            .flat_map(|request| &request.input)
            .find_map(|message| match message {
                Message::Conversation(Entry::Tool(outcome)) if outcome.id == id => {
                    Some((outcome.status.clone(), outcome.content.clone()))
                }
                _ => None,
            })
            .expect("the call has a result")
    }

    /// Messages the model has read from plugins.
    pub fn messages(&self) -> Vec<String> {
        let requests = self.model.requests();
        let newest = requests.last().into_iter();
        newest
            .flat_map(|request| &request.input)
            .filter_map(|message| match message {
                Message::Conversation(Entry::Message(message)) => Some(message.text.clone()),
                _ => None,
            })
            .collect()
    }

    /// Wait until the model has had `count` requests in all and the last turn
    /// has ended.
    pub async fn settled_after(&self, count: usize) {
        for _ in 0..1000 {
            if self.model.attempts() >= count && !self.headless.is_busy() {
                self.idle().await;
                return self.heard().await;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let (asked, busy) = (self.model.attempts(), self.headless.is_busy());
        panic!("{asked} of {count} requests, busy: {busy}");
    }

    /// Wait until the model has read a message with `containing`. One that
    /// wakes an idle agent takes a reply, which the test queues beforehand.
    pub async fn message(&self, containing: &str) -> String {
        for _ in 0..800 {
            if let Some(found) = self.messages().iter().find(|m| m.contains(containing)) {
                self.idle().await;
                self.heard().await;
                return found.clone();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("no message with {containing}: {:?}", self.messages());
    }
}
