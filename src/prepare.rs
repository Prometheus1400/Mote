use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::context::{LuaContextManager, ModelInfo, compact_and_append};
use crate::contracts::{
    Appender, CallbackFailure, CancelToken, CharEstimator, CompactContext, ContextManager,
    Definition, DirectModel, Entry, Fault, Generation, HistoryView, Item, JsonValue, Limits,
    Message, PrepareContext, SessionId, TokenEstimator, is_host_control,
};
use crate::runtime::{CallbackKind, HostHandle, HostServices, InvokeRequest};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::contracts::{
    Call, EffortBoundary, Outcome, Pending, Pos, Prepare, Reply, Request, ResultOf, Status,
};
use crate::effort::{EffortChoice, ResolveMode, ResolvedEffort, resolve_for_route};
use crate::providers::EffortRoute;

const FIXED_GUIDANCE: &str = "Report file changes.";

pub struct StepBuilder {
    model: String,
    connection: String,
    limits: Limits,
    effort_route: EffortRoute,
    preparations: AtomicUsize,
}

impl StepBuilder {
    pub fn new(model: String, connection: String, limits: Limits) -> StepBuilder {
        StepBuilder {
            model,
            connection,
            limits,
            effort_route: EffortRoute::unknown(),
            preparations: AtomicUsize::new(0),
        }
    }

    /// Capability identity of the route this builder prepares for.
    pub fn with_effort_route(mut self, route: EffortRoute) -> StepBuilder {
        self.effort_route = route;
        self
    }

    fn resolve_for(&self, choice: EffortChoice) -> ResultOf<ResolvedEffort> {
        resolve_for_route(
            &self.effort_route.provider,
            self.effort_route.protocol,
            &self.model,
            choice,
            ResolveMode::Restored,
        )
        .map_err(|_| Fault::Invalid("effort resolution failed".into()))
    }

    pub fn preparations(&self) -> usize {
        self.preparations.load(Ordering::Relaxed)
    }

    /// Room kept for the answer: the larger of the configured reserve and
    /// the effort's output requirement (which already includes answer room),
    /// so the two are never added together.
    fn remaining_budget(
        &self,
        tools: &[Definition],
        estimator: &Estimator,
        effort: &ResolvedEffort,
    ) -> ResultOf<usize> {
        let reserve = self.limits.reserve.max(effort.output_reserve);
        let fixed = reserve
            .checked_add(self.limits.framing)
            .and_then(|used| used.checked_add(estimator.definitions(tools)))
            .ok_or(Fault::Budget)?;
        self.limits.window.checked_sub(fixed).ok_or(Fault::Budget)
    }

    async fn prepare_with<M: Manager>(
        &self,
        manager: &mut M,
        view: Arc<dyn HistoryView>,
        through: Pos,
        tools: Vec<Definition>,
        effort: ResolvedEffort,
    ) -> ResultOf<Request> {
        self.preparations.fetch_add(1, Ordering::Relaxed);
        let estimator = Estimator;
        let budget = self.remaining_budget(&tools, &estimator, &effort)?;
        let items = manager.select(budget, FIXED_GUIDANCE, &estimator, through)?;
        let input = resolve_items(items, view.as_ref(), budget, &estimator).await?;
        Ok(Request {
            effort,
            model: self.model.clone(),
            connection: self.connection.clone(),
            input,
            tools,
        })
    }
}

impl Prepare for StepBuilder {
    fn build<'a>(
        &'a self,
        view: Arc<dyn HistoryView>,
        through: Pos,
        tools: Vec<Definition>,
    ) -> Pending<'a, ResultOf<Request>> {
        Box::pin(async move {
            let effort = self.resolve_for(EffortChoice::ProviderDefault)?;
            let mut manager = LocalManager;
            self.prepare_with(&mut manager, view, through, tools, effort)
                .await
        })
    }

    fn resolve_effort(&self, choice: EffortChoice) -> ResultOf<ResolvedEffort> {
        self.resolve_for(choice)
    }

    fn build_at_boundary<'a>(
        &'a self,
        view: Arc<dyn HistoryView>,
        boundary: EffortBoundary,
        tools: Vec<Definition>,
    ) -> Pending<'a, ResultOf<Request>> {
        Box::pin(async move {
            let mut manager = LocalManager;
            self.prepare_with(
                &mut manager,
                view,
                boundary.through,
                tools,
                boundary.resolved,
            )
            .await
        })
    }
}

/// Deterministic fixture estimator: one token per started four-byte chunk of
/// each transmitted string. Definitions count their name and schema; messages
/// and entries count their fields.
struct Estimator;

impl Estimator {
    fn text(&self, text: &str) -> usize {
        text.len().div_ceil(4)
    }

    fn message(&self, message: &Message) -> usize {
        match message {
            Message::Instruction(text) => self.text(text),
            Message::Conversation(entry) => self.entry(entry),
        }
    }

    fn entry(&self, entry: &Entry) -> usize {
        match entry {
            Entry::User(text) => self.text(text),
            Entry::Assistant(reply) => self.reply(reply),
            Entry::Tool(outcome) => self.outcome(outcome),
            Entry::Extension(ext) => {
                self.text(&ext.owner) + self.text(&ext.kind) + self.text(&ext.payload.to_string())
            }
        }
    }

    fn reply(&self, reply: &Reply) -> usize {
        self.text(&reply.text)
            + reply
                .calls
                .iter()
                .map(|call| self.call(call))
                .sum::<usize>()
    }

    fn call(&self, call: &Call) -> usize {
        self.text(&call.id) + self.text(&call.name) + self.text(&call.args)
    }

    fn outcome(&self, outcome: &Outcome) -> usize {
        self.text(&outcome.id)
            + self.text(&outcome.content)
            + self.text(status_name(&outcome.status))
    }

    fn definition(&self, definition: &Definition) -> usize {
        self.text(&definition.name) + self.text(&definition.schema)
    }

    fn definitions(&self, tools: &[Definition]) -> usize {
        tools.iter().map(|tool| self.definition(tool)).sum()
    }
}

fn status_name(status: &Status) -> &'static str {
    match status {
        Status::Succeeded => "succeeded",
        Status::Rejected => "rejected",
        Status::Failed => "failed",
        Status::Cancelled => "cancelled",
        Status::Unresolved => "unresolved",
    }
}

trait Manager {
    fn select(
        &mut self,
        budget: usize,
        guidance: &str,
        estimator: &Estimator,
        through: Pos,
    ) -> ResultOf<Vec<Item>>;
}

struct LocalManager;

impl Manager for LocalManager {
    fn select(
        &mut self,
        budget: usize,
        guidance: &str,
        estimator: &Estimator,
        through: Pos,
    ) -> ResultOf<Vec<Item>> {
        let instruction = Message::Instruction(guidance.to_string());
        if estimator.message(&instruction) > budget {
            return Err(Fault::Budget);
        }
        Ok(vec![Item::New(instruction), Item::History(1, through)])
    }
}

async fn resolve_items(
    items: Vec<Item>,
    view: &dyn HistoryView,
    budget: usize,
    estimator: &Estimator,
) -> ResultOf<Vec<Message>> {
    let mut input = Vec::new();
    let mut used = 0usize;
    for item in items {
        match item {
            Item::New(message) => {
                push_within_budget(&mut input, message, &mut used, budget, estimator)?;
            }
            Item::History(first, last) => {
                for record in view.read(first, last).await? {
                    // Host control records (effort selections) are state,
                    // never conversation text.
                    if is_host_control(&record.entry) {
                        continue;
                    }
                    let message = Message::Conversation(record.entry);
                    push_within_budget(&mut input, message, &mut used, budget, estimator)?;
                }
            }
        }
    }
    Ok(input)
}

