//! Headless driver: the one-shot Phase-1 entry point plus the
//! persistent multi-turn lifecycle (create / list / resume / fork /
//! switch / reload) over a real Luau extension host and the JSONL
//! session store.
//!
//! Lifecycle rules enforced here:
//! - Every entry (create, resume, fork, switch via resume, reload)
//!   builds a fresh VM through `extensions::host::load_with_home`
//!   with the bundled context + store specs; the previous VM's
//!   generation is retired first, so idle callbacks still outstanding
//!   against it are cancelled and can never fire into the new VM.
//! - Operations are serialized by one operation guard taken with
//!   `try_lock` and held across the whole operation (internal helpers
//!   never re-enter the public operations): a switch, reload, turn or
//!   compact attempted while another operation runs is rejected with
//!   `Fault::Busy` before any teardown.
//! - Required services (session store, context manager, prompt
//!   builder) are never substituted: selection must have produced an
//!   owner for each at VM open or the open fails.
//! - The native tools root follows the opened session's descriptor
//!   directory (resume / fork), never a stale configured directory.
//! - The idle appender is bound to the session epoch it was built
//!   for; after a switch it refuses to append into the new session.
//! - On (re)open, `Session::recover_tail` appends and confirms one
//!   unresolved outcome per unmatched saved top-level call — exactly
//!   once, never replaying the call.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::json;

use crate::agent_loop::{CompletionCheck, LoopHooks};
use crate::context::{fn_appender, turn_appender};
use crate::contracts::{
    Appender, CancelToken, CharEstimator, DirectModel, DirectRequest, Fault, ForkRequest, Limits,
    Model, ModelResolver, Observe, OutcomeData, Pending, Pos, ResultOf, Services, SessionBackend,
    SessionDescriptor, Status, Tools,
};
use crate::extensions::host::{
    CheckRef, Diagnostic, Loaded, ROLE_CONTEXT_MANAGER, ROLE_PROMPT_BUILDER, ROLE_SESSION_STORE,
    load_with_home,
};
use crate::extensions::{CallbackOutcome, collect_feedback};
use crate::prepare::ContextAdapter;
use crate::runtime::{CallbackKind, HostHandle, HostServices, InjectedDirectModel, InvokeRequest};
use crate::session::{self, Session};
use crate::store::{FileByteStore, LuauSessionBackend};
use crate::tools::{CheckedTools, NativeTools};

pub async fn run_once(text: String, services: Services, observe: Observe) -> ResultOf<()> {
    let session = session::start(services.store.clone(), observe);
    let outcome = run_turn(&session, text, &services).await;
    let shutdown = session.shutdown().await;
    match shutdown {
        Err(fault) => Err(fault),
        Ok(()) => outcome,
    }
}

async fn run_turn(session: &Session, text: String, services: &Services) -> ResultOf<()> {
    let (_, through, turn) = session.submit(text).await?;
    let running = crate::agent_loop::run(
        turn,
        through,
        Arc::clone(&services.model),
        Arc::clone(&services.tools),
        Arc::clone(&services.prepare),
    );
    tokio::pin!(running);
    tokio::select! {
        result = &mut running => result,
        fault = session.save_failure() => Err(fault),
    }
}

/// Direct-model adapter given to plugins/managers: a request with no
/// explicit model takes the configured conversation alias when one
/// is set; with no alias configured the request keeps `None` so the
/// resolver's own default resolves it.
struct ConversationAliasModel {
    inner: Arc<dyn DirectModel>,
    alias: Option<String>,
}

impl DirectModel for ConversationAliasModel {
    fn request(
        &self,
        mut req: DirectRequest,
        cancel: CancelToken,
    ) -> Pending<'_, ResultOf<crate::contracts::Reply>> {
        if req.model.is_none()
            && let Some(alias) = &self.alias
        {
            req.model = Some(alias.clone());
        }
        self.inner.request(req, cancel)
    }
}

/// Configuration for [`PersistentHeadless`]. All collaborators are
/// injected; the model is whatever the caller supplies (scripted in
/// tests, a real provider in production) and the direct model handed
/// to plugins is built from the same injected model + resolver.
pub struct PersistentConfig {
    pub init: Option<PathBuf>,
    /// Fixture/embedder home installed in the VM. `None` means no
    /// home guidance is installed (project-only).
    pub home: Option<PathBuf>,
    /// Root of the byte store that holds session files.
    pub store_root: PathBuf,
    /// Directory recorded for newly created sessions.
    pub directory: PathBuf,
    pub model: Arc<dyn Model>,
    pub resolver: Arc<dyn ModelResolver>,
    pub model_alias: Option<String>,
    pub limits: Limits,
    pub observe: Observe,
}

