//! Focused 7C provider-management coverage: real keyboard/focus through
//! the terminal loop, shared catalog entries with duplicate model ids,
//! persisted selection, session resume, unavailable rows, refresh
//! reordering, busy rejection, and async login draft safety.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use mote::contracts::{Fault, Limits, Model, ModelResolver, Pending, ResultOf};
use mote::headless::{PersistentConfig, PersistentHeadless, PreparedRoute, ProviderActions};
use mote::providers::catalog::management::{ModelEntry, ModelKey};
use mote::terminal::frontend::composer::KeyStroke;
use mote::terminal::{
    CaptureSink, Clock, InputEvent, ManualClock, ProviderActionReply, SharedQueueInput, TraceEntry,
    WriteKind, run_terminal,
};
use tokio::sync::watch;

use super::{Fixture, Gate, QueueModel, Resolver, turn_ok, within};

fn key(connection: &str, account: Option<&str>, model: &str) -> ModelKey {
    ModelKey::new(connection, account.map(str::to_string), model)
}

fn entry(
    connection: &str,
    account: Option<&str>,
    label: Option<&str>,
    model: &str,
    available: bool,
) -> ModelEntry {
    ModelEntry {
        key: key(connection, account, model),
        provider: "openai".to_string(),
        account_label: label.map(str::to_string),
        available,
    }
}

struct ActionState {
    entries: Vec<ModelEntry>,
    default: Option<ModelKey>,
    preferred: Vec<ModelKey>,
    saved_defaults: Vec<Option<ModelKey>>,
    persisted: Vec<(String, ModelKey)>,
    prepare_calls: Vec<ModelKey>,
}

struct ScriptedActions {
    state: Arc<Mutex<ActionState>>,
    routes: Mutex<HashMap<ModelKey, Arc<QueueModel>>>,
    limits: Limits,
    refresh_rx: watch::Receiver<bool>,
    refresh_tx: watch::Sender<bool>,
    hold_refresh: bool,
    refresh_completed: AtomicBool,
    login_plan: Mutex<Option<(watch::Receiver<bool>, Option<String>)>>,
    login_secret: Mutex<Option<String>>,
    login_started: AtomicBool,
    secret_received: Mutex<Option<String>>,
}

impl ScriptedActions {
    fn new(
        entries: Vec<ModelEntry>,
        routes: Vec<(ModelKey, Arc<QueueModel>)>,
        default: Option<ModelKey>,
    ) -> Arc<ScriptedActions> {
        let (refresh_tx, refresh_rx) = watch::channel(false);
        Arc::new(ScriptedActions {
            state: Arc::new(Mutex::new(ActionState {
                entries,
                default,
                preferred: Vec::new(),
                saved_defaults: Vec::new(),
                persisted: Vec::new(),
                prepare_calls: Vec::new(),
            })),
            routes: Mutex::new(routes.into_iter().collect()),
            limits: Limits {
                window: 100_000,
                reserve: 1_000,
                framing: 100,
            },
            refresh_rx,
            refresh_tx,
            hold_refresh: false,
            refresh_completed: AtomicBool::new(false),
            login_plan: Mutex::new(None),
            login_secret: Mutex::new(None),
            login_started: AtomicBool::new(false),
            secret_received: Mutex::new(None),
        })
    }

    fn with_hold_refresh(
        entries: Vec<ModelEntry>,
        routes: Vec<(ModelKey, Arc<QueueModel>)>,
    ) -> Arc<ScriptedActions> {
        let (tx, rx) = watch::channel(false);
        Arc::new(ScriptedActions {
            state: Arc::new(Mutex::new(ActionState {
                entries,
                default: None,
                preferred: Vec::new(),
                saved_defaults: Vec::new(),
                persisted: Vec::new(),
                prepare_calls: Vec::new(),
            })),
            routes: Mutex::new(routes.into_iter().collect()),
            limits: Limits {
                window: 100_000,
                reserve: 1_000,
                framing: 100,
            },
            refresh_rx: rx,
            refresh_tx: tx,
            hold_refresh: true,
            refresh_completed: AtomicBool::new(false),
            login_plan: Mutex::new(None),
            login_secret: Mutex::new(None),
            login_started: AtomicBool::new(false),
            secret_received: Mutex::new(None),
        })
    }

    fn persisted(&self) -> Vec<(String, ModelKey)> {
        self.state.lock().unwrap().persisted.clone()
    }

    fn default_model(&self) -> Option<ModelKey> {
        self.state.lock().unwrap().default.clone()
    }

    fn saved_defaults(&self) -> Vec<Option<ModelKey>> {
        self.state.lock().unwrap().saved_defaults.clone()
    }

    fn set_preferred(&self, preferred: Vec<ModelKey>) {
        self.state.lock().unwrap().preferred = preferred;
    }

    fn prepare_calls(&self) -> Vec<ModelKey> {
        self.state.lock().unwrap().prepare_calls.clone()
    }

    fn reorder_and_release_refresh(&self, entries: Vec<ModelEntry>) {
        self.state.lock().unwrap().entries = entries;
        let _ = self.refresh_tx.send(true);
    }

    fn set_login_plan(&self, rx: watch::Receiver<bool>, failure: Option<String>) {
        *self.login_plan.lock().unwrap() = Some((rx, failure));
    }

    fn set_login_secret(&self, prompt: Option<String>) {
        *self.login_secret.lock().unwrap() = prompt;
    }

    fn login_started(&self) -> bool {
        self.login_started.load(Ordering::SeqCst)
    }

    fn secret_received(&self) -> Option<String> {
        self.secret_received.lock().unwrap().clone()
    }

    fn prepared_count(&self) -> usize {
        self.state.lock().unwrap().prepare_calls.len()
    }
}

