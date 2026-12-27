//! A real session with first-party plugins and a scripted model.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mote::contracts::{
    Call, CancelToken, Entry, Limits, Message, Model, ModelAddress, ModelError, ModelResolver,
    Pending, Preview, Reply, Request, ResultOf, Status,
};
use mote::headless::{PersistentConfig, PersistentHeadless, PreparedRoute};
use serde_json::Value;

#[path = "jsonl.rs"]
mod jsonl;

/// Replies in order, then plain answers. Keeps what the model was sent.
#[derive(Default)]
pub struct Script {
    pub replies: Mutex<VecDeque<Vec<Call>>>,
    pub requests: Mutex<Vec<Vec<Message>>>,
    /// Replies to requests with a web search. One too few fails the test.
    #[allow(dead_code)]
    pub searches: Mutex<VecDeque<Result<Reply, ModelError>>>,
}

impl Model for Script {
    fn attempt(
        &self,
        req: Arc<Request>,
        _cancel: CancelToken,
        _emit: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        self.requests.lock().unwrap().push(req.input.clone());
        if req.web_search {
            let reply = self.searches.lock().unwrap().pop_front();
            return Box::pin(async move { reply.expect("no scripted search is left") });
        }
        let calls = self.replies.lock().unwrap().pop_front().unwrap_or_default();
        Box::pin(async move {
            Ok(Reply {
                sources: Vec::new(),
                text: "ok".into(),
                effort: None,
                replay: None,
                calls,
                usage: None,
                metadata: None,
            })
        })
    }
}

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
    pub model: Arc<Script>,
    pub headless: Arc<PersistentHeadless>,
    #[allow(dead_code)]
    calls: std::sync::atomic::AtomicUsize,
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
        let model = Arc::new(Script::default());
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

    /// Run one turn in which the model calls `name`, and return the result.
    #[allow(dead_code)]
    pub async fn call(&self, name: &str, args: Value) -> (Status, String) {
        let id = format!(
            "c{}",
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        );
        self.model.replies.lock().unwrap().push_back(vec![Call {
            id: id.clone(),
            name: name.into(),
            args: args.to_string(),
        }]);
        self.headless.turn("go".into()).await.unwrap();
        let requests = self.model.requests.lock().unwrap();
        requests
            .iter()
            .flatten()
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
        let requests = self.model.requests.lock().unwrap();
        let newest = requests.last().into_iter().flatten();
        newest
            .filter_map(|message| match message {
                Message::Conversation(Entry::Message(message)) => Some(message.text.clone()),
                _ => None,
            })
            .collect()
    }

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