struct State {
    loaded: Option<Arc<Loaded>>,
    backend: Option<Arc<LuauSessionBackend>>,
    byte_store: Option<Arc<FileByteStore>>,
    direct_model: Option<Arc<dyn DirectModel>>,
    tools: Option<CheckedTools>,
    session: Option<Arc<Session>>,
    session_id: Option<String>,
    session_epoch: u64,
    directory: PathBuf,
    model_name: String,
    connection: String,
    diagnostics: Vec<Diagnostic>,
    last_recovery: Vec<Pos>,
    last_preparations: usize,
    /// Confirmed position of the most recently cleared session,
    /// retained so `confirmed_through` stays meaningful after a
    /// failed save retires the session (or a clean shutdown).
    /// While a session is open its own position wins.
    retired_confirmed: Pos,
}

/// Persistent headless host. Public operations take `&self` and are
/// serialized by one operation guard; a turn runs holding that guard
/// plus cloned `Arc`s, so a concurrent lifecycle call is rejected
/// with `Fault::Busy` instead of deadlocking behind the turn.
pub struct PersistentHeadless {
    cfg: PersistentConfig,
    state: Mutex<State>,
    op_lock: Arc<tokio::sync::Mutex<()>>,
    session_cell: Arc<Mutex<Option<(u64, Arc<Session>)>>>,
    check_diagnostics: Arc<Mutex<Vec<Diagnostic>>>,
}