impl ProviderActions for ScriptedActions {
    fn list_models(&self, refresh: bool) -> Pending<'_, ResultOf<Vec<ModelEntry>>> {
        let state = Arc::clone(&self.state);
        let mut rx = self.refresh_rx.clone();
        let hold = self.hold_refresh;
        let completed = &self.refresh_completed;
        Box::pin(async move {
            if refresh && hold {
                let _ = rx.wait_for(|open| *open).await;
                completed.store(true, Ordering::SeqCst);
            }
            Ok(state.lock().unwrap().entries.clone())
        })
    }

    fn default_model(&self) -> ResultOf<Option<ModelKey>> {
        Ok(self.state.lock().unwrap().default.clone())
    }

    fn preferred(&self) -> ResultOf<Vec<ModelKey>> {
        Ok(self.state.lock().unwrap().preferred.clone())
    }

    fn save_default(&self, key: Option<&ModelKey>) -> ResultOf<()> {
        let mut state = self.state.lock().unwrap();
        state.default = key.cloned();
        state.saved_defaults.push(key.cloned());
        Ok(())
    }

    fn prepare_route(&self, key: &ModelKey) -> Pending<'_, ResultOf<PreparedRoute>> {
        let state = Arc::clone(&self.state);
        let model = self.routes.lock().unwrap().get(key).cloned();
        let limits = self.limits.clone();
        let key = key.clone();
        Box::pin(async move {
            state.lock().unwrap().prepare_calls.push(key.clone());
            let model =
                model.ok_or_else(|| Fault::Invalid(format!("model route unavailable: {key:?}")))?;
            Ok(PreparedRoute {
                effort: Default::default(),
                model: model as Arc<dyn Model>,
                resolver: Arc::new(Resolver) as Arc<dyn ModelResolver>,
                limits,
            })
        })
    }

    fn selection_committed(&self, session_id: &str, key: &ModelKey) {
        let mut state = self.state.lock().unwrap();
        state.persisted.push((session_id.to_string(), key.clone()));
    }

    fn login(&self, _arguments: Vec<String>) -> Pending<'_, ResultOf<ProviderActionReply>> {
        self.login_started.store(true, Ordering::SeqCst);
        let plan = self.login_plan.lock().unwrap().take();
        let secret_prompt = self.login_secret.lock().unwrap().clone();
        Box::pin(async move {
            if let Some((mut rx, failure)) = plan {
                let _ = rx.wait_for(|open| *open).await;
                if let Some(message) = failure {
                    return Err(Fault::Invalid(message));
                }
            }
            if let Some(prompt) = secret_prompt {
                Ok(ProviderActionReply::Secret { prompt })
            } else {
                Ok(ProviderActionReply::Message("logged in".to_string()))
            }
        })
    }

    fn submit_secret(&self, secret: String) -> Pending<'_, ResultOf<ProviderActionReply>> {
        *self.secret_received.lock().unwrap() = Some(secret);
        Box::pin(async { Ok(ProviderActionReply::Message("signed in".to_string())) })
    }

    fn cancel_secret(&self) -> Pending<'_, ResultOf<()>> {
        Box::pin(async { Ok(()) })
    }

    fn logout(&self, _arguments: Vec<String>) -> Pending<'_, ResultOf<String>> {
        Box::pin(async { Ok("logged out".to_string()) })
    }
}

fn headless_with_actions(
    fx: &Fixture,
    launch: Arc<QueueModel>,
    actions: Arc<dyn ProviderActions>,
) -> Arc<PersistentHeadless> {
    headless_with_actions_init(fx, launch, actions, None)
}

fn headless_with_actions_init(
    fx: &Fixture,
    launch: Arc<QueueModel>,
    actions: Arc<dyn ProviderActions>,
    init: Option<std::path::PathBuf>,
) -> Arc<PersistentHeadless> {
    let observe: mote::contracts::Observe = Arc::new(|_, _| {});
    let headless = PersistentHeadless::new(PersistentConfig {
        init,
        home: Some(fx.home.clone()),
        store_root: fx.store_root.clone(),
        directory: fx.work.clone(),
        route: Some(PreparedRoute {
            effort: Default::default(),
            model: launch as Arc<dyn Model>,
            resolver: Arc::new(Resolver) as Arc<dyn ModelResolver>,
            limits: Limits {
                window: 100_000,
                reserve: 1_000,
                framing: 100,
            },
        }),
        model_alias: None,
        observe,
    })
    .with_provider_actions(actions);
    Arc::new(headless)
}

pub(super) fn prompt_events(text: &str) -> Vec<InputEvent> {
    let mut events: Vec<InputEvent> = text.chars().map(InputEvent::Char).collect();
    events.push(InputEvent::Enter);
    events
}

pub(super) fn typed_events(text: &str) -> Vec<InputEvent> {
    text.chars().map(InputEvent::Char).collect()
}

pub(super) fn loop_config() -> mote::terminal::LoopConfig {
    mote::terminal::LoopConfig {
        width: 100,
        height: 24,
        tick_interval: std::time::Duration::from_millis(1),
    }
}

pub(super) async fn wait_for<F: Fn() -> bool>(condition: F) {
    within(async move {
        while !condition() {
            tokio::task::yield_now().await;
        }
    })
    .await
}

fn latest_live_lines(trace: &Arc<Mutex<Vec<TraceEntry>>>) -> Vec<String> {
    trace
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|entry| entry.kind == WriteKind::Live)
        .map(|entry| entry.lines.clone())
        .unwrap_or_default()
}

