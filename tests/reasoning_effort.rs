//! Offline session-level checks for confirmed reasoning-effort state.
//! No model or provider is contacted: records are kept in memory.

use crate::prepare as support;

use std::sync::{Arc, Mutex};

use mote::{
    contracts::{
        EFFORT_KIND, EFFORT_OWNER, EffortChange, Entry, Event, ExtensionEntry, Fault, HistoryView,
        Observe, Pending, Pos, Record, ResultOf, Store,
    },
    providers::effort::{EffortChoice, EffortLevel},
    session::{self, Session},
};
use serde_json::json;
use tokio::sync::Semaphore;

/// In-memory store. When `gate` is set, each selection-record save waits for
/// one permit, so a test can hold confirmation of a selection record. Other
/// saves are never held, so the rest of a turn keeps moving.
struct MemStore {
    records: Mutex<Vec<Record>>,
    gate: Option<Arc<Semaphore>>,
}

impl Default for MemStore {
    fn default() -> Self {
        MemStore {
            records: Mutex::new(Vec::new()),
            gate: None,
        }
    }
}

impl MemStore {
    fn gated() -> (MemStore, Arc<Semaphore>) {
        let gate = Arc::new(Semaphore::new(0));
        (
            MemStore {
                records: Mutex::new(Vec::new()),
                gate: Some(Arc::clone(&gate)),
            },
            gate,
        )
    }

    fn snapshot(&self) -> Vec<Record> {
        self.records.lock().unwrap().clone()
    }
}

impl Store for MemStore {
    fn append(&self, record: Record) -> Pending<'_, ResultOf<Pos>> {
        Box::pin(async move {
            let is_effort =
                matches!(&record.entry, Entry::Extension(ext) if ext.owner == EFFORT_OWNER);
            if let (Some(gate), true) = (&self.gate, is_effort) {
                gate.acquire().await.expect("gate open").forget();
            }
            let pos = record.pos;
            self.records.lock().unwrap().push(record);
            Ok(pos)
        })
    }
}

fn observe() -> Observe {
    Arc::new(|_turn, _event: Event| {})
}

fn start() -> (Session, Arc<MemStore>) {
    let store = Arc::new(MemStore::default());
    let session = session::start(store.clone(), observe());
    (session, store)
}

fn medium() -> EffortChoice {
    EffortChoice::Level(EffortLevel::Medium)
}

fn high() -> EffortChoice {
    EffortChoice::Level(EffortLevel::High)
}

fn effort_records(store: &MemStore) -> Vec<Record> {
    store
        .snapshot()
        .into_iter()
        .filter(
            |record| matches!(&record.entry, Entry::Extension(ext) if ext.owner == EFFORT_OWNER),
        )
        .collect()
}