impl PersistentHeadless {
    pub fn new(cfg: PersistentConfig) -> PersistentHeadless {
        let directory = cfg.directory.clone();
        PersistentHeadless {
            cfg,
            state: Mutex::new(State {
                loaded: None,
                backend: None,
                byte_store: None,
                direct_model: None,
                tools: None,
                session: None,
                session_id: None,
                session_epoch: 0,
                directory,
                model_name: String::new(),
                connection: String::new(),
                diagnostics: Vec::new(),
                last_recovery: Vec::new(),
                last_preparations: 0,
                retired_confirmed: 0,
            }),
            op_lock: Arc::new(tokio::sync::Mutex::new(())),
            session_cell: Arc::new(Mutex::new(None)),
            check_diagnostics: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn try_op(&self) -> ResultOf<tokio::sync::OwnedMutexGuard<()>> {
        Arc::clone(&self.op_lock)
            .try_lock_owned()
            .map_err(|_| Fault::Busy)
    }

    // -- accessors ---------------------------------------------------

    pub fn session_id(&self) -> Option<String> {
        self.state.lock().unwrap().session_id.clone()
    }

    pub fn directory(&self) -> PathBuf {
        self.state.lock().unwrap().directory.clone()
    }

    pub fn is_busy(&self) -> bool {
        self.session()
            .map(|session| session.is_busy())
            .unwrap_or(false)
    }

    pub fn confirmed_through(&self) -> Pos {
        let (session, retired) = {
            let state = self.state.lock().unwrap();
            (state.session.clone(), state.retired_confirmed)
        };
        session
            .map(|session| session.confirmed_through())
            .unwrap_or(retired)
    }

    /// Positions appended by tail recovery on the most recent open.
    pub fn last_recovery(&self) -> Vec<Pos> {
        self.state.lock().unwrap().last_recovery.clone()
    }

    /// Preparations performed by the most recent turn's adapter (a
    /// retried attempt reuses the one prepared request).
    pub fn last_preparations(&self) -> usize {
        self.state.lock().unwrap().last_preparations
    }

    /// Load-time diagnostics plus runtime completion-check failures
    /// (attributed by owner; a thrown check never becomes feedback).
    pub fn diagnostics(&self) -> Vec<Diagnostic> {
        self.state.lock().unwrap().diagnostics.clone()
    }

    pub fn host(&self) -> Option<HostHandle> {
        self.state
            .lock()
            .unwrap()
            .loaded
            .as_ref()
            .map(|loaded| loaded.host.clone())
    }

    pub fn byte_store(&self) -> Option<Arc<FileByteStore>> {
        self.state.lock().unwrap().byte_store.clone()
    }

    pub fn tools(&self) -> Option<CheckedTools> {
        self.state.lock().unwrap().tools.clone()
    }

    fn session(&self) -> Option<Arc<Session>> {
        self.state.lock().unwrap().session.clone()
    }

    fn session_epoch(&self) -> u64 {
        self.state.lock().unwrap().session_epoch
    }

    // -- VM lifecycle ------------------------------------------------

    fn require_selected(loaded: &Loaded, role: &str) -> ResultOf<String> {
        loaded
            .selected(role)
            .map(str::to_string)
            .ok_or_else(|| Fault::Invalid(format!("required service {role} has no selected owner")))
    }

    /// Checked/native/plugin tools rooted at `directory`, exposing
    /// only plugin tools the host actually selected for their
    /// `tool.<name>` role.
    fn build_tools(
        loaded: &Loaded,
        directory: PathBuf,
        direct_model: Arc<dyn DirectModel>,
    ) -> CheckedTools {
        let defs = loaded.tool_definitions().to_vec();
        let mut selected: Vec<(String, String)> = Vec::new();
        for def in &defs {
            if !selected.iter().any(|(name, _)| name == &def.name) {
                if let Some(owner) = loaded.selected(&format!("tool.{}", def.name)) {
                    selected.push((def.name.clone(), owner.to_string()));
                }
            }
        }
        CheckedTools::new(
            Arc::new(NativeTools::new(directory)) as Arc<dyn Tools>,
            Some(loaded.host.clone()),
            loaded.tool_checks().to_vec(),
            defs,
            selected,
        )
        .with_direct_model(direct_model)
    }

    /// Build a fresh VM and install it (no substitution for required
    /// services). Any previous VM must already be retired.
    async fn open_vm(&self) -> ResultOf<()> {
        let address = self.cfg.resolver.resolve(self.cfg.model_alias.as_deref())?;
        let mut bundled = crate::context::bundled();
        bundled.extend(crate::store::bundled());
        let loaded =
            load_with_home(self.cfg.init.as_deref(), bundled, self.cfg.home.clone()).await?;
        // Required services only — never silently substitute a
        // built-in for a role selection did not produce.
        let store_owner = Self::require_selected(&loaded, ROLE_SESSION_STORE)?;
        Self::require_selected(&loaded, ROLE_CONTEXT_MANAGER)?;
        Self::require_selected(&loaded, ROLE_PROMPT_BUILDER)?;
        let byte_store = Arc::new(FileByteStore::new(&self.cfg.store_root)?);
        // Direct previews are never streamed into the conversation.
        // The same injected direct model backs the tool router, the
        // context adapter and the selected store's callbacks; with
        // no configured alias its requests keep `model: None` for
        // the resolver's default.
        let direct_model: Arc<dyn DirectModel> = Arc::new(ConversationAliasModel {
            inner: Arc::new(InjectedDirectModel::new(
                Arc::clone(&self.cfg.model),
                Arc::clone(&self.cfg.resolver),
                Arc::new(|_| {}),
            )),
            alias: self.cfg.model_alias.clone(),
        });
        let backend = Arc::new(
            LuauSessionBackend::new(loaded.host.clone(), store_owner)
                .with_store_io(byte_store.clone() as Arc<dyn crate::contracts::ByteStore>)
                .with_direct_model(Arc::clone(&direct_model)),
        );
        let tools = Self::build_tools(
            &loaded,
            self.cfg.directory.clone(),
            Arc::clone(&direct_model),
        );
        let diagnostics = loaded.diagnostics.clone();
        let mut state = self.state.lock().unwrap();
        state.diagnostics = diagnostics;
        state.byte_store = Some(byte_store);
        state.direct_model = Some(direct_model);
        state.backend = Some(backend);
        state.tools = Some(tools);
        state.model_name = address.model;
        state.connection = address.connection;
        state.loaded = Some(Arc::new(loaded));
        Ok(())
    }

    /// Retire the current VM: bump its generation (cancelling every
    /// outstanding callback, including idle ones) and drop it.
    fn retire_vm(&self) {
        self.begin_retirement();
        self.finish_retirement_state();
    }

    /// Begin a retirement: take the installed VM out of state and
    /// bump its generation exactly once, cancelling every
    /// outstanding callback. Taking the VM is what makes the bump
    /// single-shot: a second retirement attempt (or the plain
    /// `retire_vm` path) finds nothing installed and bumps nothing.
    fn begin_retirement(&self) {
        let loaded = {
            let mut state = self.state.lock().unwrap();
            state.loaded.take()
        };
        if let Some(loaded) = loaded {
            loaded.host.bump_generation();
        }
    }

    /// Finish a retirement once the caller has dropped its
    /// in-flight future and session clones: tear the session down
    /// (clearing id, recovery report and tool history) and drop the
    /// installed backend/store/tools/direct-model handles. Never
    /// bumps again — `begin_retirement` owns the single bump.
    async fn finish_retirement(&self) {
        self.shutdown_session().await;
        self.finish_retirement_state();
    }

    fn finish_retirement_state(&self) {
        let mut state = self.state.lock().unwrap();
        state.backend = None;
        state.byte_store = None;
        state.tools = None;
        state.direct_model = None;
    }

    async fn ensure_vm(&self) -> ResultOf<()> {
        if self.state.lock().unwrap().loaded.is_some() {
            return Ok(());
        }
        self.open_vm().await
    }

    async fn shutdown_session(&self) {
        // Clearing is total: no stale session id, recovery report or
        // tool history survives into a failed switch, so nothing
        // later can address (or fork/reload) the closed session.
        let session = {
            let mut state = self.state.lock().unwrap();
            state.session_id = None;
            state.last_recovery = Vec::new();
            let session = state.session.take();
            if let Some(session) = &session {
                state.retired_confirmed = session.confirmed_through();
            }
            session
        };
        *self.session_cell.lock().unwrap() = None;
        if let Some(tools) = self.tools() {
            tools.set_history(None);
            tools.set_appender(None);
        }
        if let Some(session) = session {
            match Arc::try_unwrap(session) {
                Ok(session) => {
                    let _ = session.shutdown().await;
                }
                Err(_) => {
                    // A stray clone (e.g. an adapter) still references
                    // the session; dropping ours closes its command
                    // channel once the last clone goes.
                }
            }
        }
    }

    /// Open a session on the current backend, root the native tools
    /// at its descriptor directory, and run tail recovery exactly
    /// once for this open. Bumps the session epoch so appenders built
    /// for a previous session can never write into this one.
    async fn open_session(&self, id: &str) -> ResultOf<SessionDescriptor> {
        let (backend, loaded, direct_model) = {
            let state = self.state.lock().unwrap();
            (
                state
                    .backend
                    .clone()
                    .ok_or_else(|| Fault::Invalid("no session store is open".into()))?,
                state
                    .loaded
                    .clone()
                    .ok_or_else(|| Fault::Invalid("no VM is open".into()))?,
                state
                    .direct_model
                    .clone()
                    .ok_or_else(|| Fault::Invalid("no direct model is installed".into()))?,
            )
        };
        let opened = match backend.open(id).await {
            Ok(opened) => opened,
            Err(fault) => {
                // A half-open VM must not stay installed: retire it
                // (single bump, handles dropped) before reporting.
                self.retire_vm();
                return Err(fault);
            }
        };
        let descriptor = opened.descriptor.clone();
        let session = Arc::new(session::start_backend(
            backend as Arc<dyn SessionBackend>,
            id.to_string(),
            opened,
            Arc::clone(&self.cfg.observe),
        ));
        let recovery = match session.recover_tail().await {
            Ok(recovery) => recovery,
            Err(fault) => {
                // Failed recovery — typically a save fault on the
                // first recovery append. The VM must not stay active
                // with stale backend/tools behind it: bump once,
                // shut the never-installed local session down, and
                // retain its confirmed position before finishing the
                // retirement, so later calls cannot dispatch and
                // `confirmed_through` still reports this session.
                let confirmed = session.confirmed_through();
                self.begin_retirement();
                match Arc::try_unwrap(session) {
                    Ok(session) => {
                        let _ = session.shutdown().await;
                    }
                    Err(session) => drop(session),
                }
                self.finish_retirement().await;
                self.state.lock().unwrap().retired_confirmed = confirmed;
                return Err(fault);
            }
        };
        let tools = Self::build_tools(&loaded, descriptor.directory.clone(), direct_model);
        tools.set_history(Some(session.live_view()));
        let epoch = {
            let mut state = self.state.lock().unwrap();
            state.session_epoch += 1;
            state.session_epoch
        };
        *self.session_cell.lock().unwrap() = Some((epoch, Arc::clone(&session)));
        let mut state = self.state.lock().unwrap();
        state.tools = Some(tools);
        state.session = Some(session);
        state.session_id = Some(id.to_string());
        state.directory = descriptor.directory.clone();
        state.last_recovery = recovery;
        Ok(descriptor)
    }

    /// Internal enter: shut down, retire, fresh VM, open. Callers
    /// hold the operation guard; never calls another public operation.
    async fn enter(&self, id: &str) -> ResultOf<SessionDescriptor> {
        self.shutdown_session().await;
        self.retire_vm();
        self.open_vm().await?;
        self.open_session(id).await
    }

    // -- public lifecycle -------------------------------------------

    /// Create a session and enter it on a fresh VM.
    pub async fn create(&self, id: &str) -> ResultOf<SessionDescriptor> {
        let _op = self.try_op()?;
        self.shutdown_session().await;
        self.retire_vm();
        self.open_vm().await?;
        let backend = self
            .state
            .lock()
            .unwrap()
            .backend
            .clone()
            .expect("backend installed by open_vm");
        let descriptor = backend.create(id, &self.cfg.directory).await?;
        self.open_session(&descriptor.id).await
    }

    /// List sessions known to the selected store.
    pub async fn list(&self) -> ResultOf<Vec<SessionDescriptor>> {
        let _op = self.try_op()?;
        self.ensure_vm().await?;
        let backend = self
            .state
            .lock()
            .unwrap()
            .backend
            .clone()
            .expect("backend installed by open_vm");
        backend.list().await
    }

    /// Resume (or switch to) a session on a fresh VM, recovering its
    /// tail exactly once.
    pub async fn resume(&self, id: &str) -> ResultOf<SessionDescriptor> {
        let _op = self.try_op()?;
        self.enter(id).await
    }

    /// Fork the current session at a confirmed boundary and enter
    /// the child on a fresh VM (no nested public call).
    pub async fn fork(
        &self,
        through: Pos,
        directory_override: Option<PathBuf>,
    ) -> ResultOf<SessionDescriptor> {
        let _op = self.try_op()?;
        let parent = self
            .session_id()
            .ok_or_else(|| Fault::Invalid("no session is open to fork".into()))?;
        self.ensure_vm().await?;
        let backend = self
            .state
            .lock()
            .unwrap()
            .backend
            .clone()
            .expect("backend installed by open_vm");
        let child = backend
            .fork(ForkRequest {
                parent: parent.clone(),
                through,
                directory_override,
            })
            .await?;
        self.enter(&child.id).await
    }

    /// Reload: retire the VM (idle callbacks cancelled), shut the
    /// session down cleanly, and re-enter the same session on a
    /// fresh VM with tail recovery.
    pub async fn reload(&self) -> ResultOf<()> {
        let _op = self.try_op()?;
        let id = self
            .session_id()
            .ok_or_else(|| Fault::Invalid("no session is open to reload".into()))?;
        self.enter(&id).await?;
        Ok(())
    }

    /// Clean shutdown: session first (flush), then retire the VM.
    /// Best-effort under the operation guard.
    pub async fn shutdown(&self) {
        let _op = self.try_op().ok();
        self.shutdown_session().await;
        self.retire_vm();
    }

    // -- turns --------------------------------------------------------

    /// Idle appender bound to one session epoch: after a switch it
    /// refuses (`Fault::Busy`) rather than appending into the new
    /// session through a stale adapter.
    fn idle_appender(&self, epoch: u64) -> Arc<dyn Appender> {
        let cell = Arc::clone(&self.session_cell);
        fn_appender(move |entry| {
            let cell = Arc::clone(&cell);
            Box::pin(async move {
                let session = {
                    let guard = cell.lock().unwrap();
                    match guard.as_ref() {
                        Some((cell_epoch, session)) if *cell_epoch == epoch => Arc::clone(session),
                        _ => return Err(Fault::Busy),
                    }
                };
                session.append_entry(entry).await
            })
        })
    }

    fn build_adapter(
        &self,
        loaded: &Loaded,
        session: &Arc<Session>,
        epoch: u64,
        appender: Arc<dyn Appender>,
    ) -> ContextAdapter {
        let state = self.state.lock().unwrap();
        let mut adapter = ContextAdapter::new(
            loaded.host.clone(),
            loaded.selected(ROLE_CONTEXT_MANAGER).map(str::to_string),
            loaded.selected(ROLE_PROMPT_BUILDER).map(str::to_string),
            loaded.contribution_exports().to_vec(),
            state.session_id.clone().unwrap_or_default(),
            state.model_name.clone(),
            state.connection.clone(),
            self.cfg.limits.clone(),
            state
                .direct_model
                .clone()
                .expect("direct model installed by open_vm"),
            appender,
        );
        if let Some(home) = &self.cfg.home {
            adapter = adapter.with_home(home.clone());
        }
        let session_for_check = Arc::clone(session);
        adapter
            .with_directory(state.directory.clone())
            .with_idle_appender(self.idle_appender(epoch))
            .with_idle_check(Arc::new(move || !session_for_check.is_busy()))
    }

    fn completion_hook(
        loaded: Arc<Loaded>,
        checks: Vec<CheckRef>,
        tools: CheckedTools,
        direct_model: Option<Arc<dyn DirectModel>>,
        failures: Arc<Mutex<Vec<Diagnostic>>>,
    ) -> Option<crate::agent_loop::CompletionHook> {
        if checks.is_empty() {
            return None;
        }
        Some(Arc::new(move |turn, through, proposal| {
            let loaded = Arc::clone(&loaded);
            let checks = checks.clone();
            let tools = tools.clone();
            let direct_model = direct_model.clone();
            let failures = Arc::clone(&failures);
            Box::pin(async move {
                let generation = loaded.host.generation();
                let cancel = loaded.host.cancel_token();
                let mut services =
                    HostServices::new(generation, cancel.clone(), Arc::new(CharEstimator));
                services.history = Some(turn.view(through));
                services.appender = Some(turn_appender(Arc::clone(&turn)));
                services.tools = Some(Arc::new(tools) as Arc<dyn Tools>);
                services.direct_model = direct_model;
                let mut outcomes = Vec::new();
                for check in &checks {
                    let req = InvokeRequest::new(
                        generation,
                        cancel.clone(),
                        check.owner.clone(),
                        check.export.clone(),
                        CallbackKind::CompletionCheck,
                        vec![json!({ "text": proposal })],
                    )
                    .with_services(services.clone());
                    let result = loaded.host.invoke(req).await;
                    outcomes.push(CallbackOutcome {
                        owner: check.owner.clone(),
                        source: check.source.clone(),
                        result: match result {
                            Ok(value) => Ok(value.as_str().map(str::to_string)),
                            Err(fault) => Err(format!("{fault:?}")),
                        },
                    });
                }
                let batch = collect_feedback(outcomes);
                // A thrown check is only a diagnostic attributed to
                // its owner (ADR 0055): it contributes no feedback
                // and triggers no extra step by itself.
                for failure in &batch.failures {
                    failures.lock().unwrap().push(Diagnostic::new(
                        Some(failure.owner.clone()),
                        format!(
                            "completion check {} failed: {}",
                            failure.source, failure.message
                        ),
                    ));
                }
                drop(batch.failures);
                if batch.feedback.is_empty() {
                    Ok(CompletionCheck::Done)
                } else {
                    Ok(CompletionCheck::Feedback(batch.feedback))
                }
            })
        }))
    }

    /// Run one user turn end to end: prepare through the selected
    /// context manager + prompt builder, dispatch through checked /
    /// native / plugin tools, deliver accepted outcomes to listeners
    /// and gate the answer on independent completion checks.
    pub async fn turn(&self, text: String) -> ResultOf<()> {
        let _op = self.try_op()?;
        let (loaded, session, tools) = {
            let state = self.state.lock().unwrap();
            let loaded = state
                .loaded
                .clone()
                .ok_or_else(|| Fault::Invalid("no VM is open".into()))?;
            let session = state
                .session
                .clone()
                .ok_or_else(|| Fault::Invalid("no session is open".into()))?;
            let tools = state
                .tools
                .clone()
                .ok_or_else(|| Fault::Invalid("no tools are installed".into()))?;
            (loaded, session, tools)
        };
        let direct_model = self.state.lock().unwrap().direct_model.clone();
        let (_, through, turn) = session.submit(text).await?;
        tools.set_history(Some(session.live_view()));
        let turn_appender_arc = turn_appender(Arc::clone(&turn));
        tools.set_appender(Some(Arc::clone(&turn_appender_arc)));

        let adapter = self.build_adapter(
            &loaded,
            &session,
            self.session_epoch(),
            Arc::clone(&turn_appender_arc),
        );
        let adapter = Arc::new(adapter);

        // Refresh the router's bounded history on every acceptance
        // (assistant reply and each tool outcome), so checks and
        // nested calls never see a view frozen at the first user
        // record of the turn.
        let assistant_tools = tools.clone();
        let assistant_session = Arc::clone(&session);
        let after_assistant: crate::agent_loop::AssistantHook = Arc::new(move |_pos| {
            let assistant_tools = assistant_tools.clone();
            let assistant_session = Arc::clone(&assistant_session);
            Box::pin(async move {
                assistant_tools.set_history(Some(assistant_session.live_view()));
                Ok(())
            })
        });

        let listener_session = Arc::clone(&session);
        let listener_loaded = Arc::clone(&loaded);
        let listener_tools = tools.clone();
        let listener_direct = direct_model.clone();
        let listener_turn = Arc::clone(&turn);
        let listener_failures = Arc::clone(&self.check_diagnostics);
        let after_outcome: crate::agent_loop::OutcomeHook = Arc::new(move |call, outcome, pos| {
            let listener_loaded = Arc::clone(&listener_loaded);
            let listener_tools = listener_tools.clone();
            let listener_direct = listener_direct.clone();
            let listener_turn = Arc::clone(&listener_turn);
            let listener_failures = Arc::clone(&listener_failures);
            let session = Arc::clone(&listener_session);
            Box::pin(async move {
                let view = session.live_view();
                listener_tools.set_history(Some(Arc::clone(&view)));
                let listeners: Vec<_> = listener_loaded
                    .listeners()
                    .iter()
                    .filter(|listener| listener.event == "tool_result_accepted")
                    .cloned()
                    .collect();
                if listeners.is_empty() {
                    return Ok(());
                }
                let generation = listener_loaded.host.generation();
                let cancel = listener_loaded.host.cancel_token();
                let mut services =
                    HostServices::new(generation, cancel.clone(), Arc::new(CharEstimator));
                services.history = Some(view);
                services.appender = Some(turn_appender(listener_turn));
                services.tools = Some(Arc::new(listener_tools) as Arc<dyn Tools>);
                services.direct_model = listener_direct;
                let status = match outcome.status {
                    Status::Succeeded => "succeeded",
                    Status::Rejected => "rejected",
                    Status::Failed => "failed",
                    Status::Cancelled => "cancelled",
                    Status::Unresolved => "unresolved",
                };
                let payload = json!({
                    "outcome": serde_json::to_value(OutcomeData::from(&outcome))
                        .unwrap_or(serde_json::Value::Null),
                    "name": call.name,
                    "tool": call.name,
                    "tool_name": call.name,
                    "status": status,
                    "pos": pos,
                });
                for listener in &listeners {
                    let req = InvokeRequest::new(
                        generation,
                        cancel.clone(),
                        listener.owner.clone(),
                        listener.export.clone(),
                        CallbackKind::Event,
                        vec![payload.clone()],
                    )
                    .with_services(services.clone());
                    // A throwing listener is an attributed
                    // diagnostic only: it never fails the turn
                    // or stops later dispatch.
                    if let Err(fault) = listener_loaded.host.invoke(req).await
                        && !matches!(fault, Fault::Cancelled)
                    {
                        listener_failures.lock().unwrap().push(Diagnostic::new(
                            Some(listener.owner.clone()),
                            format!("event listener for 'tool_result_accepted' failed: {fault:?}"),
                        ));
                    }
                }
                Ok(())
            })
        });

        let checks = loaded.checks().to_vec();
        let completion_check = Self::completion_hook(
            Arc::clone(&loaded),
            checks,
            tools.clone(),
            direct_model,
            Arc::clone(&self.check_diagnostics),
        );
        let hooks = LoopHooks {
            prepare: adapter.clone() as Arc<dyn crate::contracts::Prepare>,
            after_assistant: Some(after_assistant),
            after_outcome: Some(after_outcome),
            completion_check,
        };
        // Box-pinned (not `tokio::pin!`) so the save-fault path can
        // actually drop the in-flight future — and with it the live
        // turn's session clone — instead of only a `Pin<&mut _>`.
        let mut running = Box::pin(crate::agent_loop::run_with(
            turn.clone(),
            through,
            Arc::clone(&self.cfg.model),
            Arc::new(tools.clone()) as Arc<dyn Tools>,
            hooks,
        ));
        let mut save_fault: Option<Fault> = None;
        let result = tokio::select! {
            result = &mut running => result,
            fault = session.save_failure() => {
                save_fault = Some(fault.clone());
                Err(fault)
            }
        };
        // A save fault can also surface through the running branch
        // (recording the accepted reply/outcome failed); either way
        // the session is finished and must be retired below.
        let save_fault = save_fault.or_else(|| match &result {
            Err(fault @ Fault::Save(_)) => Some(fault.clone()),
            _ => None,
        });
        if let Some(fault) = save_fault {
            let preparations = adapter.preparations();
            // Retire outstanding callbacks first, so a nested
            // dispatch parked inside a plugin tool cannot call
            // native tools past this point, then drop the turn
            // future (cancelling the parked dispatch) and tear the
            // session/VM down without waiting for `shutdown()`:
            // a later turn finds no session and cannot dispatch,
            // stale tool handles refuse as retired, and
            // `confirmed_through` still reports the last confirmed
            // position via the retained snapshot.
            self.begin_retirement();
            drop(running);
            drop(adapter);
            drop(turn);
            drop(session);
            self.finish_retirement().await;
            let mut state = self.state.lock().unwrap();
            state.last_preparations = preparations;
            let failures = std::mem::take(&mut *self.check_diagnostics.lock().unwrap());
            state.diagnostics.extend(failures);
            return Err(fault);
        }
        let mut state = self.state.lock().unwrap();
        state.last_preparations = adapter.preparations();
        let failures = std::mem::take(&mut *self.check_diagnostics.lock().unwrap());
        state.diagnostics.extend(failures);
        drop(state);
        result
    }

    /// Manual compaction at idle: the selected manager summarizes
    /// through the injected direct model, the summary is appended
    /// through the idle appender, and this waits until that append
    /// is confirmed before returning its position.
    pub async fn compact(&self) -> ResultOf<Option<Pos>> {
        let _op = self.try_op()?;
        let (loaded, session, tools) = {
            let state = self.state.lock().unwrap();
            let loaded = state
                .loaded
                .clone()
                .ok_or_else(|| Fault::Invalid("no VM is open".into()))?;
            let session = state
                .session
                .clone()
                .ok_or_else(|| Fault::Invalid("no session is open".into()))?;
            let tools = state
                .tools
                .clone()
                .ok_or_else(|| Fault::Invalid("no tools are installed".into()))?;
            (loaded, session, tools)
        };
        let adapter = self.build_adapter(
            &loaded,
            &session,
            self.session_epoch(),
            self.idle_appender(self.session_epoch()),
        );
        let through = session.confirmed_through();
        // Box-pinned for the same reason as in `turn`: the
        // save-fault path must be able to drop the in-flight
        // compaction future (and its session/adapter clones).
        let mut running = Box::pin(adapter.compact_idle_with_tools(
            session.view(through),
            through,
            tools.definitions(),
        ));
        let mut save_fault: Option<Fault> = None;
        let result = tokio::select! {
            result = &mut running => result,
            fault = session.save_failure() => {
                save_fault = Some(fault.clone());
                Err(fault)
            }
        };
        // A save fault can also surface through the running branch
        // (the summary append was refused) or from `wait_confirmed`
        // below; all three retire exactly like a failed turn.
        let save_fault = save_fault.or_else(|| match &result {
            Err(fault @ Fault::Save(_)) => Some(fault.clone()),
            _ => None,
        });
        if let Some(fault) = save_fault {
            self.begin_retirement();
            drop(running);
            drop(adapter);
            drop(tools);
            drop(session);
            self.finish_retirement().await;
            return Err(fault);
        }
        let pos = result?;
        if let Some(pos) = pos {
            match session.wait_confirmed(pos).await {
                Ok(()) => {}
                Err(fault @ Fault::Save(_)) => {
                    self.begin_retirement();
                    drop(running);
                    drop(adapter);
                    drop(tools);
                    drop(session);
                    self.finish_retirement().await;
                    return Err(fault);
                }
                Err(fault) => return Err(fault),
            }
        }
        Ok(pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{DirectRequest, Reply};

    struct RecordingDirectModel {
        seen: Mutex<Option<Option<String>>>,
    }

    impl DirectModel for RecordingDirectModel {
        fn request(
            &self,
            req: DirectRequest,
            _cancel: CancelToken,
        ) -> Pending<'_, ResultOf<Reply>> {
            *self.seen.lock().unwrap() = Some(req.model.clone());
            Box::pin(async {
                Ok(Reply {
                    text: "ok".to_string(),
                    calls: Vec::new(),
                })
            })
        }
    }

    fn direct_request() -> DirectRequest {
        DirectRequest {
            model: None,
            input: Vec::new(),
            tools: Vec::new(),
        }
    }

    #[tokio::test]
    async fn alias_model_preserves_none_without_configured_alias() {
        let recording = Arc::new(RecordingDirectModel {
            seen: Mutex::new(None),
        });
        let model = ConversationAliasModel {
            inner: Arc::clone(&recording) as Arc<dyn DirectModel>,
            alias: None,
        };
        model
            .request(direct_request(), CancelToken::new())
            .await
            .unwrap();
        assert_eq!(*recording.seen.lock().unwrap(), Some(None));
    }

    #[tokio::test]
    async fn alias_model_applies_configured_alias() {
        let recording = Arc::new(RecordingDirectModel {
            seen: Mutex::new(None),
        });
        let model = ConversationAliasModel {
            inner: Arc::clone(&recording) as Arc<dyn DirectModel>,
            alias: Some("conversation".to_string()),
        };
        model
            .request(direct_request(), CancelToken::new())
            .await
            .unwrap();
        assert_eq!(
            *recording.seen.lock().unwrap(),
            Some(Some("conversation".to_string()))
        );
    }
}