/// Whether any committed or live row says `needle`. Notices are committed to
/// the transcript, so they are not in the live frame any more.
fn trace_contains_text(trace: &Arc<Mutex<Vec<TraceEntry>>>, needle: &str) -> bool {
    trace
        .lock()
        .unwrap()
        .iter()
        .any(|entry| entry.lines.iter().any(|line| line.contains(needle)))
}

pub(super) fn latest_live_contains(trace: &Arc<Mutex<Vec<TraceEntry>>>, needle: &str) -> bool {
    latest_live_lines(trace)
        .iter()
        .any(|line| line.contains(needle))
}

pub(super) fn trace_contains(trace: &Arc<Mutex<Vec<TraceEntry>>>, needle: &str) -> bool {
    trace
        .lock()
        .unwrap()
        .iter()
        .any(|entry| entry.lines.iter().any(|line| line.contains(needle)))
}

fn live_write_count(trace: &Arc<Mutex<Vec<TraceEntry>>>) -> usize {
    trace
        .lock()
        .unwrap()
        .iter()
        .filter(|entry| entry.kind == WriteKind::Live)
        .count()
}

pub(super) async fn finish_terminal(
    input: SharedQueueInput,
    handle: tokio::task::JoinHandle<ResultOf<()>>,
) -> ResultOf<()> {
    input.push(InputEvent::InterruptKey);
    let mut presses = 0usize;
    while !handle.is_finished() {
        tokio::task::yield_now().await;
        presses += 1;
        if presses.is_multiple_of(1_000) {
            input.push(InputEvent::InterruptKey);
        }
    }
    handle.await.expect("terminal task panicked")
}

pub(super) struct RunningTerminal {
    pub(super) input: SharedQueueInput,
    pub(super) trace: Arc<Mutex<Vec<TraceEntry>>>,
    pub(super) handle: tokio::task::JoinHandle<ResultOf<()>>,
}

pub(super) fn start_terminal(hl: &Arc<PersistentHeadless>) -> RunningTerminal {
    let clock: Arc<dyn Clock> = Arc::new(ManualClock::new());
    let sink = CaptureSink::new(clock.clone());
    let trace = sink.trace_handle();
    let input = SharedQueueInput::new();
    let handle = tokio::spawn(run_terminal(
        Arc::clone(hl),
        input.clone(),
        sink,
        clock,
        loop_config(),
    ));
    RunningTerminal {
        input,
        trace,
        handle,
    }
}

#[tokio::test]
async fn history_selection_restores_on_reload_and_fork_but_cli_override_wins() {
    let fx = Fixture::new();
    let a = QueueModel::new();
    let b = QueueModel::new();
    let default = key("api-key", None, "gpt-default");
    let selected = key("chatgpt", Some("acct-b"), "gpt-selected");
    let actions = ScriptedActions::new(
        vec![
            entry("api-key", None, None, "gpt-default", true),
            entry("chatgpt", Some("acct-b"), None, "gpt-selected", true),
        ],
        vec![(default.clone(), a.clone()), (selected.clone(), b.clone())],
        Some(default.clone()),
    );
    let no_model = QueueModel::new();
    let hl = headless_with_actions(
        &fx,
        no_model.clone(),
        actions.clone() as Arc<dyn ProviderActions>,
    );
    a.reply("default route", vec![]);
    within(hl.create("history-route")).await.unwrap();
    turn_ok(&hl, "seed").await;
    hl.provider_select(selected.clone(), false).await.unwrap();
    assert_eq!(hl.active_model_key(), Some(selected.clone()));
    assert_eq!(actions.default_model(), Some(default.clone()));

    within(hl.reload()).await.unwrap();
    assert_eq!(hl.active_model_key(), Some(selected.clone()));
    let through = hl.confirmed_through();
    within(hl.fork(through, None)).await.unwrap();
    assert_eq!(hl.active_model_key(), Some(selected.clone()));

    within(hl.shutdown()).await;
    let no_model = QueueModel::new();
    let base = headless_with_actions(&fx, no_model.clone(), actions as Arc<dyn ProviderActions>);
    let base = match Arc::try_unwrap(base) {
        Ok(headless) => headless,
        Err(_) => panic!("new headless should be uniquely owned"),
    };
    let explicit = Arc::new(base.with_explicit_launch_model(default.clone()));
    within(explicit.resume("history-route")).await.unwrap();
    assert_eq!(explicit.active_model_key(), Some(default));
    within(explicit.shutdown()).await;
}

/// A prompt goes to `model`, the route of `key`.
async fn answered_by(hl: &PersistentHeadless, model: &QueueModel, key: &ModelKey) {
    assert_eq!(hl.active_model_key().as_ref(), Some(key));
    model.reply("ok", vec![]);
    turn_ok(hl, "next").await;
}

async fn rewind_to_the_start(hl: &PersistentHeadless) {
    let first = within(hl.rewind_targets()).await.unwrap()[0].prompt;
    within(hl.rewind(first)).await.unwrap();
}

fn launched(hl: Arc<PersistentHeadless>, key: &ModelKey) -> Arc<PersistentHeadless> {
    let hl = Arc::into_inner(hl).expect("not shared yet");
    Arc::new(hl.with_explicit_launch_model(key.clone()))
}

