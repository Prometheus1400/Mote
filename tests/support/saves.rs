//! `bare("name")` in a Lua test: one plugin in a host of its own, with a
//! session that answers its saves as the test says. For what a real session
//! can't be made to do: be busy, fail to write, or close.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mlua::{Error, LuaSerdeExt as _, UserData, UserDataMethods, Value};
use mote::agent::context::fn_appender;
use mote::contracts::{CharEstimator, Entry, Fault, HistoryView, Pending, Pos, Record, ResultOf};
use mote::extensions::host::{Loaded, load};
use mote::extensions::runtime::{CallbackKind, HostServices, InvokeRequest};

/// A session with nothing in it.
struct Empty;

impl HistoryView for Empty {
    fn read(&self, _first: Pos, _last: Pos) -> Pending<'_, ResultOf<Vec<Record>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

pub struct LuaBare {
    loaded: Loaded,
    owner: String,
    answers: Arc<Mutex<VecDeque<Fault>>>,
    tried: Arc<Mutex<Vec<serde_json::Value>>>,
    services: Arc<dyn Fn() -> HostServices + Send + Sync>,
}

impl LuaBare {
    /// The plugin in `plugins/<name>`.
    pub async fn open(name: &str) -> mlua::Result<LuaBare> {
        let source = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("plugins")
            .join(name);
        let root = tempfile::tempdir().map_err(Error::external)?;
        let init = root.path().join("init.lua");
        std::fs::write(&init, format!("return {{ {{ name = {source:?} }} }}"))?;
        let loaded = load(Some(&init), Vec::new())
            .await
            .map_err(|error| Error::runtime(format!("{error:?}")))?;
        let problems = loaded.live_diagnostics();
        if !problems.is_empty() {
            return Err(Error::runtime(format!("{problems:?}")));
        }
        let answers: Arc<Mutex<VecDeque<Fault>>> = Arc::default();
        let tried: Arc<Mutex<Vec<serde_json::Value>>> = Arc::default();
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
        Ok(LuaBare {
            loaded,
            owner: source.display().to_string(),
            answers,
            tried,
            services,
        })
    }
}

impl UserData for LuaBare {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        // Call what the plugin exports.
        methods.add_async_method(
            "call",
            |lua, this, (export, args): (String, Value)| async move {
                let args: serde_json::Value = lua.from_value(args)?;
                let host = &this.loaded.host;
                let request = InvokeRequest::new(
                    host.generation(),
                    host.cancel_token(),
                    &this.owner,
                    &export,
                    CallbackKind::Export,
                    vec![args],
                );
                let services = (this.services)();
                host.invoke(request.with_services(services))
                    .await
                    .map_err(|error| Error::runtime(format!("{error:?}")))?;
                Ok(())
            },
        );
        // What the next saves get: "busy", "stale_turn", "cancelled" or the
        // reason a write failed. After them, everything is saved.
        methods.add_method("refuse", |_, this, answers: Vec<String>| {
            let faults = answers.into_iter().map(|answer| match answer.as_str() {
                "busy" => Fault::Busy,
                "stale_turn" => Fault::StaleTurn,
                "cancelled" => Fault::Cancelled,
                _ => Fault::Save(answer),
            });
            this.answers.lock().unwrap().extend(faults);
            Ok(())
        });
        // What was tried since the last look, each as JSON.
        methods.add_method("tried", |_, this, ()| {
            let tried = std::mem::take(&mut *this.tried.lock().unwrap());
            Ok(tried.iter().map(ToString::to_string).collect::<Vec<_>>())
        });
        // Let real time pass, for a plugin that tries again later.
        methods.add_async_method("sleep", |_, _, ms: u64| async move {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            Ok(())
        });
        methods.add_method("notices", |_, this, ()| {
            let notices = this.loaded.take_notices().into_iter();
            Ok(notices.map(|notice| notice.text).collect::<Vec<_>>())
        });
        // The session the plugin was loaded for is gone.
        methods.add_method("close", |_, this, ()| {
            this.loaded.host.bump_generation();
            Ok(())
        });
    }
}