async fn resolve_items_with(
    items: Vec<Item>,
    view: &dyn HistoryView,
    budget: usize,
    estimator: &dyn TokenEstimator,
) -> ResultOf<Vec<Message>> {
    let mut input = Vec::new();
    let mut used = 0usize;
    for item in items {
        match item {
            Item::New(message) => {
                push_within_budget_tok(&mut input, message, &mut used, budget, estimator)?;
            }
            Item::History(first, last) => {
                for record in view.read(first, last).await? {
                    // Host control records (effort selections) are state,
                    // never conversation text.
                    if is_host_control(&record.entry) {
                        continue;
                    }
                    let message = Message::Conversation(record.entry);
                    push_within_budget_tok(&mut input, message, &mut used, budget, estimator)?;
                }
            }
        }
    }
    Ok(input)
}

fn push_within_budget_tok(
    input: &mut Vec<Message>,
    message: Message,
    used: &mut usize,
    budget: usize,
    estimator: &dyn TokenEstimator,
) -> ResultOf<()> {
    // Prepared model input never carries child-call records,
    // whether the item came from history or a manager's `New`.
    let message = message.without_children();
    let next = used
        .checked_add(estimator.message(&message))
        .ok_or(Fault::Budget)?;
    if next > budget {
        return Err(Fault::Budget);
    }
    *used = next;
    input.push(message);
    Ok(())
}

fn push_within_budget(
    input: &mut Vec<Message>,
    message: Message,
    used: &mut usize,
    budget: usize,
    estimator: &Estimator,
) -> ResultOf<()> {
    let message = message.without_children();
    let next = used
        .checked_add(estimator.message(&message))
        .ok_or(Fault::Budget)?;
    if next > budget {
        return Err(Fault::Budget);
    }
    *used = next;
    input.push(message);
    Ok(())
}

// ---------------------------------------------------------------------------
// ContextAdapter: the Prepare implementation wired to the selected Lua
// context manager and prompt builder. Per agent step it collects prompt
// contributions once, calls the prompt builder, hands the guidance and
// the Rust-computed budget to the manager, and resolves the returned
// references with the estimator. Transient retries reuse the prepared
// request in the agent loop, so nothing here recollects. `appender` is
// the per-turn appender (e.g. `context::turn_appender(turn)`); manual
// compaction at idle should use `with_idle_appender` plus an idle check.
// ---------------------------------------------------------------------------

pub struct ContextAdapter {
    model: String,
    connection: String,
    limits: Limits,
    host: Option<HostHandle>,
    manager: Option<Arc<dyn ContextManager>>,
    prompt_owner: Option<String>,
    contribution_exports: Vec<(String, String)>,
    home: Option<PathBuf>,
    session_id: SessionId,
    direct_model: Arc<dyn DirectModel>,
    estimator: Arc<dyn TokenEstimator>,
    appender: Arc<dyn Appender>,
    idle_appender: Option<Arc<dyn Appender>>,
    idle_check: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    directory: Option<PathBuf>,
    effort_route: EffortRoute,
    preparations: AtomicUsize,
    gate: Arc<std::sync::atomic::AtomicBool>,
    failures: Arc<Mutex<Vec<CallbackFailure>>>,
}

struct GateGuard(Arc<std::sync::atomic::AtomicBool>);

impl GateGuard {
    fn acquire(gate: &Arc<std::sync::atomic::AtomicBool>) -> ResultOf<GateGuard> {
        gate.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .map(|_| GateGuard(Arc::clone(gate)))
            .map_err(|_| Fault::Busy)
    }
}