#[tokio::test]
async fn the_launch_model_holds_until_a_model_is_picked() {
    let fx = Fixture::new();
    let [launch, picked, chosen, default, broken] = [
        "gpt-launch",
        "gpt-picked",
        "gpt-chosen",
        "gpt-default",
        "gpt-broken",
    ]
    .map(|id| key("api-key", None, id));
    let [a, b, c, d] = [(); 4].map(|()| QueueModel::new());
    // `gpt-broken` is listed, but its route cannot be prepared.
    let actions = ScriptedActions::new(
        [&launch, &picked, &chosen, &default, &broken]
            .map(|key| entry("api-key", None, None, &key.model, true))
            .into(),
        vec![
            (launch.clone(), Arc::clone(&a)),
            (picked.clone(), Arc::clone(&b)),
            (chosen.clone(), Arc::clone(&c)),
            (default.clone(), Arc::clone(&d)),
        ],
        Some(default.clone()),
    );
    let open = || headless_with_actions(&fx, Arc::clone(&a), Arc::clone(&actions) as _);

    // One session without a choice of its own, and one with.
    let hl = open();
    within(hl.create("plain")).await.unwrap();
    answered_by(&hl, &d, &default).await;
    within(hl.create("chosen")).await.unwrap();
    within(hl.provider_select(chosen.clone(), false))
        .await
        .unwrap();
    answered_by(&hl, &c, &chosen).await;
    within(hl.shutdown()).await;

    let hl = launched(open(), &launch);
    within(hl.create("main")).await.unwrap();
    answered_by(&hl, &a, &launch).await;
    within(hl.reload()).await.unwrap();
    answered_by(&hl, &a, &launch).await;
    rewind_to_the_start(&hl).await;
    answered_by(&hl, &a, &launch).await;
    within(hl.new_session(None)).await.unwrap();
    answered_by(&hl, &a, &launch).await;
    for id in ["chosen", "plain", "main"] {
        within(hl.switch_session(id)).await.unwrap();
        answered_by(&hl, &a, &launch).await;
    }

    let unlisted = key("api-key", None, "gpt-unlisted");
    for refused in [&broken, &unlisted] {
        within(hl.provider_select(refused.clone(), false))
            .await
            .unwrap_err();
    }
    within(hl.reload()).await.unwrap();
    answered_by(&hl, &a, &launch).await;
    within(hl.new_session(None)).await.unwrap();
    answered_by(&hl, &a, &launch).await;

    within(hl.switch_session("main")).await.unwrap();
    within(hl.provider_select(picked.clone(), false))
        .await
        .unwrap();
    answered_by(&hl, &b, &picked).await;
    within(hl.reload()).await.unwrap();
    answered_by(&hl, &b, &picked).await;
    // Before the first prompt the history has no choice: it is carried over.
    rewind_to_the_start(&hl).await;
    answered_by(&hl, &b, &picked).await;
    within(hl.new_session(None)).await.unwrap();
    answered_by(&hl, &d, &default).await;
    within(hl.switch_session("chosen")).await.unwrap();
    answered_by(&hl, &c, &chosen).await;
    within(hl.switch_session("plain")).await.unwrap();
    answered_by(&hl, &d, &default).await;
    within(hl.switch_session("main")).await.unwrap();
    answered_by(&hl, &b, &picked).await;
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn picking_the_launch_model_is_a_pick_too() {
    let fx = Fixture::new();
    let [launch, default] = ["gpt-launch", "gpt-default"].map(|id| key("api-key", None, id));
    let [a, d] = [(); 2].map(|()| QueueModel::new());
    let actions = ScriptedActions::new(
        [&launch, &default]
            .map(|key| entry("api-key", None, None, &key.model, true))
            .into(),
        vec![
            (launch.clone(), Arc::clone(&a)),
            (default.clone(), Arc::clone(&d)),
        ],
        Some(default.clone()),
    );
    let hl = launched(
        headless_with_actions(&fx, Arc::clone(&a), actions as _),
        &launch,
    );
    within(hl.create("main")).await.unwrap();
    within(hl.provider_select(launch.clone(), false))
        .await
        .unwrap();
    answered_by(&hl, &a, &launch).await;
    within(hl.new_session(None)).await.unwrap();
    answered_by(&hl, &d, &default).await;
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn nothing_stands_in_for_a_picked_model() {
    let fx = Fixture::new();
    let [launch, picked] = ["gpt-launch", "gpt-picked"].map(|id| key("api-key", None, id));
    let [a, b] = [(); 2].map(|()| QueueModel::new());
    let actions = ScriptedActions::new(
        [&launch, &picked]
            .map(|key| entry("api-key", None, None, &key.model, true))
            .into(),
        vec![
            (launch.clone(), Arc::clone(&a)),
            (picked.clone(), Arc::clone(&b)),
        ],
        None,
    );
    let hl = launched(
        headless_with_actions(&fx, Arc::clone(&a), Arc::clone(&actions) as _),
        &launch,
    );
    within(hl.create("main")).await.unwrap();
    within(hl.provider_select(picked.clone(), false))
        .await
        .unwrap();
    answered_by(&hl, &b, &picked).await;

    // Without a saved default a new session has no model.
    within(hl.new_session(None)).await.unwrap();
    assert_eq!(hl.active_model_key(), None);
    let refused = within(hl.turn("new".into())).await;
    assert!(matches!(refused, Err(Fault::NoModel(_))), "{refused:?}");

    within(hl.switch_session("main")).await.unwrap();
    actions.routes.lock().unwrap().remove(&picked);
    within(hl.reload()).await.unwrap();
    assert_eq!(hl.active_model_key(), None);
    let missing = hl.model_missing().unwrap();
    assert!(missing.contains("gpt-picked"), "{missing}");
    let refused = within(hl.turn("after reload".into())).await;
    assert!(matches!(refused, Err(Fault::NoModel(_))), "{refused:?}");
    within(hl.shutdown()).await;
}

/// With either store, a session opens with the model given at launch, else the
/// one chosen in it, else the default, else none. Opening writes nothing, and a
/// choice that cannot be used changes nothing.
#[tokio::test]
async fn a_session_opens_with_the_first_model_choice_there_is_and_writes_none() {
    for store in ["sqlite", "jsonl"] {
        let fx = Fixture::new();
        let init = fx.write(
            "store-init.lua",
            &format!("return {{{{name='bundled.store',opts={{backend='{store}'}}}}}}\n"),
        );
        let [launch, chosen, default] =
            ["gpt-launch", "gpt-chosen", "gpt-default"].map(|id| key("api-key", None, id));
        let (first, unused) = (QueueModel::new(), QueueModel::new());
        let actions = |default: Option<&ModelKey>| {
            let routes = [&launch, &chosen].map(|key| (key.clone(), unused.clone()));
            let mut routes = Vec::from(routes);
            routes.extend(default.map(|key| (key.clone(), first.clone())));
            let entries = ["gpt-launch", "gpt-chosen", "gpt-default"]
                .map(|id| entry("api-key", None, None, id, true));
            ScriptedActions::new(entries.into(), routes, default.cloned())
        };
        let open = |actions: Arc<ScriptedActions>| {
            headless_with_actions_init(&fx, unused.clone(), actions, Some(init.clone()))
        };

        // Two sessions with history: one has a choice of its own.
        for (id, choose) in [("plain", false), ("choice", true)] {
            let hl = open(actions(Some(&default)));
            first.reply("hello", vec![]);
            within(hl.create(id)).await.unwrap();
            turn_ok(&hl, "seed").await;
            if choose {
                within(hl.provider_select(chosen.clone(), false))
                    .await
                    .unwrap();
                let saved = hl.confirmed_through();
                let missing = key("api-key", None, "gpt-missing");
                let refused = within(hl.provider_select(missing, false)).await;
                assert!(refused.is_err(), "{store}");
                assert_eq!(hl.active_model_key(), Some(chosen.clone()), "{store}");
                assert_eq!(hl.confirmed_through(), saved, "{store}");
            }
            within(hl.shutdown()).await;
        }

        for (id, at_launch, preset, expected) in [
            ("choice", Some(&launch), Some(&default), Some(&launch)),
            ("choice", None, Some(&default), Some(&chosen)),
            ("plain", None, Some(&default), Some(&default)),
            ("plain", None, None, None),
        ] {
            let mut positions = Vec::new();
            for _ in 0..2 {
                let hl = open(actions(preset));
                let hl = match at_launch {
                    Some(key) => Arc::new(
                        Arc::into_inner(hl)
                            .expect("not shared yet")
                            .with_explicit_launch_model(key.clone()),
                    ),
                    None => hl,
                };
                within(hl.resume(id)).await.unwrap();
                assert_eq!(hl.active_model_key().as_ref(), expected, "{store} {id}");
                positions.push(hl.confirmed_through());
                within(hl.shutdown()).await;
            }
            assert_eq!(positions[0], positions[1], "{store} {id} wrote on opening");
        }
    }
}

#[tokio::test]
async fn real_terminal_picker_filters_duplicate_ids_saves_default_and_resumes() {
    let fx = Fixture::new();
    let launch = QueueModel::new();
    let a = QueueModel::new();
    let b = QueueModel::new();
    let c = QueueModel::new();
    b.reply("from selected model", vec![]);
    let shared_a = key("chatgpt", Some("acct-a"), "gpt-shared");
    let shared_b = key("chatgpt", Some("acct-b"), "gpt-shared");
    let mini = key("api-key", None, "gpt-mini");
    let actions = ScriptedActions::new(
        vec![
            entry("chatgpt", Some("acct-a"), Some("Work"), "gpt-shared", true),
            entry(
                "chatgpt",
                Some("acct-b"),
                Some("Personal"),
                "gpt-shared",
                true,
            ),
            entry("api-key", None, None, "gpt-mini", true),
        ],
        vec![
            (shared_a.clone(), Arc::clone(&a)),
            (shared_b.clone(), Arc::clone(&b)),
            (mini, Arc::clone(&c)),
        ],
        None,
    );
    let hl = headless_with_actions(
        &fx,
        Arc::clone(&launch),
        Arc::clone(&actions) as Arc<dyn ProviderActions>,
    );
    within(hl.create("s1")).await.unwrap();

    let RunningTerminal {
        input,
        trace,
        handle,
    } = start_terminal(&hl);
    for event in prompt_events("/models") {
        input.push(event);
    }
    wait_for(|| latest_live_contains(&trace, "models>")).await;
    for event in typed_events("acct-b") {
        input.push(event);
    }
    wait_for(|| {
        latest_live_contains(&trace, "models> acct-b")
            && latest_live_contains(&trace, "gpt-shared")
            && latest_live_contains(&trace, "Personal")
    })
    .await;
    assert!(
        !latest_live_contains(&trace, "Work"),
        "filter hides other duplicate-id account: {:?}",
        latest_live_lines(&trace)
    );
    assert!(
        actions.saved_defaults().is_empty(),
        "filtering changes no preference"
    );
    assert!(actions.persisted().is_empty());
    input.push(InputEvent::Enter);
    wait_for(|| actions.persisted().len() == 1).await;
    wait_for(|| trace_contains_text(&trace, "selected and saved as default")).await;
    assert_eq!(
        actions.persisted(),
        vec![("s1".to_string(), shared_b.clone())]
    );
    assert_eq!(actions.saved_defaults(), vec![Some(shared_b.clone())]);
    assert_eq!(actions.default_model(), Some(shared_b.clone()));

    for event in prompt_events("hello") {
        input.push(event);
    }
    wait_for(|| hl.confirmed_through() >= 3 && !hl.is_busy()).await;
    let requests = b.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].model, "gpt-shared");
    assert_eq!(requests[0].connection, "chatgpt");
    assert_eq!(a.requests().len(), 0);
    assert_eq!(c.requests().len(), 0);
    assert_eq!(launch.requests().len(), 0);

    within(finish_terminal(input, handle)).await.unwrap();
    within(hl.shutdown()).await;

    // Resume on a fresh headless: the persisted choice (not the launch
    // model) routes the next turn, without a credentials file.
    b.reply("resumed on selected", vec![]);
    let launch2 = QueueModel::new();
    let hl2 = headless_with_actions(
        &fx,
        launch2.clone(),
        Arc::clone(&actions) as Arc<dyn ProviderActions>,
    );
    within(hl2.resume("s1")).await.unwrap();
    turn_ok(&hl2, "again").await;
    let requests = b.requests();
    assert_eq!(requests.len(), 2, "resumed turn used selected model");
    assert_eq!(requests[1].model, "gpt-shared");
    assert_eq!(requests[1].connection, "chatgpt");
    assert_eq!(launch2.requests().len(), 0);
    assert_eq!(
        actions.saved_defaults(),
        vec![Some(shared_b)],
        "resuming does not rewrite the saved default"
    );
    within(hl2.shutdown()).await;
}

