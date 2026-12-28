//! A real session with first-party plugins and a scripted model.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use mote::contracts::{
    Call, Entry, Limits, Message, Model, ModelAddress, ModelResolver, ResultOf, Status,
};
use mote::headless::{PersistentConfig, PersistentHeadless, PreparedRoute};
use serde_json::Value;

#[path = "jsonl.rs"]
mod jsonl;
#[path = "scripted.rs"]
pub mod scripted;
use scripted::{QueueModel, Scripted};

struct Resolver;

impl ModelResolver for Resolver {
    fn resolve(&self, _alias: Option<&str>) -> ResultOf<ModelAddress> {
        Ok(ModelAddress {
            model: "scripted".into(),
            connection: "scripted".into(),
        })
    }
}

pub struct Session {
    _root: tempfile::TempDir,
    /// Every request needs a reply queued here first. What is missing or left
    /// over fails the test when the session is dropped.
    pub model: Scripted,
    pub headless: Arc<PersistentHeadless>,
    #[allow(dead_code)]
    calls: AtomicUsize,
}

impl Session {
    /// Open session `s1` in the folder `work`. `plugins` lists entries of this
    /// repository as Lua. `finish` adds what a test needs before that.
    #[allow(dead_code)]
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
        let root = tempfile::tempdir().unwrap();
        let path = |name: &str| -> PathBuf { root.path().join(name) };
        for dir in ["work", "store", "home"] {
            std::fs::create_dir_all(path(dir)).unwrap();
        }
        let source = format!(
            "{before}\nreturn {{ {{ dir = {:?}, plugins = {{ {plugins} }} }} }}",
            env!("CARGO_MANIFEST_DIR")
        );
        std::fs::write(path("user.lua"), source).unwrap();
        let model = QueueModel::new();
        let headless = PersistentHeadless::new(PersistentConfig {
            init: Some(jsonl::init(&path("store"), Some(path("user.lua")))),
            home: Some(path("home")),
            store_root: path("store"),
            directory: path("work"),
            route: Some(PreparedRoute {
                model: Arc::clone(&model) as Arc<dyn Model>,
                resolver: Arc::new(Resolver),
                limits: Limits {
                    window: 100_000,
                    reserve: 1_000,
                    framing: 100,
                },
            }),
            model_alias: None,
            observe: Arc::new(|_, _| {}),
        });
        let headless = Arc::new(finish(root.path(), headless));
        headless.create("s1").await.unwrap();
        let problems = headless.ui_host().unwrap().live_diagnostics();
        assert!(problems.is_empty(), "{problems:?}");
        Session {
            _root: root,
            model,
            headless,
            calls: Default::default(),
        }
    }

    /// The folder the session works in.
    #[allow(dead_code)]
    pub fn work(&self) -> PathBuf {
        self._root.path().join("work")
    }

    /// Queue a reply that calls `name`, and return the id of the call.
    #[allow(dead_code)]
    pub fn expect_call(&self, name: &str, args: Value) -> String {
        let number = self.calls.fetch_add(1, Ordering::SeqCst);
        let id = format!("c{number}");
        let call = Call {
            id: id.clone(),
            name: name.into(),
            args: args.to_string(),
        };
        self.model.reply("ok", vec![call]);
        id
    }

    /// Queue `count` plain answers, each of which ends a turn or a step.
    #[allow(dead_code)]
    pub fn expect_answers(&self, count: usize) {
        for _ in 0..count {
            self.model.reply("ok", Vec::new());
        }
    }

    /// Run a turn that the model answers at once.
    #[allow(dead_code)]
    pub async fn turn(&self, text: &str) {
        self.expect_answers(1);
        self.headless.turn(text.into()).await.unwrap();
    }

    /// Run one turn in which the model calls `name` and then answers, and
    /// return the result of the call.
    #[allow(dead_code)]
    pub async fn call(&self, name: &str, args: Value) -> (Status, String) {
        self.call_with(name, args, 1).await
    }

    /// The same, when the turn takes `answers` replies after the call.
    #[allow(dead_code)]
    pub async fn call_with(&self, name: &str, args: Value, answers: usize) -> (Status, String) {
        let id = self.expect_call(name, args);
        self.expect_answers(answers);
        self.headless.turn("go".into()).await.unwrap();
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
    #[allow(dead_code)]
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
    #[allow(dead_code)]
    pub async fn settled_after(&self, count: usize) {
        for _ in 0..1000 {
            if self.model.attempts() >= count && !self.headless.is_busy() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let (asked, busy) = (self.model.attempts(), self.headless.is_busy());
        panic!("{asked} of {count} requests, busy: {busy}");
    }

    /// Wait until the model has read a message with `containing`. One that
    /// wakes an idle agent takes a reply, which the test queues beforehand.
    #[allow(dead_code)]
    pub async fn message(&self, containing: &str) -> String {
        for _ in 0..800 {
            if let Some(found) = self.messages().iter().find(|m| m.contains(containing)) {
                while self.headless.is_busy() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                return found.clone();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("no message with {containing}: {:?}", self.messages());
    }
}
