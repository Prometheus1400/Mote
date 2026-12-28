//! How `mote.todo` and `mote.stash` save a change that the session does not
//! take at once: the real plugins and host, with a scripted session.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mote::context::fn_appender;
use mote::contracts::{CharEstimator, Entry, Fault, HistoryView, Pending, Pos, Record, ResultOf};
use mote::extensions::host::{Loaded, load};
use mote::runtime::{CallbackKind, HostServices, InvokeRequest};
use serde_json::{Value, json};

/// One of the plugins, with a session that gives `answers` and then takes
/// everything.
struct Saves {
    loaded: Loaded,
    owner: String,
    answers: Arc<Mutex<VecDeque<Fault>>>,
    tried: Arc<Mutex<Vec<Value>>>,
    services: Arc<dyn Fn() -> HostServices + Send + Sync>,
}

/// A session with nothing in it.
struct Empty;

impl HistoryView for Empty {
    fn read(&self, _first: Pos, _last: Pos) -> Pending<'_, ResultOf<Vec<Record>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

impl Saves {
    async fn open(plugin: &str) -> Saves {
        let source = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("plugins")
            .join(plugin);
        let root = tempfile::tempdir().unwrap();
        let init = root.path().join("init.lua");
        std::fs::write(&init, format!("return {{ {{ name = {source:?} }} }}")).unwrap();
        let loaded = load(Some(&init), Vec::new()).await.unwrap();
        let problems = loaded.live_diagnostics();
        assert!(problems.is_empty(), "{problems:?}");
        let answers: Arc<Mutex<VecDeque<Fault>>> = Arc::default();
        let tried: Arc<Mutex<Vec<Value>>> = Arc::default();
        let appender = {
            let (answers, tried) = (answers.clone(), tried.clone());
            fn_appender(move |entry| {
                let Entry::Extension(entry) = entry else {
                    panic!("{entry:?}");
                };
                tried.lock().unwrap().push(entry.payload);
                let answer = answers.lock().unwrap().pop_front();
                Box::pin(async move { answer.map_or(Ok(1), Err) })
            })
        };
        let host = loaded.host.clone();
        let services: Arc<dyn Fn() -> HostServices + Send + Sync> = Arc::new(move || {
            let (generation, cancel) = (host.generation(), host.cancel_token());
            let mut services = HostServices::new(generation, cancel, Arc::new(CharEstimator));
            services.history = Some(Arc::new(Empty));
            services.appender = Some(appender.clone());
            services
        });
        loaded.set_action_services(services.clone());
        let owner = source.display().to_string();
        Saves {
            loaded,
            owner,
            answers,
            tried,
            services,
        }
    }

    async fn call(&self, export: &str, args: Value) {
        let host = &self.loaded.host;
        let request = InvokeRequest::new(
            host.generation(),
            host.cancel_token(),
            &self.owner,
            export,
            CallbackKind::Export,
            vec![args],
        );
        let services = (self.services)();
        host.invoke(request.with_services(services)).await.unwrap();
    }

    fn answer(&self, faults: &[Fault]) {
        self.answers.lock().unwrap().extend(faults.iter().cloned());
    }

    /// What was tried since the last look, as text.
    fn tried(&self) -> Vec<String> {
        let tried = std::mem::take(&mut *self.tried.lock().unwrap());
        tried.iter().map(Value::to_string).collect()
    }

    fn notices(&self) -> Vec<String> {
        let notices = self.loaded.take_notices().into_iter();
        notices.map(|notice| notice.text).collect()
    }
}

/// Each plugin, with the export that changes it and two changes.
fn plugins() -> [(&'static str, &'static str, Value, Value); 2] {
    let add = |title: &str| json!({ "add": [title] });
    [
        ("todo", "change", add("first"), add("second")),
        ("stash", "set", json!("first"), json!("second")),
    ]
}

#[tokio::test(start_paused = true)]
async fn a_busy_session_gets_the_newest_state_once_it_is_free() {
    for (plugin, export, first, second) in plugins() {
        let saves = Saves::open(plugin).await;
        saves.answer(&[Fault::Busy, Fault::Busy, Fault::StaleTurn]);
        saves.call(export, first).await;
        saves.call(export, second).await;
        assert_eq!(saves.tried().len(), 2, "{plugin}");
        tokio::time::sleep(Duration::from_millis(1100)).await;
        assert_eq!(saves.tried().len(), 1, "{plugin}: one retry for both");
        tokio::time::sleep(Duration::from_secs(60)).await;
        let tried = saves.tried();
        assert_eq!(tried.len(), 1, "{plugin}: saved once: {tried:?}");
        assert!(tried[0].contains("second"), "{plugin}: {tried:?}");
        assert!(saves.notices().is_empty(), "{plugin}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_failure_that_stays_is_reported_once_and_not_tried_again() {
    for (plugin, export, first, second) in plugins() {
        let saves = Saves::open(plugin).await;
        saves.answer(&[
            Fault::Save("disk full".into()),
            Fault::Save("disk full".into()),
        ]);
        saves.call(export, first).await;
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert_eq!(saves.tried().len(), 1, "{plugin}");
        let notices = saves.notices();
        assert_eq!(notices.len(), 1, "{plugin}: {notices:?}");
        assert!(notices[0].contains("save failed: disk full"), "{notices:?}");
        // A later change is a new try, and says nothing new.
        saves.call(export, second).await;
        assert_eq!(saves.tried().len(), 1, "{plugin}");
        assert!(saves.notices().is_empty(), "{plugin}");
    }
}

#[tokio::test(start_paused = true)]
async fn nothing_is_saved_for_a_session_that_is_closed() {
    for (plugin, export, first, second) in plugins() {
        // Closed when the change is made.
        let saves = Saves::open(plugin).await;
        saves.answer(&[Fault::Cancelled]);
        saves.call(export, first).await;
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert_eq!(saves.tried().len(), 1, "{plugin}");
        assert!(saves.notices().is_empty(), "{plugin}");

        // Closed before the next try.
        saves.answer(&[Fault::Busy]);
        saves.call(export, second).await;
        saves.loaded.host.bump_generation();
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert_eq!(saves.tried().len(), 1, "{plugin}");
    }
}