#[tokio::test]
async fn real_terminal_default_selection_and_unavailable_row() {
    let fx = Fixture::new();
    let launch = QueueModel::new();
    let a = QueueModel::new();
    let b = QueueModel::new();
    let off = QueueModel::new();
    let key_a = key("chatgpt", Some("acct-a"), "gpt-shared");
    let key_b = key("chatgpt", Some("acct-b"), "gpt-shared");
    let key_off = key("api-key", None, "gpt-off");
    let actions = ScriptedActions::new(
        vec![
            entry("chatgpt", Some("acct-a"), Some("Work"), "gpt-shared", true),
            entry(
                "chatgpt",
                Some("acct-b"),
                Some("Personal"),
                "gpt-shared",
                true,
            ),
            entry("api-key", None, None, "gpt-off", false),
        ],
        vec![
            (key_a.clone(), a.clone()),
            (key_b.clone(), b.clone()),
            (key_off.clone(), off.clone()),
        ],
        None,
    );
    let hl = headless_with_actions(
        &fx,
        launch.clone(),
        Arc::clone(&actions) as Arc<dyn ProviderActions>,
    );
    within(hl.create("s1")).await.unwrap();
    let RunningTerminal {
        input,
        trace,
        handle,
    } = start_terminal(&hl);

    // `/model` opens the same picker; Down then Enter selects and
    // saves the second duplicate-id account as default.
    for event in prompt_events("/model") {
        input.push(event);
    }
    wait_for(|| latest_live_contains(&trace, "models>")).await;
    input.push(InputEvent::Down);
    wait_for(|| {
        latest_live_contains(&trace, "▌ gpt-shared") && latest_live_contains(&trace, "Personal")
    })
    .await;
    input.push(InputEvent::Enter);
    wait_for(|| actions.persisted().len() == 1).await;
    wait_for(|| trace_contains_text(&trace, "selected and saved as default")).await;
    assert_eq!(actions.persisted()[0].1, key_b);
    assert_eq!(actions.saved_defaults(), vec![Some(key_b.clone())]);
    assert_eq!(actions.default_model(), Some(key_b.clone()));

    // Ctrl+S saves the highlighted model as default for new sessions.
    for event in prompt_events("/models") {
        input.push(event);
    }
    wait_for(|| latest_live_contains(&trace, "models>")).await;
    for event in typed_events("personal") {
        input.push(event);
    }
    wait_for(|| latest_live_contains(&trace, "▌ gpt-shared")).await;
    input.push(InputEvent::Key(KeyStroke::new("ctrl+s")));
    wait_for(|| actions.default_model() == Some(key_b.clone())).await;
    wait_for(|| actions.persisted().len() == 2).await;
    wait_for(|| trace_contains_text(&trace, "saved as default")).await;
    assert_eq!(actions.persisted().len(), 2);
    assert_eq!(
        actions.saved_defaults(),
        vec![Some(key_b.clone()), Some(key_b.clone())]
    );
    assert!(actions.prepare_calls().contains(&key_b));

    // Unavailable row stays open, reports `/login`/`/models`, and does
    // not spend an attempt or persist a switch.
    for event in prompt_events("/models") {
        input.push(event);
    }
    wait_for(|| latest_live_contains(&trace, "models>")).await;
    for event in typed_events("off") {
        input.push(event);
    }
    wait_for(|| latest_live_contains(&trace, "gpt-off")).await;
    input.push(InputEvent::Enter);
    wait_for(|| trace_contains_text(&trace, "unavailable — use /login or /models")).await;
    assert_eq!(
        actions.persisted().len(),
        2,
        "unavailable row did not persist"
    );
    assert_eq!(actions.default_model(), Some(key_b.clone()));
    assert_eq!(actions.saved_defaults().len(), 2);
    assert!(latest_live_contains(&trace, "models>"));

    // Escape dismisses the picker and consumes the submitted command
    // instead of restoring it as a draft.
    input.push(InputEvent::Escape);
    wait_for(|| {
        !latest_live_contains(&trace, "models>") && !latest_live_contains(&trace, "/models")
    })
    .await;
    assert!(hl.provider_overview(false).await.is_ok());

    within(finish_terminal(input, handle)).await.unwrap();
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn real_terminal_direct_and_cycle_selections_save_default() {
    let fx = Fixture::new();
    let launch = QueueModel::new();
    let a = QueueModel::new();
    let b = QueueModel::new();
    let key_a = key("chatgpt", None, "gpt-a");
    let key_b = key("chatgpt", None, "gpt-b");
    let actions = ScriptedActions::new(
        vec![
            entry("chatgpt", None, None, "gpt-a", true),
            entry("chatgpt", None, None, "gpt-b", true),
        ],
        vec![
            (key_a.clone(), Arc::clone(&a)),
            (key_b.clone(), Arc::clone(&b)),
        ],
        Some(key_a.clone()),
    );
    actions.set_preferred(vec![key_a.clone(), key_b.clone()]);
    let hl = headless_with_actions(
        &fx,
        launch.clone(),
        Arc::clone(&actions) as Arc<dyn ProviderActions>,
    );
    within(hl.create("s1")).await.unwrap();
    let RunningTerminal {
        input,
        trace,
        handle,
    } = start_terminal(&hl);

    for event in prompt_events("/model gpt-a") {
        input.push(event);
    }
    wait_for(|| actions.persisted().len() == 1).await;
    wait_for(|| trace_contains_text(&trace, "selected and saved as default")).await;
    assert_eq!(actions.persisted()[0], ("s1".to_string(), key_a.clone()));
    assert_eq!(actions.default_model(), Some(key_a.clone()));
    assert_eq!(actions.saved_defaults(), vec![Some(key_a.clone())]);

    // Filtering, highlighting, and Escape leave preferences untouched.
    for event in prompt_events("/models") {
        input.push(event);
    }
    wait_for(|| latest_live_contains(&trace, "models>")).await;
    input.push(InputEvent::Down);
    wait_for(|| latest_live_contains(&trace, "▌ gpt-b")).await;
    assert_eq!(actions.saved_defaults().len(), 1);
    assert_eq!(actions.persisted().len(), 1);

    // Ctrl+P in the picker dismisses it and saves the cycled route.
    input.push(InputEvent::Key(KeyStroke::new("ctrl+p")));
    wait_for(|| actions.persisted().len() == 2).await;
    wait_for(|| {
        !latest_live_contains(&trace, "models>")
            && trace_contains_text(&trace, "selected and saved as default")
    })
    .await;
    assert_eq!(actions.default_model(), Some(key_b.clone()));
    assert_eq!(actions.persisted()[1], ("s1".to_string(), key_b.clone()));
    assert_eq!(
        actions.saved_defaults(),
        vec![Some(key_a.clone()), Some(key_b.clone())]
    );

    // Ctrl+P from the composer cycles and saves the exact next route.
    input.push(InputEvent::Key(KeyStroke::new("ctrl+p")));
    wait_for(|| actions.persisted().len() == 3).await;
    assert_eq!(actions.default_model(), Some(key_a.clone()));
    assert_eq!(
        actions.saved_defaults(),
        vec![Some(key_a.clone()), Some(key_b), Some(key_a)]
    );

    within(finish_terminal(input, handle)).await.unwrap();
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn real_terminal_refresh_reordering_keeps_highlighted_key() {
    let fx = Fixture::new();
    let launch = QueueModel::new();
    let key_a = key("chatgpt", None, "gpt-a");
    let key_b = key("chatgpt", None, "gpt-b");
    let key_c = key("chatgpt", None, "gpt-c");
    let entries = vec![
        entry("chatgpt", None, None, "gpt-a", true),
        entry("chatgpt", None, None, "gpt-b", true),
        entry("chatgpt", None, None, "gpt-c", true),
    ];
    let no_model = QueueModel::new();
    let actions = ScriptedActions::with_hold_refresh(
        entries.clone(),
        vec![
            (key_a.clone(), no_model.clone()),
            (key_b.clone(), no_model.clone()),
            (key_c.clone(), no_model.clone()),
        ],
    );
    let hl = headless_with_actions(
        &fx,
        launch.clone(),
        Arc::clone(&actions) as Arc<dyn ProviderActions>,
    );
    within(hl.create("s1")).await.unwrap();
    let RunningTerminal {
        input,
        trace,
        handle,
    } = start_terminal(&hl);
    for event in prompt_events("/models") {
        input.push(event);
    }
    wait_for(|| latest_live_contains(&trace, "models>") && latest_live_contains(&trace, "gpt-a"))
        .await;
    input.push(InputEvent::Down);
    input.push(InputEvent::Down);
    wait_for(|| latest_live_contains(&trace, "▌ gpt-c")).await;

    let reordered = vec![entries[0].clone(), entries[2].clone(), entries[1].clone()];
    let before = live_write_count(&trace);
    actions.reorder_and_release_refresh(reordered);
    wait_for(|| {
        actions.refresh_completed.load(Ordering::SeqCst) && live_write_count(&trace) > before
    })
    .await;
    let lines = latest_live_lines(&trace);
    assert!(
        lines.iter().any(|line| line.contains("▌ gpt-c")),
        "refresh reordering kept key C highlighted: {lines:?}"
    );
    assert!(
        !lines.iter().any(|line| line.contains("▌ gpt-b")),
        "highlight did not fall back to old index: {lines:?}"
    );

    within(finish_terminal(input, handle)).await.unwrap();
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn direct_model_is_qualified_on_duplicate_ids_and_busy_switch_is_rejected() {
    let fx = Fixture::new();
    let launch = QueueModel::new();
    let a = QueueModel::new();
    let b = QueueModel::new();
    let key_a = key("chatgpt", Some("acct-a"), "gpt-shared");
    let key_b = key("chatgpt", Some("acct-b"), "gpt-shared");
    let mini = key("api-key", None, "gpt-mini");
    let mini_model = QueueModel::new();
    let actions = ScriptedActions::new(
        vec![
            entry("chatgpt", Some("acct-a"), Some("Work"), "gpt-shared", true),
            entry(
                "chatgpt",
                Some("acct-b"),
                Some("Personal"),
                "gpt-shared",
                true,
            ),
            entry("api-key", None, None, "gpt-mini", true),
        ],
        vec![
            (key_a.clone(), Arc::clone(&a)),
            (key_b.clone(), Arc::clone(&b)),
            (mini.clone(), Arc::clone(&mini_model)),
        ],
        None,
    );
    let hl = headless_with_actions(
        &fx,
        Arc::clone(&launch),
        Arc::clone(&actions) as Arc<dyn ProviderActions>,
    );
    within(hl.create("s1")).await.unwrap();

    let ambiguous = hl.provider_model(vec!["gpt-shared".to_string()]).await;
    let message = format!("{ambiguous:?}");
    assert!(message.contains("ambiguous"), "{message}");
    assert!(message.contains("chatgpt:acct-a:gpt-shared"), "{message}");
    assert!(message.contains("chatgpt:acct-b:gpt-shared"), "{message}");
    assert!(actions.persisted().is_empty());
    assert!(actions.saved_defaults().is_empty());
    assert_eq!(actions.default_model(), None);

    let selected = hl
        .provider_model(vec!["chatgpt:acct-b:gpt-shared".to_string()])
        .await
        .unwrap();
    assert!(selected.contains("chatgpt:acct-b:gpt-shared"));
    assert!(selected.contains("selected and saved as default"));
    assert_eq!(actions.persisted()[0].1, key_b);
    assert_eq!(actions.default_model(), Some(key_b.clone()));

    let unique = hl
        .provider_model(vec!["gpt-mini".to_string()])
        .await
        .unwrap();
    assert!(unique.contains("api-key:gpt-mini"));
    assert_eq!(actions.persisted()[1].1, mini);
    assert_eq!(actions.default_model(), Some(mini.clone()));
    assert_eq!(
        actions.saved_defaults(),
        vec![Some(key_b), Some(mini.clone())]
    );

    // Busy session rejects a switch before persistence/prepare/swap.
    let gate = Gate::new();
    mini_model.reply_held("busy turn", &gate);
    let hl_task = Arc::clone(&hl);
    let turn = tokio::spawn(async move { hl_task.turn("hold".to_string()).await });
    wait_for(|| mini_model.requests().len() == 1).await;
    let before_prepare = actions.prepare_calls().len();
    let rejected = hl.provider_select(key_a.clone(), true).await;
    assert!(
        matches!(rejected, Err(Fault::Busy)),
        "busy switch rejected: {rejected:?}"
    );
    assert_eq!(actions.prepared_count(), before_prepare);
    assert_eq!(actions.persisted().len(), 2);
    assert_eq!(actions.saved_defaults().len(), 2);
    assert_eq!(actions.default_model(), Some(mini.clone()));
    gate.release();
    within(turn).await.unwrap().unwrap();

    // The programmatic API retains its explicit session-only mode.
    let session_only = hl.provider_select(key_a.clone(), false).await.unwrap();
    assert!(session_only.contains("selected for this session"));
    assert_eq!(actions.persisted().last().unwrap().1, key_a);
    assert_eq!(actions.saved_defaults().len(), 2);
    assert_eq!(actions.default_model(), Some(mini.clone()));
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn async_provider_login_keeps_input_responsive_and_preserves_later_draft_on_failure() {
    let fx = Fixture::new();
    let launch = QueueModel::new();
    let actions = ScriptedActions::new(vec![], vec![], None);
    let (gate_tx, gate_rx) = watch::channel(false);
    actions.set_login_plan(gate_rx, Some("login failed".to_string()));
    let hl = headless_with_actions(
        &fx,
        launch.clone(),
        Arc::clone(&actions) as Arc<dyn ProviderActions>,
    );
    within(hl.create("s1")).await.unwrap();
    let RunningTerminal {
        input,
        trace,
        handle,
    } = start_terminal(&hl);
    for event in prompt_events("/login") {
        input.push(event);
    }
    wait_for(|| actions.login_started()).await;
    // Input is still accepted while login is in flight.
    for event in typed_events("later draft") {
        input.push(event);
    }
    wait_for(|| latest_live_contains(&trace, "later draft")).await;
    gate_tx.send(true).unwrap();
    wait_for(|| trace_contains_text(&trace, "login failed")).await;
    assert!(
        latest_live_contains(&trace, "later draft"),
        "async failure did not erase later draft: {:?}",
        latest_live_lines(&trace)
    );
    within(finish_terminal(input, handle)).await.unwrap();
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn masked_secret_entry_stays_out_of_draft_and_trace() {
    let fx = Fixture::new();
    let launch = QueueModel::new();
    let actions = ScriptedActions::new(vec![], vec![], None);
    actions.set_login_secret(Some("API key".to_string()));
    let hl = headless_with_actions(
        &fx,
        launch.clone(),
        Arc::clone(&actions) as Arc<dyn ProviderActions>,
    );
    within(hl.create("s1")).await.unwrap();
    let RunningTerminal {
        input,
        trace,
        handle,
    } = start_terminal(&hl);
    for event in prompt_events("/login") {
        input.push(event);
    }
    wait_for(|| latest_live_contains(&trace, "API key:")).await;
    for event in typed_events("sk-visible-secret") {
        input.push(event);
    }
    wait_for(|| latest_live_contains(&trace, "••••")).await;
    assert!(!trace_contains(&trace, "sk-visible-secret"));
    input.push(InputEvent::Enter);
    wait_for(|| actions.secret_received().as_deref() == Some("sk-visible-secret")).await;
    wait_for(|| trace_contains_text(&trace, "signed in")).await;
    assert!(!trace_contains(&trace, "sk-visible-secret"));
    within(finish_terminal(input, handle)).await.unwrap();
    within(hl.shutdown()).await;
}