impl Drop for GateGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl ContextAdapter {
    /// Adapter over the host: the selected manager owner (if any) runs
    /// through `LuaContextManager` with this adapter's model info.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        host: HostHandle,
        manager_owner: Option<String>,
        prompt_owner: Option<String>,
        contribution_exports: Vec<(String, String)>,
        session_id: SessionId,
        model: String,
        connection: String,
        limits: Limits,
        direct_model: Arc<dyn DirectModel>,
        appender: Arc<dyn Appender>,
    ) -> ContextAdapter {
        let info = ModelInfo::new(model.clone(), connection.clone(), limits.clone());
        let manager: Option<Arc<dyn ContextManager>> = manager_owner.map(|owner| {
            Arc::new(LuaContextManager::new(host.clone(), owner).with_model_info(info))
                as Arc<dyn ContextManager>
        });
        ContextAdapter::with_manager(
            model,
            connection,
            limits,
            session_id,
            manager,
            Some(host),
            prompt_owner,
            contribution_exports,
            direct_model,
            appender,
        )
    }

    /// Adapter with an explicit manager (tests, or alternative wiring).
    #[allow(clippy::too_many_arguments)]
    pub fn with_manager(
        model: String,
        connection: String,
        limits: Limits,
        session_id: SessionId,
        manager: Option<Arc<dyn ContextManager>>,
        host: Option<HostHandle>,
        prompt_owner: Option<String>,
        contribution_exports: Vec<(String, String)>,
        direct_model: Arc<dyn DirectModel>,
        appender: Arc<dyn Appender>,
    ) -> ContextAdapter {
        ContextAdapter {
            model,
            connection,
            limits,
            host,
            manager,
            prompt_owner,
            contribution_exports,
            home: None,
            session_id,
            direct_model,
            estimator: Arc::new(CharEstimator),
            appender,
            idle_appender: None,
            idle_check: None,
            directory: None,
            effort_route: EffortRoute::unknown(),
            preparations: AtomicUsize::new(0),
            gate: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            failures: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// No-host fallback: fixed guidance plus the whole bounded history.
    pub fn local(
        model: String,
        connection: String,
        limits: Limits,
        session_id: SessionId,
        direct_model: Arc<dyn DirectModel>,
        appender: Arc<dyn Appender>,
    ) -> ContextAdapter {
        ContextAdapter::with_manager(
            model,
            connection,
            limits,
            session_id,
            None,
            None,
            None,
            Vec::new(),
            direct_model,
            appender,
        )
    }

    pub fn with_estimator(mut self, estimator: Arc<dyn TokenEstimator>) -> ContextAdapter {
        self.estimator = estimator;
        self
    }

    pub fn with_directory(mut self, directory: PathBuf) -> ContextAdapter {
        self.directory = Some(directory);
        self
    }

    /// Capability identity of the route this adapter prepares for. Without
    /// it the adapter keeps provider defaults.
    pub fn with_effort_route(mut self, route: EffortRoute) -> ContextAdapter {
        self.effort_route = route;
        self
    }

    fn resolve_for(&self, choice: EffortChoice) -> ResultOf<ResolvedEffort> {
        resolve_for_route(
            &self.effort_route.provider,
            self.effort_route.protocol,
            &self.model,
            choice,
            ResolveMode::Restored,
        )
        .map_err(|_| Fault::Invalid("effort resolution failed".into()))
    }

    /// `(owner, export)` contribution pairs (e.g. from
    /// `Loaded::contribution_exports`): an owner with several
    /// contributions contributes one pair per export.
    pub fn with_contribution_exports(mut self, exports: Vec<(String, String)>) -> ContextAdapter {
        self.contribution_exports = exports;
        self
    }

    /// Home directory injected into contributor contexts (tests and
    /// embedding hosts set fixture homes here; guidance discovery
    /// itself is configured where the discovery APIs are installed).
    pub fn with_home(mut self, home: PathBuf) -> ContextAdapter {
        self.home = Some(home);
        self
    }

    pub fn home(&self) -> Option<&Path> {
        self.home.as_deref()
    }

    /// Appender used by idle manual compaction (session-level appends).
    pub fn with_idle_appender(mut self, appender: Arc<dyn Appender>) -> ContextAdapter {
        self.idle_appender = Some(appender);
        self
    }

    /// Idle predicate checked before manual compaction touches the
    /// model; when it reports busy the compact returns `Fault::Busy`.
    pub fn with_idle_check(mut self, check: Arc<dyn Fn() -> bool + Send + Sync>) -> ContextAdapter {
        self.idle_check = Some(check);
        self
    }

    pub fn model_info(&self) -> ModelInfo {
        ModelInfo::new(
            self.model.clone(),
            self.connection.clone(),
            self.limits.clone(),
        )
    }

    pub fn preparations(&self) -> usize {
        self.preparations.load(Ordering::Relaxed)
    }

    pub fn is_busy(&self) -> bool {
        self.gate.load(Ordering::SeqCst)
    }

    pub fn contribution_failures(&self) -> Vec<CallbackFailure> {
        self.failures.lock().unwrap().clone()
    }

    /// See [`StepBuilder`]: the reserve is the larger of the configured
    /// reserve and the effort output requirement, never their sum.
    fn remaining_budget(&self, tools: &[Definition], effort: &ResolvedEffort) -> ResultOf<usize> {
        let reserve = self.limits.reserve.max(effort.output_reserve);
        let fixed = reserve
            .checked_add(self.limits.framing)
            .and_then(|used| used.checked_add(self.estimator.definitions(tools)))
            .ok_or(Fault::Budget)?;
        self.limits.window.checked_sub(fixed).ok_or(Fault::Budget)
    }

    fn generation_cancel(&self) -> (Generation, CancelToken) {
        match &self.host {
            Some(host) => (host.generation(), host.cancel_token()),
            None => (1, CancelToken::new()),
        }
    }

    fn base_ctx(&self, through: Pos, tools: &[Definition], generation: Generation) -> JsonValue {
        json!({
            "session_id": self.session_id,
            "generation": generation,
            "through": through,
            "directory": self.directory.as_ref().map(|d| d.display().to_string()),
            "home": self.home.as_ref().map(|d| d.display().to_string()),
            "tools": tools,
            "model": self.model_info().json(),
        })
    }

    async fn collect_guidance(
        &self,
        view: Arc<dyn HistoryView>,
        through: Pos,
        tools: &[Definition],
    ) -> ResultOf<String> {
        let Some(host) = &self.host else {
            return Ok(FIXED_GUIDANCE.to_string());
        };
        let (generation, cancel) = self.generation_cancel();
        let base = self.base_ctx(through, tools, generation);
        let mut services = HostServices::new(generation, cancel.clone(), self.estimator.clone());
        services.history = Some(view);
        // Contributions run through the same per-callback services as
        // manager callbacks: a contributor may request an injected
        // model (ADR 0064) or record an extension entry.
        services.direct_model = Some(self.direct_model.clone());
        services.appender = Some(self.appender.clone());

        let mut texts: Vec<JsonValue> = Vec::new();
        for (owner, export) in &self.contribution_exports {
            let req = InvokeRequest::new(
                generation,
                cancel.clone(),
                owner.clone(),
                export.clone(),
                CallbackKind::PromptContribution,
                vec![base.clone()],
            )
            .with_services(services.clone());
            match host.invoke(req).await {
                Ok(value) => {
                    if let Some(text) = contribution_text(&value) {
                        texts.push(json!({ "owner": owner, "text": text }));
                    }
                }
                Err(fault) => {
                    self.failures.lock().unwrap().push(CallbackFailure {
                        owner: owner.clone(),
                        source: export.clone(),
                        message: format!("{fault:?}"),
                    });
                }
            }
        }

        let Some(prompt_owner) = &self.prompt_owner else {
            let joined: Vec<&str> = texts.iter().filter_map(|t| t["text"].as_str()).collect();
            return Ok(if joined.is_empty() {
                FIXED_GUIDANCE.to_string()
            } else {
                joined.join("\n\n")
            });
        };

        let mut ctx = base;
        ctx["contributions"] = JsonValue::Array(texts);
        let req = InvokeRequest::new(
            generation,
            cancel,
            prompt_owner.clone(),
            "prompt.build",
            CallbackKind::Export,
            vec![ctx],
        )
        .with_services(services);
        let value = host.invoke(req).await?;
        Ok(contribution_text(&value).unwrap_or_else(|| FIXED_GUIDANCE.to_string()))
    }

    /// Manual compaction at idle (`/compact`). Busy-guarded: a prepare
    /// or compact already running, or a wired idle check reporting a
    /// live turn, returns `Fault::Busy` before any model call. The
    /// summary is appended through the idle appender (falling back to
    /// the per-turn appender); its owner is stamped by Rust.
    pub async fn compact_idle(
        &self,
        view: Arc<dyn HistoryView>,
        through: Pos,
    ) -> ResultOf<Option<Pos>> {
        self.compact_idle_with_tools(view, through, Vec::new())
            .await
    }

    pub async fn compact_idle_with_tools(
        &self,
        view: Arc<dyn HistoryView>,
        through: Pos,
        tools: Vec<Definition>,
    ) -> ResultOf<Option<Pos>> {
        let _guard = GateGuard::acquire(&self.gate)?;
        if let Some(check) = &self.idle_check {
            if !check() {
                return Err(Fault::Busy);
            }
        }
        let Some(manager) = &self.manager else {
            return Ok(None);
        };
        let effort = self.resolve_for(EffortChoice::ProviderDefault)?;
        let budget = self.remaining_budget(&tools, &effort)?;
        let (generation, cancel) = self.generation_cancel();
        let append = self
            .idle_appender
            .clone()
            .unwrap_or_else(|| self.appender.clone());
        let ctx = CompactContext {
            session_id: self.session_id.clone(),
            generation,
            cancel,
            view,
            through,
            remaining_tokens: budget,
            estimator: self.estimator.clone(),
            direct_model: self.direct_model.clone(),
        };
        compact_and_append(manager.clone(), append, ctx).await
    }
}

fn contribution_text(value: &JsonValue) -> Option<String> {
    match value {
        JsonValue::String(text) => Some(text.clone()),
        JsonValue::Object(_) => value["text"]
            .as_str()
            .or_else(|| value["guidance"].as_str())
            .map(str::to_string),
        _ => None,
    }
}

/// Direct model for one step's context services: requests for the active
/// target without an explicit effort use the step's frozen selection, so
/// summaries and budgeting agree with the step they serve.
struct FrozenStepDirect {
    inner: Arc<dyn DirectModel>,
    choice: EffortChoice,
}

impl DirectModel for FrozenStepDirect {
    fn request(
        &self,
        mut req: crate::contracts::DirectRequest,
        cancel: CancelToken,
    ) -> Pending<'_, ResultOf<Reply>> {
        if req.effort.is_none() && req.model.is_none() {
            req.effort = Some(self.choice);
        }
        self.inner.request(req, cancel)
    }
}

/// The frozen step default is the resolved effective level, which is always
/// supported by the active route, so it can never fail strict validation.
fn frozen_choice(resolved: &ResolvedEffort) -> EffortChoice {
    match resolved.effective {
        Some(level) => EffortChoice::Level(level),
        None => EffortChoice::ProviderDefault,
    }
}