#[tokio::test]
async fn selection_appends_one_reserved_record_and_applies_after_confirmation() {
    let (store, gate) = MemStore::gated();
    let store = Arc::new(store);
    let session = session::start(store.clone(), observe());
    let change = session
        .set_effort(high(), json!({"model": "fake"}))
        .await
        .unwrap();
    let EffortChange::Recorded(pos) = change else {
        panic!("expected a recorded selection, got {change:?}");
    };

    // Accepted but not confirmed: pending is visible, selected is not yet applied.
    let state = session.effort_state().await.unwrap();
    assert_eq!(state.pending, Some(high()));
    assert_eq!(state.selected, EffortChoice::ProviderDefault);

    gate.add_permits(1);
    session.wait_confirmed(pos).await.unwrap();
    let state = session.effort_state().await.unwrap();
    assert_eq!(state.selected, high());
    assert_eq!(state.pending, None);

    let records = effort_records(&store);
    assert_eq!(records.len(), 1);
    match &records[0].entry {
        Entry::Extension(ExtensionEntry {
            owner,
            kind,
            payload,
        }) => {
            assert_eq!(owner, EFFORT_OWNER);
            assert_eq!(kind, EFFORT_KIND);
            assert_eq!(payload["requested"], json!("high"));
        }
        other => panic!("expected extension record, got {other:?}"),
    }
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn unchanged_selection_appends_nothing() {
    let (session, store) = start();
    let EffortChange::Recorded(pos) = session.set_effort(medium(), json!({})).await.unwrap() else {
        panic!("first selection must record");
    };
    session.wait_confirmed(pos).await.unwrap();

    assert_eq!(
        session.set_effort(medium(), json!({})).await.unwrap(),
        EffortChange::Unchanged
    );
    // Comparing against the pending value too: a repeat before confirmation is a no-op.
    let EffortChange::Recorded(next) = session.set_effort(high(), json!({})).await.unwrap() else {
        panic!("change must record");
    };
    assert_eq!(
        session.set_effort(high(), json!({})).await.unwrap(),
        EffortChange::Unchanged
    );
    session.wait_confirmed(next).await.unwrap();
    assert_eq!(effort_records(&store).len(), 2);
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn restore_installs_selection_without_a_record() {
    let (session, store) = start();
    session
        .restore_effort(EffortChoice::Level(EffortLevel::Low))
        .await
        .unwrap();
    let state = session.effort_state().await.unwrap();
    assert_eq!(state.selected, EffortChoice::Level(EffortLevel::Low));
    assert_eq!(state.pending, None);
    assert!(effort_records(&store).is_empty());
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn effort_records_are_never_model_input() {
    let (session, _store) = start();
    let EffortChange::Recorded(pos) = session.set_effort(high(), json!({})).await.unwrap() else {
        panic!("change must record");
    };
    session.wait_confirmed(pos).await.unwrap();

    let view: Arc<dyn HistoryView> = session.view(pos);
    let before = view.read(1, pos).await.unwrap();
    assert!(
        before
            .iter()
            .any(|r| matches!(&r.entry, Entry::Extension(e) if e.owner == EFFORT_OWNER))
    );
    let builder = support::local_prepare(
        "fake",
        mote::contracts::Limits {
            window: 10_000,
            reserve: 100,
            framing: 0,
        },
    );
    let request = mote::contracts::Prepare::build(&*builder, view, pos, Vec::new())
        .await
        .unwrap();
    let leaked: Vec<_> = request
        .input
        .iter()
        .filter(|message| {
            matches!(message, mote::contracts::Message::Conversation(entry) if matches!(entry, Entry::Extension(_)))
        })
        .collect();
    assert!(
        leaked.is_empty(),
        "control record leaked into input: {leaked:?}"
    );
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn save_failure_never_applies_the_selection() {
    struct FailingStore;
    impl Store for FailingStore {
        fn append(&self, _record: Record) -> Pending<'_, ResultOf<Pos>> {
            Box::pin(async { Err(Fault::Save("disk full".into())) })
        }
    }
    let session = session::start(Arc::new(FailingStore), observe());
    let result = session.set_effort(high(), json!({})).await;
    // The write may be reported at accept or on the failed confirmation;
    // either way the selection must not become applied.
    if let Ok(EffortChange::Recorded(pos)) = result {
        assert!(session.wait_confirmed(pos).await.is_err());
    }
    let state = session.effort_state().await.unwrap_or_default();
    assert_eq!(state.selected, EffortChoice::ProviderDefault);
    let _ = session.shutdown().await;
}

#[tokio::test]
async fn held_save_returns_promptly_and_later_selections_build_on_the_pending_one() {
    let (store, gate) = MemStore::gated();
    let store = Arc::new(store);
    let session = session::start(store.clone(), observe());
    let wait = std::time::Duration::from_secs(2);

    // Both selections are accepted while their saves are held. Each call
    // returns without waiting for confirmation, so input stays responsive.
    let EffortChange::Recorded(first) =
        tokio::time::timeout(wait, session.set_effort(high(), json!({})))
            .await
            .expect("accepting a selection must not wait for its held save")
            .unwrap()
    else {
        panic!("first selection must record");
    };
    let low = EffortChoice::Level(EffortLevel::Low);
    let EffortChange::Recorded(second) =
        tokio::time::timeout(wait, session.set_effort(low, json!({})))
            .await
            .expect("a second selection must not wait for the held save")
            .unwrap()
    else {
        panic!("second selection must record");
    };
    assert!(second > first);

    // The newest accepted choice is pending; nothing unconfirmed is selected.
    let state = tokio::time::timeout(wait, session.effort_state())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(state.pending, Some(low));
    assert_eq!(state.selected, EffortChoice::ProviderDefault);

    // A step prepared while both saves are held freezes the confirmed value.
    let (_turn, pos, handle) = session.submit("hello".into()).await.unwrap();
    let boundary = tokio::time::timeout(wait, handle.effort_boundary(pos))
        .await
        .expect("preparing a step must not wait for the held save")
        .unwrap();
    assert_eq!(boundary.requested, EffortChoice::ProviderDefault);

    gate.add_permits(2);
    session.wait_confirmed(second).await.unwrap();
    let state = session.effort_state().await.unwrap();
    assert_eq!(state.selected, low);
    assert_eq!(state.pending, None);
    assert_eq!(effort_records(&store).len(), 2);
    session.shutdown().await.unwrap();
}

mod loop_boundary {
    use std::{
        collections::VecDeque,
        sync::{Arc, Mutex},
    };

    use mote::{
        agent::turn_loop as agent_loop,
        contracts::{
            Call, CancelToken, EffortChange, EffortState, Entry, Limits, Message, Model,
            ModelError, Pending, Pos, Preview, ProviderReplay, Reply, Request, Stop, Tools,
        },
        providers::effort::{EffortChoice, EffortLevel},
        session::{self, Session},
        tools::NativeTools,
    };
    use serde_json::json;
    use tokio::sync::Semaphore;

    use super::{MemStore, observe};

    /// Scripted model: each attempt pops one reply and records its request.
    /// On the first attempt it first selects `change_to` and waits for the
    /// confirmation, while step 1 is already in flight.
    struct ScriptedModel {
        replies: Mutex<VecDeque<Reply>>,
        seen: Mutex<Vec<Arc<Request>>>,
        session: Arc<Session>,
        change_to: EffortChoice,
    }

    impl Model for ScriptedModel {
        fn attempt(
            &self,
            req: Arc<Request>,
            _cancel: CancelToken,
            _emit: Arc<dyn Fn(Preview) + Send + Sync>,
        ) -> Pending<'_, Result<Reply, ModelError>> {
            Box::pin(async move {
                let first = self.seen.lock().unwrap().is_empty();
                self.seen.lock().unwrap().push(req);
                if first {
                    let change = self
                        .session
                        .set_effort(self.change_to, json!({}))
                        .await
                        .unwrap();
                    if let EffortChange::Recorded(pos) = change {
                        self.session.wait_confirmed(pos).await.unwrap();
                    }
                }
                Ok(self
                    .replies
                    .lock()
                    .unwrap()
                    .pop_front()
                    .expect("scripted reply"))
            })
        }
    }

    fn reply(text: &str, calls: Vec<Call>) -> Reply {
        Reply {
            thinking: String::new(),
            sources: Vec::new(),
            effort: None,
            replay: None,
            text: text.into(),
            calls,
            usage: None,
            metadata: None,
        }
    }

    /// Scripted held-save scenario. Attempt 1 (request A, medium) accepts a
    /// change to `change_to` while its save is held, then fails transiently.
    /// The retry must reuse A exactly. Attempt 2 releases and confirms the
    /// save, then returns reasoning plus a tool call. Attempt 3, after the
    /// tool step, must use the new level.
    struct HeldModel {
        seen: Mutex<Vec<Arc<Request>>>,
        session: Arc<Session>,
        change_to: EffortChoice,
        gate: Arc<Semaphore>,
        recorded: Mutex<Option<Pos>>,
        active_during_hold: Mutex<Option<EffortState>>,
    }

    impl Model for HeldModel {
        fn attempt(
            &self,
            req: Arc<Request>,
            _cancel: CancelToken,
            _emit: Arc<dyn Fn(Preview) + Send + Sync>,
        ) -> Pending<'_, Result<Reply, ModelError>> {
            Box::pin(async move {
                let attempt = {
                    let mut seen = self.seen.lock().unwrap();
                    seen.push(Arc::clone(&req));
                    seen.len()
                };
                match attempt {
                    1 => {
                        let change = tokio::time::timeout(
                            std::time::Duration::from_secs(2),
                            self.session.set_effort(self.change_to, json!({})),
                        )
                        .await
                        .expect("a held save must not stall the in-flight step")
                        .unwrap();
                        let EffortChange::Recorded(pos) = change else {
                            panic!("change must record");
                        };
                        *self.recorded.lock().unwrap() = Some(pos);
                        *self.active_during_hold.lock().unwrap() =
                            Some(self.session.effort_state().await.unwrap());
                        Err(Stop::Transient.into())
                    }
                    2 => {
                        self.gate.add_permits(1);
                        let pos = self
                            .recorded
                            .lock()
                            .unwrap()
                            .expect("recorded in attempt 1");
                        self.session.wait_confirmed(pos).await.unwrap();
                        Ok(Reply {
                            thinking: String::new(),
                            sources: Vec::new(),
                            effort: None,
                            replay: Some(Box::new(ProviderReplay {
                                version: 1,
                                provider: "openai".into(),
                                connection: "api-key".into(),
                                model: "fake".into(),
                                payload: vec![json!({"type": "reasoning", "id": "r1"})],
                            })),
                            text: String::new(),
                            calls: vec![call("c1", "missing_tool", "{}")],
                            usage: None,
                            metadata: None,
                        })
                    }
                    _ => Ok(reply("done", Vec::new())),
                }
            })
        }
    }

    fn call(id: &str, name: &str, args: &str) -> Call {
        Call {
            id: id.into(),
            name: name.into(),
            args: args.into(),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn held_save_keeps_request_a_and_its_retry_then_the_tool_step_uses_the_new_level() {
        let dir = tempfile::tempdir().unwrap();
        let (store, gate) = MemStore::gated();
        let session = Arc::new(session::start(Arc::new(store), observe()));
        let medium = EffortChoice::Level(EffortLevel::Medium);
        let high = EffortChoice::Level(EffortLevel::High);
        session.restore_effort(medium).await.unwrap();

        let model = Arc::new(HeldModel {
            seen: Mutex::new(Vec::new()),
            session: Arc::clone(&session),
            change_to: high,
            gate: Arc::clone(&gate),
            recorded: Mutex::new(None),
            active_during_hold: Mutex::new(None),
        });
        let prepare = super::support::local_prepare(
            "fake",
            Limits {
                window: 100_000,
                reserve: 100,
                framing: 0,
            },
        );
        let tools: Arc<dyn Tools> = Arc::new(NativeTools::new(dir.path().to_path_buf()));

        let (_turn, pos, handle) = session.submit("hello".into()).await.unwrap();
        agent_loop::run(handle, pos, model.clone(), tools, prepare)
            .await
            .unwrap();

        let seen = model.seen.lock().unwrap().clone();
        assert_eq!(
            seen.len(),
            3,
            "attempt, transient retry, then the tool step"
        );
        assert!(
            Arc::ptr_eq(&seen[0], &seen[1]),
            "retry must reuse request A"
        );
        assert_eq!(seen[0].effort.requested, medium);
        assert_eq!(seen[0].effort, seen[1].effort);
        assert_eq!(seen[2].effort.requested, high);

        // While A was in flight the change was pending and A stayed active at medium.
        let during = model.active_during_hold.lock().unwrap().clone().unwrap();
        assert_eq!(during.pending, Some(high));
        assert_eq!(during.selected, medium);
        assert_eq!(during.active.map(|r| r.requested), Some(medium));

        // The reasoning replay from the tool step is carried into the next request.
        let carried = seen[2].input.iter().any(|message| {
            matches!(
                message,
                Message::Conversation(Entry::Assistant(reply))
                    if reply.replay.as_ref().is_some_and(|replay| replay.version == 1)
            )
        });
        assert!(
            carried,
            "tool-step request must carry the saved continuation"
        );
        drop(model);
        Arc::try_unwrap(session)
            .ok()
            .expect("sole session owner")
            .shutdown()
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn selection_changed_mid_turn_applies_to_the_next_step_only() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MemStore::default());
        let session = Arc::new(session::start(store.clone(), observe()));
        let high = EffortChoice::Level(EffortLevel::High);

        let model = Arc::new(ScriptedModel {
            replies: Mutex::new(VecDeque::from([
                reply(
                    "",
                    vec![Call {
                        id: "c1".into(),
                        name: "missing_tool".into(),
                        args: "{}".into(),
                    }],
                ),
                reply("done", vec![]),
            ])),
            seen: Mutex::new(Vec::new()),
            session: Arc::clone(&session),
            change_to: high,
        });
        let prepare = super::support::local_prepare(
            "fake",
            Limits {
                window: 100_000,
                reserve: 100,
                framing: 0,
            },
        );
        let tools: Arc<dyn Tools> = Arc::new(NativeTools::new(dir.path().to_path_buf()));

        let (_turn, pos, handle) = session.submit("hello".into()).await.unwrap();
        agent_loop::run(handle, pos, model.clone(), tools, prepare)
            .await
            .unwrap();

        let seen = model.seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 2, "one tool step then one answer step");
        assert_eq!(seen[0].effort.requested, EffortChoice::ProviderDefault);
        assert_eq!(seen[1].effort.requested, high);
        for request in &seen {
            assert!(
                !request
                    .input
                    .iter()
                    .any(|message| matches!(message, Message::Conversation(Entry::Extension(_))))
            );
        }
        let state = session.effort_state().await.unwrap();
        assert_eq!(state.selected, high);
        assert_eq!(state.active, None);
    }
}

/// Headless scenarios over a real persistent host with a scripted model and
/// a fake provider catalog. No provider or network is contacted.
mod headless {
    use std::{
        collections::{HashMap, VecDeque},
        path::{Path, PathBuf},
        sync::{Arc, Mutex},
        time::Duration,
    };

    use mote::clients::local::{LocalClient, LocalConfig, PreparedRoute, ProviderActions};
    use mote::clients::port::provider::ProviderActionReply;
    use mote::contracts::{
        CancelToken, EFFORT_OWNER, EffortState, Fault, InvokeOutcome, Limits, Model, ModelAddress,
        ModelError, ModelResolver, Observe, Pending, Preview, Reply, Request, ResultOf, Stop,
    };
    use mote::providers::EffortRoute;
    use mote::providers::catalog::management::{ModelEntry, ModelKey};
    use mote::providers::effort::{EffortChoice, EffortLevel, NativeEffort};
    use tempfile::TempDir;

    const API: &str = "api-key";
    const GO: &str = "opencode-go";
    const UNKNOWN: &str = "scripted";

    fn level(level: EffortLevel) -> EffortChoice {
        EffortChoice::Level(level)
    }

    fn key(connection: &str, model: &str) -> ModelKey {
        ModelKey::new(connection, None, model)
    }

    fn limits() -> Limits {
        Limits {
            window: 100_000,
            reserve: 1_000,
            framing: 100,
        }
    }

    fn text(answer: &str) -> Reply {
        Reply {
            thinking: String::new(),
            sources: Vec::new(),
            effort: None,
            replay: None,
            text: answer.into(),
            calls: Vec::new(),
            usage: None,
            metadata: None,
        }
    }

    /// Scripted model: each attempt records its request and pops one reply.
    /// An empty script fails the attempt instead of falling back.
    struct Script {
        replies: Mutex<VecDeque<Reply>>,
        requests: Mutex<Vec<Arc<Request>>>,
    }

    impl Script {
        fn new(replies: Vec<Reply>) -> Arc<Script> {
            Arc::new(Script {
                replies: Mutex::new(replies.into()),
                requests: Mutex::new(Vec::new()),
            })
        }

        fn efforts(&self) -> Vec<EffortChoice> {
            self.requests
                .lock()
                .unwrap()
                .iter()
                .map(|request| request.effort.requested)
                .collect()
        }
    }

    impl Model for Script {
        fn attempt(
            &self,
            request: Arc<Request>,
            _cancel: CancelToken,
            _emit: Arc<dyn Fn(Preview) + Send + Sync>,
        ) -> Pending<'_, Result<Reply, ModelError>> {
            self.requests.lock().unwrap().push(request);
            let next = self.replies.lock().unwrap().pop_front();
            Box::pin(async move {
                match next {
                    Some(reply) => Ok(reply),
                    None => Err(Stop::Failed.into()),
                }
            })
        }
    }

    struct Address(ModelAddress);

    impl ModelResolver for Address {
        fn resolve(&self, _alias: Option<&str>) -> ResultOf<ModelAddress> {
            Ok(self.0.clone())
        }
    }

    fn provider_of(connection: &str) -> &'static str {
        match connection {
            API => "openai",
            GO => "opencode-go",
            _ => "unknown",
        }
    }

    /// Fake catalog and preference store behind the provider seam.
    struct Actions {
        entries: Vec<ModelEntry>,
        routes: HashMap<ModelKey, Arc<Script>>,
        default: Mutex<Option<ModelKey>>,
        global: Mutex<Option<EffortChoice>>,
        per_model: Mutex<HashMap<ModelKey, EffortChoice>>,
        /// How many of the next route preparations fail.
        refuse: Mutex<u32>,
    }

    impl Actions {
        fn new(routes: Vec<(ModelKey, Arc<Script>)>, default: &ModelKey) -> Arc<Actions> {
            let entries = routes
                .iter()
                .map(|(key, _)| ModelEntry {
                    key: key.clone(),
                    provider: provider_of(&key.connection).to_string(),
                    account_label: None,
                    available: true,
                })
                .collect();
            Arc::new(Actions {
                entries,
                routes: routes.into_iter().collect(),
                default: Mutex::new(Some(default.clone())),
                global: Mutex::new(None),
                per_model: Mutex::new(HashMap::new()),
                refuse: Mutex::new(0),
            })
        }
    }

    impl ProviderActions for Actions {
        fn list_models(&self, _refresh: bool) -> Pending<'_, ResultOf<Vec<ModelEntry>>> {
            let entries = self.entries.clone();
            Box::pin(async move { Ok(entries) })
        }

        fn default_model(&self) -> ResultOf<Option<ModelKey>> {
            Ok(self.default.lock().unwrap().clone())
        }

        fn preferred(&self) -> ResultOf<Vec<ModelKey>> {
            Ok(Vec::new())
        }

        fn save_default(&self, key: Option<&ModelKey>) -> ResultOf<()> {
            *self.default.lock().unwrap() = key.cloned();
            Ok(())
        }

        fn prepare_route(&self, key: &ModelKey) -> Pending<'_, ResultOf<PreparedRoute>> {
            let mut refuse = self.refuse.lock().unwrap();
            let model = self.routes.get(key).cloned().filter(|_| *refuse == 0);
            *refuse = refuse.saturating_sub(1);
            let key = key.clone();
            Box::pin(async move {
                let model = model.ok_or_else(|| Fault::Invalid(format!("no route {key:?}")))?;
                Ok(PreparedRoute {
                    effort: EffortRoute::for_connection(&key.connection),
                    model: model as Arc<dyn Model>,
                    resolver: Arc::new(Address(ModelAddress {
                        model: key.model.clone(),
                        connection: key.connection.clone(),
                    })) as Arc<dyn ModelResolver>,
                    limits: limits(),
                })
            })
        }

        fn effort_default(&self) -> ResultOf<Option<EffortChoice>> {
            Ok(*self.global.lock().unwrap())
        }

        fn model_effort(&self, key: &ModelKey) -> ResultOf<Option<EffortChoice>> {
            Ok(self.per_model.lock().unwrap().get(key).copied())
        }

        fn save_effort_default(&self, choice: Option<EffortChoice>) -> ResultOf<()> {
            *self.global.lock().unwrap() = choice;
            Ok(())
        }

        fn save_model_effort(&self, key: &ModelKey, choice: Option<EffortChoice>) -> ResultOf<()> {
            let mut map = self.per_model.lock().unwrap();
            match choice {
                Some(choice) => map.insert(key.clone(), choice),
                None => map.remove(key),
            };
            Ok(())
        }

        fn login(&self, _arguments: Vec<String>) -> Pending<'_, ResultOf<ProviderActionReply>> {
            Box::pin(async { Ok(ProviderActionReply::Message("unused".into())) })
        }

        fn submit_secret(&self, _secret: String) -> Pending<'_, ResultOf<ProviderActionReply>> {
            Box::pin(async { Ok(ProviderActionReply::Message("unused".into())) })
        }

        fn cancel_secret(&self) -> Pending<'_, ResultOf<()>> {
            Box::pin(async { Ok(()) })
        }

        fn logout(&self, _arguments: Vec<String>) -> Pending<'_, ResultOf<String>> {
            Box::pin(async { Ok(String::new()) })
        }
    }

    struct Env {
        _root: TempDir,
        work: PathBuf,
        store: PathBuf,
        init: Option<PathBuf>,
    }

    /// Temporary store and workspace. `jsonl` selects the JSONL store through
    /// an init file; otherwise the bundled default (SQLite) is used. `plugin`
    /// is one Lua file loaded through the init file.
    fn env(jsonl: bool, plugin: Option<(&str, &str)>) -> Env {
        let root = TempDir::new().unwrap();
        let work = root.path().join("work");
        let store = root.path().join("store");
        std::fs::create_dir_all(&work).unwrap();
        let plugins = root.path().join("plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        let mut entries = Vec::new();
        if let Some((name, source)) = plugin {
            std::fs::write(plugins.join(name), source).unwrap();
            entries.push(format!("'./{name}'"));
        }
        if jsonl {
            entries.push("{name='bundled.store',opts={backend='jsonl'}}".to_string());
        }
        let init = if entries.is_empty() {
            None
        } else {
            let path = plugins.join("init.lua");
            std::fs::write(&path, format!("return {{ {} }}", entries.join(", "))).unwrap();
            Some(path)
        };
        Env {
            _root: root,
            work,
            store,
            init,
        }
    }

    fn open(
        env: &Env,
        actions: &Arc<Actions>,
        default: &ModelKey,
        model: Arc<Script>,
    ) -> LocalClient {
        let observe: Observe = Arc::new(|_, _| {});
        LocalClient::new(LocalConfig {
            init: env.init.clone(),
            home: None,
            store_root: env.store.clone(),
            directory: env.work.clone(),
            route: Some(PreparedRoute {
                effort: EffortRoute::for_connection(&default.connection),
                model: model as Arc<dyn Model>,
                resolver: Arc::new(Address(ModelAddress {
                    model: default.model.clone(),
                    connection: default.connection.clone(),
                })),
                limits: limits(),
            }),
            model_alias: None,
            observe,
        })
        .with_provider_actions(actions.clone() as Arc<dyn ProviderActions>)
    }

    /// Wait until no selection is pending and return the confirmed state.
    async fn settle(hl: &LocalClient) -> EffortState {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let state = hl.effort_status().await.unwrap().state;
                if state.pending.is_none() {
                    return state;
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await
        .expect("selection confirmed")
    }

    /// Effort records in a JSONL session file (the SQLite store is checked
    /// through confirmed positions and resumed state instead).
    fn effort_record_count(store: &Path, file: &str) -> usize {
        let path = store.join(file);
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("cannot read {}: {err}", path.display()));
        text.lines()
            .filter(|line| line.contains(EFFORT_OWNER))
            .count()
    }

    fn medium() -> EffortChoice {
        level(EffortLevel::Medium)
    }

    fn high() -> EffortChoice {
        level(EffortLevel::High)
    }

    fn low() -> EffortChoice {
        level(EffortLevel::Low)
    }

    fn xhigh() -> EffortChoice {
        level(EffortLevel::XHigh)
    }

    #[tokio::test]
    async fn cycle_wraps_from_the_pending_selection_and_refusals_change_nothing() {
        let env = env(false, None);
        let api = key(API, "gpt-5.2");
        let other = key(UNKNOWN, "plain");
        let script = Script::new(Vec::new());
        let actions = Actions::new(
            vec![
                (api.clone(), script.clone()),
                (other.clone(), Script::new(Vec::new())),
            ],
            &api,
        );
        let hl = open(&env, &actions, &api, script.clone());
        hl.create("s1").await.unwrap();
        assert_eq!(
            settle(&hl).await.selected,
            medium(),
            "application default on a levels route"
        );

        // Two quick presses: the second steps from the first choice whether or
        // not its save has confirmed yet, so two steps land on xhigh.
        hl.cycle_effort().await.unwrap();
        hl.cycle_effort().await.unwrap();
        assert_eq!(settle(&hl).await.selected, xhigh());

        // Wrap through the supported levels (off is a step, provider default is not).
        for expected in [level(EffortLevel::Off), low(), medium(), high(), xhigh()] {
            hl.cycle_effort().await.unwrap();
            assert_eq!(settle(&hl).await.selected, expected);
        }

        // An unsupported explicit level is refused before any record.
        let before = hl.confirmed_through();
        assert!(hl.set_effort(level(EffortLevel::Max)).await.is_err());
        let refusal = format!(
            "{:?}",
            hl.effort_command(vec!["max".into()]).await.unwrap_err()
        );
        assert!(refusal.contains("not available"), "{refusal}");
        assert_eq!(hl.confirmed_through(), before, "refusals append nothing");
        assert_eq!(settle(&hl).await.selected, xhigh());

        // Unknown route: no cycle, explicit levels refused, provider default still allowed.
        hl.provider_select(other.clone(), false).await.unwrap();
        assert!(hl.cycle_effort().await.is_err());
        assert!(hl.effort_command(vec!["high".into()]).await.is_err());
        let reply = hl.effort_command(vec!["default".into()]).await.unwrap();
        assert!(reply.contains("saving"), "{reply}");
        hl.shutdown().await;
    }

    #[tokio::test]
    async fn idle_model_switch_normalizes_visibly_and_prefers_the_target_preference() {
        let env = env(false, None);
        let a = key(API, "gpt-5.2");
        let b = key(GO, "deepseek-v4.1-flash");
        let actions = Actions::new(
            vec![
                (a.clone(), Script::new(Vec::new())),
                (b.clone(), Script::new(Vec::new())),
            ],
            &a,
        );
        let hl = open(&env, &actions, &a, Script::new(Vec::new()));
        hl.create("s1").await.unwrap();
        hl.set_effort(medium()).await.unwrap();
        assert_eq!(settle(&hl).await.selected, medium());

        // medium is not on the target's list (off, low, high, max): the
        // selection is retained and shown as high, with the adjustment.
        hl.provider_select(b.clone(), false).await.unwrap();
        assert_eq!(hl.active_model_key(), Some(b.clone()));
        let status = hl.effort_status().await.unwrap();
        assert_eq!(status.state.selected, medium());
        assert_eq!(status.next.requested, medium());
        assert_eq!(status.next.effective, Some(EffortLevel::High));
        assert!(status.next.adjustment.is_some());

        // A saved target preference is applied on switch.
        hl.save_model_effort(level(EffortLevel::Max)).unwrap();
        hl.provider_select(a.clone(), false).await.unwrap();
        assert_eq!(
            settle(&hl).await.selected,
            medium(),
            "no preference for the source model"
        );
        hl.provider_select(b.clone(), false).await.unwrap();
        assert_eq!(settle(&hl).await.selected, level(EffortLevel::Max));
        assert_eq!(hl.effort_status().await.unwrap().next.adjustment, None);
        hl.shutdown().await;
    }

    async fn resume_and_fork_follow_the_selection_record(jsonl: bool) {
        let env = env(jsonl, None);
        let api = key(API, "gpt-5.2");
        let script = Script::new(vec![text("one"), text("two"), text("legacy")]);
        let actions = Actions::new(vec![(api.clone(), script.clone())], &api);

        let hl = open(&env, &actions, &api, script.clone());
        hl.create("s1").await.unwrap();
        hl.set_effort(low()).await.unwrap();
        hl.turn("first".into()).await.unwrap();
        let before_second = hl.confirmed_through();
        hl.set_effort(high()).await.unwrap();
        hl.turn("second".into()).await.unwrap();
        let after_second = hl.confirmed_through();
        hl.shutdown().await;

        // Resume restores the latest confirmed record.
        let reopened = open(&env, &actions, &api, script.clone());
        reopened.resume("s1").await.unwrap();
        assert_eq!(settle(&reopened).await.selected, high());
        // Fork before the second selection restores the earlier one.
        reopened.fork(before_second, None).await.unwrap();
        assert_eq!(settle(&reopened).await.selected, low());
        reopened.shutdown().await;

        // Fork after the second selection keeps it.
        let forked_after = open(&env, &actions, &api, script.clone());
        forked_after.resume("s1").await.unwrap();
        forked_after.fork(after_second, None).await.unwrap();
        assert_eq!(settle(&forked_after).await.selected, high());
        forked_after.shutdown().await;

        // Legacy absence: a session with no selection record restores the default.
        let legacy = open(&env, &actions, &api, script.clone());
        legacy.create("legacy").await.unwrap();
        legacy.turn("plain".into()).await.unwrap();
        legacy.shutdown().await;
        let again = open(&env, &actions, &api, script.clone());
        again.resume("legacy").await.unwrap();
        assert_eq!(settle(&again).await.selected, medium());
        again.shutdown().await;

        assert_eq!(script.efforts(), vec![low(), high(), medium()]);
    }

    /// Going back in history keeps the model and effort in use, not those the
    /// history had there, and records them before the first prompt.
    async fn rewind_keeps_the_model_and_effort_in_use(jsonl: bool) {
        let env = env(jsonl, None);
        let a = key(API, "gpt-5.2");
        let b = key(GO, "deepseek-v4.1-flash");
        let before = Script::new(vec![text("one"), text("two")]);
        let after = Script::new(vec![text("again"), text("resumed")]);
        let actions = Actions::new(
            vec![(a.clone(), before.clone()), (b.clone(), after.clone())],
            &a,
        );
        let high = level(EffortLevel::High);

        let hl = open(&env, &actions, &a, before.clone());
        hl.create("s1").await.unwrap();
        hl.set_effort(low()).await.unwrap();
        hl.turn("first".into()).await.unwrap();
        hl.turn("second".into()).await.unwrap();
        hl.provider_select(b.clone(), false).await.unwrap();
        hl.set_effort(high).await.unwrap();
        let confirmed = hl.confirmed_through();
        let second = hl.rewind_targets().await.unwrap()[1].prompt;

        // A route that cannot be prepared leaves the session as it was.
        *actions.refuse.lock().unwrap() = 1;
        hl.rewind(second).await.unwrap_err();
        assert_eq!(hl.session_id().as_deref(), Some("s1"));
        assert_eq!(hl.confirmed_through(), confirmed);
        assert_eq!(hl.active_model_key(), Some(b.clone()));

        assert_eq!(hl.rewind(second).await.unwrap().draft, "second");
        let fork = hl.session_id().unwrap();
        assert_eq!(hl.active_model_key(), Some(b.clone()));
        assert_eq!(settle(&hl).await.selected, high);
        hl.reload().await.unwrap();
        assert_eq!(hl.active_model_key(), Some(b.clone()));
        assert_eq!(settle(&hl).await.selected, high);

        hl.turn("second, again".into()).await.unwrap();
        assert_eq!(after.efforts(), vec![high]);
        hl.shutdown().await;

        let resumed = open(&env, &actions, &a, before.clone());
        resumed.resume(&fork).await.unwrap();
        assert_eq!(resumed.active_model_key(), Some(b.clone()));
        assert_eq!(settle(&resumed).await.selected, high);
        resumed.resume("s1").await.unwrap();
        assert_eq!(resumed.confirmed_through(), confirmed);
        resumed.shutdown().await;
        assert_eq!(before.efforts(), vec![low(), low()]);
    }

    #[tokio::test]
    async fn rewind_keeps_the_choices_on_sqlite() {
        rewind_keeps_the_model_and_effort_in_use(false).await;
    }

    #[tokio::test]
    async fn rewind_keeps_the_choices_on_jsonl() {
        rewind_keeps_the_model_and_effort_in_use(true).await;
    }

    #[tokio::test]
    async fn resume_and_fork_follow_the_record_on_sqlite() {
        resume_and_fork_follow_the_selection_record(false).await;
    }

    #[tokio::test]
    async fn resume_and_fork_follow_the_record_on_jsonl() {
        resume_and_fork_follow_the_selection_record(true).await;
    }

    /// `--effort` is in no history, so going into the same session again has to
    /// bring it along.
    #[tokio::test]
    async fn a_turn_sends_the_selected_level() {
        let env = env(false, None);
        let api = key(API, "gpt-5.2");
        let script = Script::new(vec![text("hi")]);
        let actions = Actions::new(vec![(api.clone(), script.clone())], &api);
        let hl = open(&env, &actions, &api, script.clone());
        hl.create("s1").await.unwrap();
        hl.set_effort(high()).await.unwrap();
        hl.turn("hi".into()).await.unwrap();
        let sent = script.requests.lock().unwrap()[0].effort.clone();
        assert_eq!(sent.effective, Some(EffortLevel::High));
        assert_eq!(sent.native, NativeEffort::Level(EffortLevel::High));
        hl.shutdown().await;
    }

    async fn reload_keeps_a_launch_effort(saved: bool) {
        let env = env(false, None);
        let api = key(API, "gpt-5.2");
        let script = Script::new(vec![text("hi")]);
        let actions = Actions::new(vec![(api.clone(), script.clone())], &api);

        let hl = open(&env, &actions, &api, script.clone());
        hl.set_launch_effort(high()).unwrap();
        if saved {
            hl.create("s1").await.unwrap();
        } else {
            hl.start().await.unwrap();
        }
        hl.reload().await.unwrap();
        assert_eq!(settle(&hl).await.selected, high());
        hl.turn("hi".into()).await.unwrap();
        assert_eq!(script.efforts(), vec![high()]);
        hl.shutdown().await;
    }

    #[tokio::test]
    async fn reload_keeps_a_launch_effort_in_a_saved_session() {
        reload_keeps_a_launch_effort(true).await;
    }

    #[tokio::test]
    async fn reload_keeps_a_launch_effort_in_an_unsaved_session() {
        reload_keeps_a_launch_effort(false).await;
    }

    #[tokio::test]
    async fn reload_keeps_an_effort_that_is_still_being_saved() {
        let env = env(false, None);
        let api = key(API, "gpt-5.2");
        let script = Script::new(Vec::new());
        let actions = Actions::new(vec![(api.clone(), script.clone())], &api);

        let hl = open(&env, &actions, &api, script.clone());
        hl.create("s1").await.unwrap();
        // Accepted, and not confirmed yet.
        hl.request_effort(high()).await.unwrap();
        hl.reload().await.unwrap();
        assert_eq!(settle(&hl).await.selected, high());
        hl.shutdown().await;
    }

    #[tokio::test]
    async fn a_failed_resume_comes_back_with_the_launch_effort() {
        let env = env(true, None);
        let api = key(API, "gpt-5.2");
        let script = Script::new(Vec::new());
        let actions = Actions::new(vec![(api.clone(), script.clone())], &api);

        // A session that is listed, and fails once it is being opened.
        let broken = open(&env, &actions, &api, script.clone());
        broken.create("broken").await.unwrap();
        broken.set_effort(low()).await.unwrap();
        broken.shutdown().await;
        let file = env.store.join("broken.jsonl");
        let records = std::fs::read_to_string(&file).unwrap();
        let damaged = records.replace(r#""requested":"low""#, r#""requested":"lot""#);
        assert_ne!(damaged, records);
        std::fs::write(&file, damaged).unwrap();

        let hl = open(&env, &actions, &api, script.clone());
        hl.set_launch_effort(high()).unwrap();
        hl.create("s1").await.unwrap();
        let fault = hl.switch_session("broken").await.unwrap_err();
        assert!(format!("{fault:?}").contains("effort"), "{fault:?}");
        assert_eq!(hl.session_id().as_deref(), Some("s1"));
        assert_eq!(settle(&hl).await.selected, high());
        hl.shutdown().await;
    }

    #[tokio::test]
    async fn a_failed_rewind_comes_back_with_the_launch_effort() {
        let env = env(false, None);
        let api = key(API, "gpt-5.2");
        let script = Script::new(vec![text("one")]);
        let actions = Actions::new(vec![(api.clone(), script.clone())], &api);

        let hl = open(&env, &actions, &api, script.clone());
        hl.set_launch_effort(high()).unwrap();
        hl.create("s1").await.unwrap();
        hl.turn("first".into()).await.unwrap();
        let first = hl.rewind_targets().await.unwrap()[0].prompt;
        *actions.refuse.lock().unwrap() = 1;
        hl.rewind(first).await.unwrap_err();
        assert_eq!(hl.session_id().as_deref(), Some("s1"));
        assert_eq!(settle(&hl).await.selected, high());
        hl.shutdown().await;
    }

    #[tokio::test]
    async fn launch_override_applies_once_and_leaves_no_record() {
        let env = env(true, None);
        let api = key(API, "gpt-5.2");
        let script = Script::new(vec![text("hi")]);
        let actions = Actions::new(vec![(api.clone(), script.clone())], &api);

        let hl = open(&env, &actions, &api, script.clone());
        hl.set_launch_effort(high()).unwrap();
        hl.create("s1").await.unwrap();
        assert_eq!(settle(&hl).await.selected, high());
        hl.turn("hi".into()).await.unwrap();
        hl.shutdown().await;
        assert_eq!(script.efforts(), vec![high()]);
        assert_eq!(
            effort_record_count(&env.store, "s1.jsonl"),
            0,
            "launch override writes no record"
        );
        // Positive control: an explicit selection in another session is recorded in the same file.
        let control = open(&env, &actions, &api, script.clone());
        control.create("control").await.unwrap();
        control.set_effort(low()).await.unwrap();
        control.shutdown().await;
        assert!(effort_record_count(&env.store, "control.jsonl") >= 1);

        // Without the launch flag, the reopened session falls back to the default.
        let reopened = open(&env, &actions, &api, script.clone());
        reopened.resume("s1").await.unwrap();
        assert_eq!(settle(&reopened).await.selected, medium());
        reopened.shutdown().await;
    }

    #[tokio::test]
    async fn saved_defaults_are_explicit_precede_correctly_and_never_rewrite_history() {
        let env = env(false, None);
        let api = key(API, "gpt-5.2");
        let script = Script::new(Vec::new());
        let actions = Actions::new(vec![(api.clone(), script.clone())], &api);

        // Saving the global default leaves the current selection alone.
        let hl = open(&env, &actions, &api, script.clone());
        hl.create("s1").await.unwrap();
        hl.save_effort_default(high()).unwrap();
        assert_eq!(settle(&hl).await.selected, medium());

        // A new session takes the global default; its choice is recorded.
        hl.create("s2").await.unwrap();
        assert_eq!(settle(&hl).await.selected, high());
        hl.set_effort(xhigh()).await.unwrap();

        // The exact-model preference beats the global default for new sessions.
        hl.save_model_effort(low()).unwrap();
        hl.create("s3").await.unwrap();
        assert_eq!(settle(&hl).await.selected, low());

        // The recorded selection in s2 beats the model preference and the global default.
        hl.resume("s2").await.unwrap();
        assert_eq!(settle(&hl).await.selected, xhigh());
        hl.shutdown().await;

        let reopened = open(&env, &actions, &api, script.clone());
        reopened.resume("s2").await.unwrap();
        assert_eq!(settle(&reopened).await.selected, xhigh());

        // An explicit launch override beats the preferences without rewriting them.
        reopened.set_launch_effort(level(EffortLevel::Off)).unwrap();
        reopened.create("s4").await.unwrap();
        assert_eq!(settle(&reopened).await.selected, level(EffortLevel::Off));
        reopened.shutdown().await;
        assert_eq!(*actions.global.lock().unwrap(), Some(high()));
    }

    #[tokio::test]
    async fn direct_call_override_leaves_the_session_selection_unchanged() {
        let plugin = r#"return { setup = function()
    mote.commands.register("probe", function(_call)
        local rep = mote.model.request({ effort = "low", input = {
            { kind = "instruction", text = "probe" },
        } })
        return rep.text
    end, { description = "direct probe" })
end }"#;
        let env = env(false, Some(("probe.lua", plugin)));
        let api = key(API, "gpt-5.2");
        let script = Script::new(vec![text("probe answer"), text("after")]);
        let actions = Actions::new(vec![(api.clone(), script.clone())], &api);
        let hl = open(&env, &actions, &api, script.clone());
        hl.create("s1").await.unwrap();
        hl.set_effort(high()).await.unwrap();
        let before = hl.confirmed_through();

        assert_eq!(
            hl.invoke_command("probe", vec![]).await.unwrap(),
            InvokeOutcome::Handled
        );
        assert_eq!(
            script.efforts(),
            vec![low()],
            "the direct call used its own level"
        );
        let state = hl.effort_status().await.unwrap().state;
        assert_eq!(state.selected, high());
        assert_eq!(state.pending, None);
        assert_eq!(
            hl.confirmed_through(),
            before,
            "a direct call appends no selection"
        );

        // The next turn still uses the session selection.
        hl.turn("after".into()).await.unwrap();
        assert_eq!(script.efforts().last(), Some(&high()));
        hl.shutdown().await;
    }

    /// Shift+Tab pressed in a burst through the real loop. Each press restarts
    /// the 400 ms settle timer on the injected clock, so the burst posts one
    /// notice, with the level it settled on, and no rate-limit warning.
    #[tokio::test]
    async fn shift_tab_burst_posts_one_settled_notice() {
        use mote::clients::tui::{
            CaptureSink, Clock, InputEvent, LoopConfig, ManualClock, SharedQueueInput, WriteKind,
            composer::KeyStroke, run_terminal_with_theme, theme::ColorCapability,
        };
        let env = env(false, None);
        let api = key(API, "gpt-5.2");
        let script = Script::new(Vec::new());
        let actions = Actions::new(vec![(api.clone(), script.clone())], &api);
        let hl = Arc::new(open(&env, &actions, &api, script.clone()));
        hl.create("s1").await.unwrap();
        assert_eq!(settle(&hl).await.selected, medium());

        let clock = Arc::new(ManualClock::new());
        let clock_dyn: Arc<dyn Clock> = clock.clone();
        let sink = CaptureSink::new(clock_dyn.clone());
        let trace = sink.trace_handle();
        let input = SharedQueueInput::new();
        let handle = tokio::spawn(run_terminal_with_theme(
            hl.clone(),
            input.clone(),
            sink,
            clock_dyn,
            LoopConfig {
                width: 80,
                height: 24,
                tick_interval: Duration::from_millis(1),
            },
            None,
            ColorCapability::TrueColor,
        ));
        for _ in 0..3 {
            input.push(InputEvent::Key(KeyStroke::new("shift+tab")));
        }
        // Three steps from medium: high, xhigh, off.
        tokio::time::timeout(Duration::from_secs(5), async {
            while settle(&hl).await.selected != level(EffortLevel::Off) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("burst applied");
        // The burst is still settling: nothing is posted before the timer.
        clock.advance(Duration::from_millis(100));
        tokio::task::yield_now().await;
        clock.advance(Duration::from_millis(400));
        let posted = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let seen = trace.lock().unwrap().iter().any(|entry| {
                    entry.kind == WriteKind::Committed
                        && entry.lines.iter().any(|line| line.contains("effort"))
                });
                if seen {
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
        .await;
        assert!(posted.is_ok(), "the settled notice is posted");

        tokio::time::timeout(Duration::from_secs(5), async {
            while !handle.is_finished() {
                input.push(InputEvent::InterruptKey);
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("loop stopped");
        handle.await.unwrap().unwrap();
        let rows: Vec<String> = trace
            .lock()
            .unwrap()
            .iter()
            .filter(|entry| entry.kind == WriteKind::Committed)
            .flat_map(|entry| entry.lines.clone())
            .collect();
        let notices: Vec<&String> = rows.iter().filter(|row| row.contains("effort")).collect();
        assert_eq!(notices.len(), 1, "one settled notice: {rows:?}");
        assert!(
            notices[0].contains("off"),
            "settles on the final level: {notices:?}"
        );
        assert!(
            !rows.iter().any(|row| row.contains("rate")),
            "no rate-limit warning: {rows:?}"
        );
        hl.shutdown().await;
    }

    /// `/effort <level>` in the real loop posts one notice and no second one
    /// from the Shift+Tab settle timer.
    #[tokio::test]
    async fn effort_command_posts_exactly_one_notice() {
        use mote::clients::tui::{
            CaptureSink, Clock, InputEvent, LoopConfig, ManualClock, SharedQueueInput, WriteKind,
            run_terminal_with_theme, theme::ColorCapability,
        };
        let env = env(false, None);
        let api = key(API, "gpt-5.2");
        let script = Script::new(Vec::new());
        let actions = Actions::new(vec![(api.clone(), script.clone())], &api);
        let hl = Arc::new(open(&env, &actions, &api, script.clone()));
        hl.create("s1").await.unwrap();
        assert_eq!(settle(&hl).await.selected, medium());

        let clock = Arc::new(ManualClock::new());
        let clock_dyn: Arc<dyn Clock> = clock.clone();
        let sink = CaptureSink::new(clock_dyn.clone());
        let trace = sink.trace_handle();
        let input = SharedQueueInput::new();
        let handle = tokio::spawn(run_terminal_with_theme(
            hl.clone(),
            input.clone(),
            sink,
            clock_dyn,
            LoopConfig {
                width: 80,
                height: 24,
                tick_interval: Duration::from_millis(1),
            },
            None,
            ColorCapability::TrueColor,
        ));
        for c in "/effort high".chars() {
            input.push(InputEvent::Char(c));
        }
        input.push(InputEvent::Enter);
        let committed = || -> Vec<String> {
            trace
                .lock()
                .unwrap()
                .iter()
                .filter(|entry| entry.kind == WriteKind::Committed)
                .flat_map(|entry| entry.lines.clone())
                .collect()
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            while !committed().iter().any(|row| row.contains("effort")) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the notice is posted");
        assert_eq!(settle(&hl).await.selected, high());
        // Past any settle delay, a second notice would have been posted.
        for _ in 0..20 {
            clock.advance(Duration::from_millis(100));
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        tokio::time::timeout(Duration::from_secs(5), async {
            while !handle.is_finished() {
                input.push(InputEvent::InterruptKey);
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("loop stopped");
        handle.await.unwrap().unwrap();
        let rows = committed();
        let notices: Vec<&String> = rows.iter().filter(|row| row.contains("effort")).collect();
        assert_eq!(notices.len(), 1, "exactly one notice: {rows:?}");
        assert!(notices[0].contains("high"), "{notices:?}");
        hl.shutdown().await;
    }
}