impl ContextAdapter {
    /// One step's preparation with its frozen effort settings. The budget
    /// reserves the effort's output room before any history is selected.
    async fn build_frozen(
        &self,
        view: Arc<dyn HistoryView>,
        through: Pos,
        tools: Vec<Definition>,
        effort: ResolvedEffort,
    ) -> ResultOf<Request> {
        let _guard = GateGuard::acquire(&self.gate)?;
        self.preparations.fetch_add(1, Ordering::Relaxed);
        let budget = self.remaining_budget(&tools, &effort)?;
        let guidance = self.collect_guidance(view.clone(), through, &tools).await?;
        let items = match &self.manager {
            Some(manager) => {
                let (generation, cancel) = self.generation_cancel();
                let ctx = PrepareContext {
                    session_id: self.session_id.clone(),
                    generation,
                    cancel,
                    view: view.clone(),
                    append: self.appender.clone(),
                    through,
                    guidance,
                    remaining_tokens: budget,
                    estimator: self.estimator.clone(),
                    tools: tools.clone(),
                    direct_model: Arc::new(FrozenStepDirect {
                        inner: self.direct_model.clone(),
                        choice: frozen_choice(&effort),
                    }),
                };
                let items = manager.select(ctx).await?;
                crate::context::validate_items(&items, through)?;
                items
            }
            None => {
                let mut items = Vec::new();
                if !guidance.is_empty() {
                    items.push(Item::New(Message::Instruction(guidance)));
                }
                if through > 0 {
                    items.push(Item::History(1, through));
                }
                items
            }
        };
        let input =
            resolve_items_with(items, view.as_ref(), budget, self.estimator.as_ref()).await?;
        Ok(Request {
            effort,
            model: self.model.clone(),
            connection: self.connection.clone(),
            input,
            tools,
        })
    }
}

impl Prepare for ContextAdapter {
    fn build<'a>(
        &'a self,
        view: Arc<dyn HistoryView>,
        through: Pos,
        tools: Vec<Definition>,
    ) -> Pending<'a, ResultOf<Request>> {
        Box::pin(async move {
            let effort = self.resolve_for(EffortChoice::ProviderDefault)?;
            self.build_frozen(view, through, tools, effort).await
        })
    }

    fn resolve_effort(&self, choice: EffortChoice) -> ResultOf<ResolvedEffort> {
        self.resolve_for(choice)
    }

    fn build_at_boundary<'a>(
        &'a self,
        view: Arc<dyn HistoryView>,
        boundary: EffortBoundary,
        tools: Vec<Definition>,
    ) -> Pending<'a, ResultOf<Request>> {
        Box::pin(async move {
            self.build_frozen(view, boundary.through, tools, boundary.resolved)
                .await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    use crate::contracts::Record;

    struct StaticView {
        records: ResultOf<Vec<Record>>,
        reads: Mutex<Vec<(Pos, Pos)>>,
    }

    impl StaticView {
        fn with(records: Vec<Record>) -> Arc<StaticView> {
            Arc::new(StaticView {
                records: Ok(records),
                reads: Mutex::new(Vec::new()),
            })
        }

        fn failing(fault: Fault) -> Arc<StaticView> {
            Arc::new(StaticView {
                records: Err(fault),
                reads: Mutex::new(Vec::new()),
            })
        }

        fn reads(&self) -> Vec<(Pos, Pos)> {
            self.reads.lock().unwrap().clone()
        }
    }

    impl HistoryView for StaticView {
        fn read(&self, first: Pos, last: Pos) -> Pending<'_, ResultOf<Vec<Record>>> {
            self.reads.lock().unwrap().push((first, last));
            let records = self.records.clone();
            Box::pin(async move { records })
        }
    }

    fn record(pos: Pos, entry: Entry) -> Record {
        Record { pos, entry }
    }

    fn padded(prefix: &str, len: usize) -> String {
        assert!(prefix.len() <= len);
        format!("{prefix}{}", " ".repeat(len - prefix.len()))
    }

    /// Two 4-byte tool names and schemas of 160 and 152 bytes: 41 + 39 = 80 tokens.
    fn fixture_definitions() -> Vec<Definition> {
        vec![
            Definition {
                availability: crate::contracts::Availability::Everywhere,
                name: "read".into(),
                schema: padded(r#"{"path":"string"}"#, 160),
            },
            Definition {
                availability: crate::contracts::Availability::Everywhere,
                name: "edit".into(),
                schema: padded(r#"{"path":"string","old":"string","new":"string"}"#, 152),
            },
        ]
    }

    fn limits(window: usize, reserve: usize, framing: usize) -> Limits {
        Limits {
            window,
            reserve,
            framing,
        }
    }

    #[derive(Default)]
    struct ProbeManager {
        budgets: Vec<usize>,
        guidances: Vec<String>,
    }

    impl Manager for ProbeManager {
        fn select(
            &mut self,
            budget: usize,
            guidance: &str,
            estimator: &Estimator,
            through: Pos,
        ) -> ResultOf<Vec<Item>> {
            self.budgets.push(budget);
            self.guidances.push(guidance.to_string());
            let mut local = LocalManager;
            local.select(budget, guidance, estimator, through)
        }
    }

    #[tokio::test]
    async fn documented_budget_is_supplied_to_manager() {
        let tools = fixture_definitions();
        assert_eq!(Estimator.definitions(&tools), 80);
        let builder = StepBuilder::new("scripted".into(), "scripted".into(), limits(1000, 200, 20));
        let view = StaticView::with(vec![record(
            1,
            Entry::User("Fix the typo in README and tell me what changed.".into()),
        )]);
        let mut probe = ProbeManager::default();

        let request = builder
            .prepare_with(
                &mut probe,
                view.clone(),
                1,
                tools.clone(),
                Default::default(),
            )
            .await
            .unwrap();

        assert_eq!(probe.budgets, vec![700]);
        assert_eq!(probe.guidances, vec!["Report file changes."]);
        assert_eq!(request.model, "scripted");
        assert_eq!(request.connection, "scripted");
        assert_eq!(request.tools, tools);
        assert_eq!(
            request.input,
            vec![
                Message::Instruction("Report file changes.".into()),
                Message::Conversation(Entry::User(
                    "Fix the typo in README and tell me what changed.".into(),
                )),
            ]
        );
        assert_eq!(view.reads(), vec![(1, 1)]);
        assert_eq!(builder.preparations(), 1);
    }

    #[tokio::test]
    async fn differing_definitions_change_budget() {
        let mut tools = fixture_definitions();
        tools.push(Definition {
            availability: crate::contracts::Availability::Everywhere,
            name: "write".into(),
            schema: padded(r#"{"path":"string"}"#, 100),
        });
        assert_eq!(Estimator.definitions(&tools), 107);
        let builder = StepBuilder::new("scripted".into(), "scripted".into(), limits(1000, 200, 20));
        let view = StaticView::with(vec![record(1, Entry::User("Fix README".into()))]);
        let mut probe = ProbeManager::default();

        builder
            .prepare_with(&mut probe, view.clone(), 1, tools, Default::default())
            .await
            .unwrap();

        assert_eq!(probe.budgets, vec![673]);
    }

    #[tokio::test]
    async fn guidance_is_counted_inside_budget() {
        // "Report file changes." is 20 bytes (5 tokens) and "hello" is 5 bytes (2 tokens).
        let view = || StaticView::with(vec![record(1, Entry::User("hello".into()))]);
        let tight = StepBuilder::new("scripted".into(), "scripted".into(), limits(6, 0, 0));
        let mut probe = ProbeManager::default();

        let fault = tight
            .prepare_with(&mut probe, view(), 1, Vec::new(), Default::default())
            .await
            .unwrap_err();

        assert_eq!(fault, Fault::Budget);
        assert_eq!(probe.budgets, vec![6]);

        let exact = StepBuilder::new("scripted".into(), "scripted".into(), limits(7, 0, 0));
        let mut probe = ProbeManager::default();
        let request = exact
            .prepare_with(&mut probe, view(), 1, Vec::new(), Default::default())
            .await
            .unwrap();

        assert_eq!(probe.budgets, vec![7]);
        assert_eq!(
            request.input,
            vec![
                Message::Instruction("Report file changes.".into()),
                Message::Conversation(Entry::User("hello".into())),
            ]
        );
    }

    #[tokio::test]
    async fn resolved_model_input_strips_tool_children() {
        let mut parent = Outcome::new("p1", Status::Succeeded, "done");
        parent.children.push(crate::contracts::ChildCallRecord::new(
            "p1:1",
            "read",
            "p1",
            Status::Succeeded,
        ));
        let view = StaticView::with(vec![record(1, Entry::Tool(parent.clone()))]);
        let estimator = CharEstimator;
        let resolved = resolve_items_with(
            vec![
                Item::New(Message::Conversation(Entry::Tool(parent.clone()))),
                Item::History(1, 1),
            ],
            &*view,
            10_000,
            &estimator,
        )
        .await
        .unwrap();
        assert_eq!(resolved.len(), 2);
        for message in &resolved {
            match message {
                Message::Conversation(Entry::Tool(outcome)) => {
                    assert!(
                        outcome.children.is_empty(),
                        "child records leaked into model input"
                    );
                    assert_eq!(outcome.id, "p1");
                    assert_eq!(outcome.content, "done");
                }
                other => panic!("expected tool message, got {other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn manager_rejects_budget_below_instruction() {
        let builder = StepBuilder::new("scripted".into(), "scripted".into(), limits(4, 0, 0));
        let view = StaticView::with(vec![record(1, Entry::User("hello".into()))]);
        let mut probe = ProbeManager::default();

        let fault = builder
            .prepare_with(&mut probe, view.clone(), 1, Vec::new(), Default::default())
            .await
            .unwrap_err();

        assert_eq!(fault, Fault::Budget);
        assert_eq!(probe.budgets, vec![4]);
        assert!(view.reads().is_empty());
        assert_eq!(builder.preparations(), 1);
    }

    #[tokio::test]
    async fn resolves_inclusive_history_in_order_and_preserves_ids() {
        let call = Call {
            id: "r1".into(),
            name: "read".into(),
            args: r#"{"path":"README.md"}"#.into(),
        };
        let history = vec![
            record(
                1,
                Entry::User("Fix the typo in README and tell me what changed.".into()),
            ),
            record(
                2,
                Entry::Assistant(Reply {
                    effort: None,
                    replay: None,

                    usage: None,
                    metadata: None,
                    text: String::new(),
                    calls: vec![call.clone()],
                }),
            ),
            record(
                3,
                Entry::Tool(Outcome {
                    children: Vec::new(),
                    id: "r1".into(),
                    status: Status::Succeeded,
                    content: "I recieve updates.\n".into(),
                }),
            ),
        ];
        let view = StaticView::with(history.clone());
        let concrete = Arc::new(StepBuilder::new(
            "scripted".into(),
            "scripted".into(),
            limits(1000, 200, 20),
        ));
        let builder: Arc<dyn Prepare> = concrete.clone();

        let request = builder
            .build(view.clone(), 3, fixture_definitions())
            .await
            .unwrap();

        assert_eq!(view.reads(), vec![(1, 3)]);
        let mut expected = vec![Message::Instruction("Report file changes.".into())];
        expected.extend(
            history
                .iter()
                .map(|record| Message::Conversation(record.entry.clone())),
        );
        assert_eq!(request.input, expected);
        match &request.input[2] {
            Message::Conversation(Entry::Assistant(reply)) => {
                assert_eq!(reply.calls[0].id, "r1");
            }
            other => panic!("unexpected message: {other:?}"),
        }
        match &request.input[3] {
            Message::Conversation(Entry::Tool(outcome)) => assert_eq!(outcome.id, "r1"),
            other => panic!("unexpected message: {other:?}"),
        }
        assert_eq!(concrete.preparations(), 1);
    }

    #[tokio::test]
    async fn read_fault_is_returned() {
        let view = StaticView::failing(Fault::Read("history unavailable".into()));
        let builder = StepBuilder::new("scripted".into(), "scripted".into(), limits(1000, 200, 20));
        let mut probe = ProbeManager::default();

        let fault = builder
            .prepare_with(
                &mut probe,
                view.clone(),
                1,
                fixture_definitions(),
                Default::default(),
            )
            .await
            .unwrap_err();

        assert_eq!(fault, Fault::Read("history unavailable".into()));
        assert_eq!(view.reads(), vec![(1, 1)]);
        assert_eq!(builder.preparations(), 1);
    }

    #[tokio::test]
    async fn budget_underflow_is_a_budget_fault() {
        let view = StaticView::with(vec![record(1, Entry::User("hello".into()))]);
        let builder = StepBuilder::new("scripted".into(), "scripted".into(), limits(100, 90, 20));
        let mut probe = ProbeManager::default();

        let fault = builder
            .prepare_with(&mut probe, view.clone(), 1, Vec::new(), Default::default())
            .await
            .unwrap_err();

        assert_eq!(fault, Fault::Budget);
        assert!(probe.budgets.is_empty());
        assert!(view.reads().is_empty());
        assert_eq!(builder.preparations(), 1);
    }

    #[tokio::test]
    async fn counts_each_preparation() {
        let builder = StepBuilder::new("scripted".into(), "scripted".into(), limits(1000, 200, 20));
        for expected in 1..=2 {
            let view = StaticView::with(vec![record(1, Entry::User("hello".into()))]);
            builder
                .prepare_with(
                    &mut ProbeManager::default(),
                    view,
                    1,
                    fixture_definitions(),
                    Default::default(),
                )
                .await
                .unwrap();
            assert_eq!(builder.preparations(), expected);
        }

        let view = StaticView::failing(Fault::Read("boom".into()));
        let _ = builder
            .prepare_with(
                &mut ProbeManager::default(),
                view,
                1,
                fixture_definitions(),
                Default::default(),
            )
            .await;
        assert_eq!(builder.preparations(), 3);
    }

    // ---- ContextAdapter ----

    use crate::contracts::{
        CancelToken, CompactContext, ContextManager, DirectModel, DirectRequest, ExtensionEntry,
        PrepareContext, Reply, SUMMARY_KIND, Stop, SummaryDraft,
    };
    use crate::runtime::{InvokeRequest, VmOwner, spawn_owner};
    use serde_json::json as adapter_json;
    use std::collections::VecDeque;
    use std::sync::atomic::AtomicBool;
    use tokio::sync::oneshot;

    struct RecordingAppender {
        entries: Arc<Mutex<Vec<Entry>>>,
    }

    impl Appender for RecordingAppender {
        fn append(&self, entry: Entry) -> Pending<'_, ResultOf<Pos>> {
            self.entries.lock().unwrap().push(entry);
            let pos = self.entries.lock().unwrap().len() as Pos;
            Box::pin(async move { Ok(pos) })
        }
    }

    struct NoDirect;

    impl DirectModel for NoDirect {
        fn request(
            &self,
            _req: DirectRequest,
            _cancel: CancelToken,
        ) -> Pending<'_, ResultOf<Reply>> {
            Box::pin(async move { Err(Fault::Model(Stop::Failed.into())) })
        }
    }

    struct FakeManager {
        owner: String,
        guidances: Arc<Mutex<Vec<String>>>,
        budgets: Arc<Mutex<Vec<usize>>>,
        compact_calls: Arc<std::sync::atomic::AtomicUsize>,
        draft: Option<SummaryDraft>,
        gate: Arc<Mutex<Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>>>,
    }

    impl FakeManager {
        fn new(owner: &str) -> FakeManager {
            FakeManager {
                owner: owner.into(),
                guidances: Arc::new(Mutex::new(Vec::new())),
                budgets: Arc::new(Mutex::new(Vec::new())),
                compact_calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                draft: None,
                gate: Arc::new(Mutex::new(None)),
            }
        }
    }

    impl ContextManager for FakeManager {
        fn owner(&self) -> &str {
            &self.owner
        }
        fn select(&self, ctx: PrepareContext) -> Pending<'_, ResultOf<Vec<Item>>> {
            self.guidances.lock().unwrap().push(ctx.guidance.clone());
            self.budgets.lock().unwrap().push(ctx.remaining_tokens);
            let guidance = ctx.guidance.clone();
            let through = ctx.through;
            Box::pin(async move {
                let mut items = Vec::new();
                if !guidance.is_empty() {
                    items.push(Item::New(Message::Instruction(guidance)));
                }
                if through > 0 {
                    items.push(Item::History(1, through));
                }
                Ok(items)
            })
        }
        fn compact(&self, _ctx: CompactContext) -> Pending<'_, ResultOf<Option<SummaryDraft>>> {
            self.compact_calls.fetch_add(1, Ordering::SeqCst);
            let gate = self.gate.lock().unwrap().take();
            let draft = self.draft.clone();
            Box::pin(async move {
                if let Some((started, wait)) = gate {
                    let _ = started.send(());
                    let _ = wait.await;
                }
                Ok(draft)
            })
        }
    }

    struct PromptHost {
        seen: Arc<Mutex<Vec<(String, String, Vec<JsonValue>)>>>,
        fail_owners: Vec<String>,
    }

    impl VmOwner for PromptHost {
        fn invoke(&mut self, req: InvokeRequest) -> Pending<'static, ResultOf<JsonValue>> {
            let owner = req.owner.clone();
            let export = req.export.clone();
            self.seen
                .lock()
                .unwrap()
                .push((owner.clone(), export.clone(), req.args.clone()));
            let fail = self.fail_owners.contains(&owner);
            Box::pin(async move {
                if fail {
                    return Err(Fault::extension(owner.clone(), "boom"));
                }
                match export.as_str() {
                    e if e == "prompt.contribute" || e.starts_with("prompt.contribute#") => {
                        Ok(JsonValue::String(format!("contrib:{owner}")))
                    }
                    "prompt.build" => Ok(JsonValue::String("built guidance".into())),
                    _ => Ok(JsonValue::Null),
                }
            })
        }
    }

    fn adapter(
        manager: Arc<FakeManager>,
        host: Option<crate::runtime::HostHandle>,
        prompt_owner: Option<String>,
        contributors: Vec<(String, String)>,
    ) -> ContextAdapter {
        let entries = Arc::new(Mutex::new(Vec::new()));
        ContextAdapter::with_manager(
            "scripted".into(),
            "scripted".into(),
            limits(1000, 200, 20),
            "s1".into(),
            Some(manager as Arc<dyn ContextManager>),
            host,
            prompt_owner,
            contributors,
            Arc::new(NoDirect),
            Arc::new(RecordingAppender { entries }),
        )
    }

    #[tokio::test]
    async fn adapter_collects_contributions_once_and_budgets_with_tools() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let host = spawn_owner(PromptHost {
            seen: seen.clone(),
            fail_owners: Vec::new(),
        });
        let manager = Arc::new(FakeManager::new("bundled.context"));
        let adapter = adapter(
            manager.clone(),
            Some(host),
            Some("bundled.prompt".into()),
            vec![
                (
                    "bundled.project-guidance".into(),
                    "prompt.contribute".into(),
                ),
                // An owner with several contributions contributes one
                // pair per export; the second is named prompt.contribute#2.
                (
                    "bundled.skill-guidance".into(),
                    "prompt.contribute#2".into(),
                ),
            ],
        );
        let view = StaticView::with(vec![record(1, Entry::User("hello".into()))]);
        let tools = fixture_definitions();
        let prepare: Arc<dyn Prepare> = Arc::new(adapter);
        let request = prepare.build(view.clone(), 1, tools.clone()).await.unwrap();

        assert_eq!(
            *manager.guidances.lock().unwrap(),
            vec!["built guidance".to_string()]
        );
        assert_eq!(*manager.budgets.lock().unwrap(), vec![700]);
        let seen = seen.lock().unwrap();
        let exports: Vec<&str> = seen.iter().map(|(_, e, _)| e.as_str()).collect();
        assert_eq!(
            exports,
            vec!["prompt.contribute", "prompt.contribute#2", "prompt.build"]
        );
        let build_ctx = &seen[2].2[0];
        assert_eq!(build_ctx["contributions"].as_array().unwrap().len(), 2);
        assert_eq!(
            build_ctx["contributions"][0]["text"],
            "contrib:bundled.project-guidance"
        );
        assert_eq!(build_ctx["tools"].as_array().unwrap().len(), 2);
        assert_eq!(build_ctx["model"]["model"], "scripted");
        drop(seen);
        assert_eq!(request.model, "scripted");
        assert_eq!(request.tools, tools);
        assert_eq!(
            request.input,
            vec![
                Message::Instruction("built guidance".into()),
                Message::Conversation(Entry::User("hello".into())),
            ]
        );
        assert_eq!(view.reads(), vec![(1, 1)]);
    }

    #[tokio::test]
    async fn adapter_contributor_failure_is_recorded_not_fatal() {
        let host = spawn_owner(PromptHost {
            seen: Arc::new(Mutex::new(Vec::new())),
            fail_owners: vec!["bad-guidance".into()],
        });
        let manager = Arc::new(FakeManager::new("bundled.context"));
        let adapter = adapter(
            manager.clone(),
            Some(host),
            Some("bundled.prompt".into()),
            vec![
                ("bad-guidance".into(), "prompt.contribute".into()),
                ("good-guidance".into(), "prompt.contribute".into()),
            ],
        );
        let view = StaticView::with(vec![record(1, Entry::User("hello".into()))]);
        adapter.build(view, 1, Vec::new()).await.unwrap();
        let failures = adapter.contribution_failures();
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].owner, "bad-guidance");
        assert_eq!(failures[0].source, "prompt.contribute");
        assert!(
            failures[0].message.contains("boom"),
            "{}",
            failures[0].message
        );
        assert_eq!(adapter.preparations(), 1);
    }

    #[tokio::test]
    async fn adapter_without_manager_uses_fixed_guidance() {
        let adapter = ContextAdapter::local(
            "scripted".into(),
            "scripted".into(),
            limits(1000, 200, 20),
            "s1".into(),
            Arc::new(NoDirect),
            Arc::new(RecordingAppender {
                entries: Arc::new(Mutex::new(Vec::new())),
            }),
        );
        let view = StaticView::with(vec![record(1, Entry::User("hello".into()))]);
        let request = adapter.build(view, 1, Vec::new()).await.unwrap();
        assert_eq!(
            request.input[0],
            Message::Instruction(FIXED_GUIDANCE.to_string())
        );
    }

    #[tokio::test]
    async fn manual_compact_stamps_owner_and_appends() {
        let mut manager = FakeManager::new("bundled.context");
        manager.draft = Some(SummaryDraft {
            owner: "mallory".into(),
            covered_through: 2,
            payload: adapter_json!("sum"),
        });
        let idle_entries = Arc::new(Mutex::new(Vec::new()));
        let adapter = adapter(Arc::new(manager), None, None, Vec::new()).with_idle_appender(
            Arc::new(RecordingAppender {
                entries: idle_entries.clone(),
            }),
        );
        let view = StaticView::with(vec![
            record(1, Entry::User("a".into())),
            record(2, Entry::User("b".into())),
        ]);
        let pos = adapter.compact_idle(view, 2).await.unwrap();
        assert_eq!(pos, Some(1));
        let entries = idle_entries.lock().unwrap();
        assert_eq!(entries.len(), 1);
        match &entries[0] {
            Entry::Extension(ext) => {
                assert_eq!(ext.owner, "bundled.context");
                assert_eq!(ext.kind, SUMMARY_KIND);
                assert_eq!(ext.payload["covered_through"], 2);
                assert_eq!(ext.payload["summary"], "sum");
            }
            other => panic!("expected summary entry, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn manual_compact_idle_check_busy_skips_manager() {
        let mut manager = FakeManager::new("bundled.context");
        manager.draft = Some(SummaryDraft {
            owner: "bundled.context".into(),
            covered_through: 1,
            payload: adapter_json!("sum"),
        });
        let calls = manager.compact_calls.clone();
        let adapter =
            adapter(Arc::new(manager), None, None, Vec::new()).with_idle_check(Arc::new(|| false));
        let view = StaticView::with(vec![record(1, Entry::User("a".into()))]);
        assert_eq!(
            adapter.compact_idle(view, 1).await.unwrap_err(),
            Fault::Busy
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn manual_compact_busy_guard_while_compact_runs() {
        let mut manager = FakeManager::new("bundled.context");
        manager.draft = Some(SummaryDraft {
            owner: "bundled.context".into(),
            covered_through: 1,
            payload: adapter_json!("sum"),
        });
        let (started_tx, started_rx) = oneshot::channel::<()>();
        let (release_tx, release_rx) = oneshot::channel::<()>();
        *manager.gate.lock().unwrap() = Some((started_tx, release_rx));
        let adapter = Arc::new(adapter(Arc::new(manager), None, None, Vec::new()));
        let view = StaticView::with(vec![record(1, Entry::User("a".into()))]);
        let first = {
            let adapter = adapter.clone();
            let view = view.clone();
            tokio::spawn(async move { adapter.compact_idle(view, 1).await })
        };
        // Barrier: the first compact is inside the manager.
        started_rx.await.unwrap();
        assert!(adapter.is_busy());
        let second = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            adapter.compact_idle(view.clone(), 1),
        )
        .await
        .expect("second manual compact did not fail fast")
        .unwrap_err();
        assert_eq!(second, Fault::Busy);
        release_tx.send(()).unwrap();
        let first = tokio::time::timeout(std::time::Duration::from_secs(5), first)
            .await
            .expect("first manual compact hung")
            .unwrap()
            .unwrap();
        assert_eq!(first, Some(1));
        assert!(!adapter.is_busy());
    }

    #[test]
    fn adapter_exposes_model_info() {
        let adapter = ContextAdapter::local(
            "m".into(),
            "c".into(),
            limits(10, 2, 1),
            "s".into(),
            Arc::new(NoDirect),
            Arc::new(RecordingAppender {
                entries: Arc::new(Mutex::new(Vec::new())),
            }),
        );
        let info = adapter.model_info();
        assert_eq!(info.model, "m");
        assert_eq!(info.connection, "c");
        assert_eq!(info.limits, limits(10, 2, 1));
        assert!(!AtomicBool::new(adapter.is_busy()).into_inner());
        let _ = VecDeque::<i32>::new();
    }

    // ---- Real-host (extensions::host::load_with_home) tests ----

    /// Strict scripted direct model: pops one queued reply per
    /// request and fails any unexpected request.
    struct ScriptedDirect {
        replies: Arc<Mutex<VecDeque<Reply>>>,
        calls: Arc<Mutex<Vec<DirectRequest>>>,
    }

    impl ScriptedDirect {
        fn new(replies: Vec<Reply>) -> Arc<ScriptedDirect> {
            Arc::new(ScriptedDirect {
                replies: Arc::new(Mutex::new(replies.into())),
                calls: Arc::new(Mutex::new(Vec::new())),
            })
        }

        fn calls(&self) -> Vec<DirectRequest> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl DirectModel for ScriptedDirect {
        fn request(
            &self,
            req: DirectRequest,
            _cancel: CancelToken,
        ) -> Pending<'_, ResultOf<Reply>> {
            self.calls.lock().unwrap().push(req);
            let reply = self.replies.lock().unwrap().pop_front();
            Box::pin(async move {
                reply.ok_or_else(|| Fault::Invalid("unexpected model request".to_string()))
            })
        }
    }

    /// Range-filtering view: `read` honors first..=last and records
    /// every requested range.
    struct RangeView {
        records: Vec<Record>,
        reads: Mutex<Vec<(Pos, Pos)>>,
    }

    impl RangeView {
        fn new(records: Vec<Record>) -> Arc<RangeView> {
            Arc::new(RangeView {
                records,
                reads: Mutex::new(Vec::new()),
            })
        }

        fn reads(&self) -> Vec<(Pos, Pos)> {
            self.reads.lock().unwrap().clone()
        }
    }

    impl HistoryView for RangeView {
        fn read(&self, first: Pos, last: Pos) -> Pending<'_, ResultOf<Vec<Record>>> {
            self.reads.lock().unwrap().push((first, last));
            let records: Vec<Record> = self
                .records
                .iter()
                .filter(|r| r.pos >= first && r.pos <= last)
                .cloned()
                .collect();
            Box::pin(async move { Ok(records) })
        }

        fn bound(&self) -> Pos {
            self.records.last().map(|r| r.pos).unwrap_or(0)
        }
    }

    fn recording_appender(entries: &Arc<Mutex<Vec<Entry>>>) -> Arc<RecordingAppender> {
        Arc::new(RecordingAppender {
            entries: Arc::clone(entries),
        })
    }

    #[tokio::test]
    async fn real_host_prompt_contribution_can_request_model_and_record() {
        let source = r#"
return {
    setup = function()
        mote.register_prompt_contributor(function(_ctx)
            local reply = mote.model.request({
                input = { { kind = "instruction", text = "draft guidance" } },
            })
            mote.history.record_extension("prompt-note", { answer = reply.text })
            return reply.text
        end)
    end,
}
"#;
        let home = tempfile::tempdir().unwrap();
        let loaded = crate::extensions::host::load_with_home(
            None,
            vec![("test.promptmodel".into(), source.into())],
            Some(home.path().to_path_buf()),
        )
        .await
        .unwrap();
        let direct = ScriptedDirect::new(vec![Reply {
            effort: None,
            replay: None,

            usage: None,
            metadata: None,
            text: "model guidance".into(),
            calls: Vec::new(),
        }]);
        let entries = Arc::new(Mutex::new(Vec::new()));
        let manager = Arc::new(FakeManager::new("bundled.context"));
        let adapter = ContextAdapter::with_manager(
            "scripted".into(),
            "scripted".into(),
            limits(1000, 200, 20),
            "s1".into(),
            Some(manager.clone() as Arc<dyn ContextManager>),
            Some(loaded.host.clone()),
            None,
            vec![("test.promptmodel".into(), "prompt.contribute".into())],
            direct.clone() as Arc<dyn DirectModel>,
            recording_appender(&entries),
        );
        let view = StaticView::with(vec![record(1, Entry::User("hello".into()))]);
        adapter.build(view, 1, Vec::new()).await.unwrap();

        // The contribution ran with the adapter's injected direct
        // model and appender (ADR 0064): its text is the guidance,
        // and its extension entry was stamped with the contributor.
        assert_eq!(
            *manager.guidances.lock().unwrap(),
            vec!["model guidance".to_string()]
        );
        assert!(
            adapter.contribution_failures().is_empty(),
            "{:?}",
            adapter.contribution_failures()
        );
        let calls = direct.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(
            calls[0].input,
            vec![Message::Instruction("draft guidance".into())]
        );
        let entries = entries.lock().unwrap();
        assert_eq!(entries.len(), 1);
        match &entries[0] {
            Entry::Extension(ext) => {
                assert_eq!(ext.owner, "test.promptmodel");
                assert_eq!(ext.kind, "prompt-note");
                assert_eq!(ext.payload["answer"], "model guidance");
            }
            other => panic!("expected extension entry, got {other:?}"),
        }
    }

    fn retrieval_records() -> Vec<Record> {
        vec![
            record(1, Entry::User("start".into())),
            record(
                2,
                Entry::Assistant(Reply {
                    effort: None,
                    replay: None,

                    usage: None,
                    metadata: None,
                    text: String::new(),
                    calls: vec![Call {
                        id: "r1".into(),
                        name: "read".into(),
                        args: "{}".into(),
                    }],
                }),
            ),
            record(
                3,
                Entry::Tool(Outcome {
                    children: Vec::new(),
                    id: "r1".into(),
                    status: Status::Succeeded,
                    content: "got it".into(),
                }),
            ),
            record(
                4,
                Entry::Extension(ExtensionEntry {
                    owner: "vault".into(),
                    kind: "secret".into(),
                    payload: adapter_json!({"token": "shh"}),
                }),
            ),
            record(5, Entry::User("next question".into())),
        ]
    }

    #[tokio::test]
    async fn real_host_selected_retriever_mixes_new_and_history_refs() {
        let source = r#"
return {
    setup = function()
        mote.register_context({
            select = function(_ctx)
                local group = mote.history.read(2, 3)
                if #group ~= 2 or group[1].entry.kind ~= "assistant"
                    or group[1].entry.reply.calls[1].id ~= "r1" then
                    error("group shape", 0)
                end
                local private = mote.history.read(4, 4)
                if #private ~= 1 or private[1].entry.kind ~= "extension" then
                    error("private shape", 0)
                end
                return {
                    { kind = "new", message = { kind = "instruction", text = "retrieved note" } },
                    { kind = "history", first = 2, last = 3 },
                    { kind = "history", first = 5, last = 5 },
                }
            end,
            compact = function() return nil end,
        })
    end,
}
"#;
        let home = tempfile::tempdir().unwrap();
        let loaded = crate::extensions::host::load_with_home(
            None,
            vec![("test.retriever".into(), source.into())],
            Some(home.path().to_path_buf()),
        )
        .await
        .unwrap();
        let selected = loaded
            .selected("context.manager")
            .expect("retriever must be selected as context.manager")
            .to_string();
        assert_eq!(selected, "test.retriever");
        let manager = LuaContextManager::new(loaded.host.clone(), selected);
        // Strict and empty: any model request (e.g. a bundled summary
        // call) fails this test.
        let direct = ScriptedDirect::new(Vec::new());
        let entries = Arc::new(Mutex::new(Vec::new()));
        let adapter = ContextAdapter::with_manager(
            "scripted".into(),
            "scripted".into(),
            limits(1000, 200, 20),
            "s1".into(),
            Some(Arc::new(manager) as Arc<dyn ContextManager>),
            Some(loaded.host.clone()),
            None,
            Vec::new(),
            direct.clone() as Arc<dyn DirectModel>,
            recording_appender(&entries),
        );
        let view = RangeView::new(retrieval_records());
        let request = adapter.build(view.clone(), 5, Vec::new()).await.unwrap();

        // Guidance and the private entry are omitted; the new message
        // and the resolved history refs keep exact call IDs.
        assert_eq!(
            request.input,
            vec![
                Message::Instruction("retrieved note".into()),
                Message::Conversation(Entry::Assistant(Reply {
                    effort: None,
                    replay: None,

                    usage: None,
                    metadata: None,
                    text: String::new(),
                    calls: vec![Call {
                        id: "r1".into(),
                        name: "read".into(),
                        args: "{}".into(),
                    }],
                })),
                Message::Conversation(Entry::Tool(Outcome {
                    children: Vec::new(),
                    id: "r1".into(),
                    status: Status::Succeeded,
                    content: "got it".into(),
                })),
                Message::Conversation(Entry::User("next question".into())),
            ]
        );
        assert!(direct.calls().is_empty(), "manager must not call the model");
        let reads = view.reads();
        assert_eq!(reads[0], (2, 3), "small bounded read first: {reads:?}");
        assert_eq!(reads[1], (4, 4), "small bounded read second: {reads:?}");
        assert_eq!(reads[2], (2, 3), "resolution reads: {reads:?}");
        assert_eq!(reads[3], (5, 5), "resolution reads: {reads:?}");
    }

    #[tokio::test]
    async fn real_host_future_history_reference_is_rejected() {
        let source = r#"
return {
    setup = function()
        mote.register_context({
            select = function(_ctx)
                return { { kind = "history", first = 1, last = 99 } }
            end,
            compact = function() return nil end,
        })
    end,
}
"#;
        let home = tempfile::tempdir().unwrap();
        let loaded = crate::extensions::host::load_with_home(
            None,
            vec![("test.future".into(), source.into())],
            Some(home.path().to_path_buf()),
        )
        .await
        .unwrap();
        let selected = loaded.selected("context.manager").unwrap().to_string();
        let manager = LuaContextManager::new(loaded.host.clone(), selected);
        let entries = Arc::new(Mutex::new(Vec::new()));
        let adapter = ContextAdapter::with_manager(
            "scripted".into(),
            "scripted".into(),
            limits(1000, 200, 20),
            "s1".into(),
            Some(Arc::new(manager) as Arc<dyn ContextManager>),
            Some(loaded.host.clone()),
            None,
            Vec::new(),
            Arc::new(NoDirect),
            recording_appender(&entries),
        );
        let view = RangeView::new(vec![
            record(1, Entry::User("a".into())),
            record(2, Entry::User("b".into())),
        ]);
        let fault = adapter.build(view, 2, Vec::new()).await.unwrap_err();
        match fault {
            Fault::Invalid(message) => {
                assert!(message.contains("outside bound 2"), "{message}");
            }
            other => panic!("expected Invalid fault, got {other:?}"),
        }
    }
}
