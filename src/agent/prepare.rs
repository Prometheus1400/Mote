use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::agent::context::{LuaContextManager, ModelInfo, compact_and_append};
use crate::contracts::{
    AgentMessage, Appender, Call, CancelToken, CharEstimator, ChildCallRecord, Chip,
    CompactContext, ContextManager, Definition, DirectModel, Entry, ExtensionEntry, Fault,
    Generation, HistoryView, Image, Item, JsonValue, Limits, Message, MessageDisplay, Outcome,
    Page, PrepareContext, ProviderMetadata, ProviderReplay, Record, SessionId, Source,
    TokenEstimator, UserText, is_host_control,
};
use crate::extensions::runtime::{CallbackKind, HostHandle, HostServices, InvokeRequest};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::contracts::{EffortBoundary, Pending, Pos, Prepare, Reply, Request, ResultOf};
use crate::extensions::host::prompt::PromptContributor;
use crate::extensions::host::{ReportFailure, callback_error};
use crate::providers::EffortRoute;
use crate::providers::effort::{EffortChoice, ResolvedEffort};
use crate::user_shell::ShellRecord;

const FIXED_GUIDANCE: &str = "Report file changes.";

/// Resolve a manager's selection into model input within `budget`.
/// Adjacent references share one read, so selecting history entry by entry
/// costs the store no more than selecting it as a range.
async fn resolve_items(
    items: Vec<Item>,
    view: &dyn HistoryView,
    budget: usize,
    estimate: &(dyn Fn(&Message) -> usize + Send + Sync),
) -> ResultOf<Vec<Message>> {
    let mut input = Vec::with_capacity(items.len());
    let mut used = 0usize;
    let mut pending: VecDeque<Record> = VecDeque::new();
    let ends = read_ends(&items);
    let mut covered = 0;
    for (item, end) in items.into_iter().zip(ends) {
        let (first, last, prefix) = match item {
            Item::New(message) => {
                push_within_budget(&mut input, message, &mut used, budget, estimate)?;
                continue;
            }
            Item::History(first, last) => (first, last, None),
            Item::Prefixed(pos, prefix) => (pos, pos, Some(prefix)),
        };
        if pending.is_empty() || first != covered + 1 {
            pending.clear();
            pending = view.read(first, end).await?.into();
        }
        covered = last;
        while pending.front().is_some_and(|record| record.pos <= last) {
            let mut entry = pending.pop_front().expect("checked front").entry;
            // Host control records (effort selections) are state,
            // never conversation text.
            if is_host_control(&entry) {
                continue;
            }
            // A shell command is conversation, so it takes a prefix.
            if let Some(run) = ShellRecord::from_entry(&entry) {
                entry = Entry::User(run.model_text().into());
            }
            if let Some(prefix) = &prefix {
                match &mut entry {
                    Entry::User(text) => text.text.insert_str(0, prefix),
                    Entry::Message(message) => message.text.insert_str(0, prefix),
                    Entry::Assistant(reply) => reply.text.insert_str(0, prefix),
                    Entry::Tool(outcome) => outcome.content.insert_str(0, prefix),
                    Entry::Extension(_) => {
                        return Err(Fault::Invalid(format!(
                            "history entry {first} has no conversation text to prefix"
                        )));
                    }
                }
            }
            let message = Message::Conversation(entry);
            push_within_budget(&mut input, message, &mut used, budget, estimate)?;
        }
    }
    Ok(input)
}

/// The last position each item's read should reach: its own end, extended
/// over the references that directly continue it.
fn read_ends(items: &[Item]) -> Vec<Pos> {
    let mut ends = vec![0; items.len()];
    let mut following: Option<(Pos, Pos)> = None;
    for (index, item) in items.iter().enumerate().rev() {
        following = match item {
            Item::New(_) => None,
            Item::History(first, last) => Some((*first, *last)),
            Item::Prefixed(pos, _) => Some((*pos, *pos)),
        }
        .map(|(first, last)| match following {
            Some((next, end)) if next == last + 1 => (first, end),
            _ => (first, last),
        });
        ends[index] = following.map_or(0, |(_, end)| end);
    }
    ends
}

fn push_within_budget(
    input: &mut Vec<Message>,
    message: Message,
    used: &mut usize,
    budget: usize,
    estimate: &(dyn Fn(&Message) -> usize + Send + Sync),
) -> ResultOf<()> {
    // Prepared model input never carries child-call records,
    // whether the item came from history or a manager's `New`.
    let message = message.for_model();
    let next = used.checked_add(estimate(&message)).ok_or(Fault::Budget)?;
    if next > budget {
        return Err(Fault::Budget);
    }
    *used = next;
    input.push(message);
    Ok(())
}

/// Where the calls and results of model input do not pair up. A provider
/// refuses such a request without saying who made it.
#[derive(Debug, PartialEq, thiserror::Error)]
enum SplitCall {
    #[error("tool call {0:?} has no result in the request")]
    Unanswered(String),
    #[error("the request has a result for tool call {0:?} without the call")]
    Orphan(String),
    #[error("the request has two results for tool call {0:?}")]
    Duplicate(String),
    #[error("two tool calls of one reply in the request have the ID {0:?}")]
    SharedId(String),
}

/// Each call of a reply takes one result before the next user, agent or
/// assistant message. IDs are unique within that one reply, and a later one may
/// use them again. Instructions and extension entries split nothing:
/// adapters join instructions into the system prompt and send no extension
/// entry.
fn check_call_pairs(input: &[Message]) -> Result<(), SplitCall> {
    // The current reply's calls, by ID: `true` once a result has answered it.
    let mut answers: HashMap<&str, bool> = HashMap::new();
    let mut calls: &[Call] = &[];
    for message in input {
        let Message::Conversation(entry) = message else {
            continue;
        };
        match entry {
            Entry::Tool(outcome) => match answers.get_mut(outcome.id.as_str()) {
                None => return Err(SplitCall::Orphan(outcome.id.clone())),
                Some(answered) if *answered => {
                    return Err(SplitCall::Duplicate(outcome.id.clone()));
                }
                Some(answered) => *answered = true,
            },
            Entry::User(_) | Entry::Message(_) | Entry::Assistant(_) => {
                all_answered(calls, &answers)?;
                answers.clear();
                calls = match entry {
                    Entry::Assistant(reply) => &reply.calls,
                    _ => &[],
                };
                for call in calls {
                    if answers.insert(call.id.as_str(), false).is_some() {
                        return Err(SplitCall::SharedId(call.id.clone()));
                    }
                }
            }
            Entry::Extension(_) => {}
        }
    }
    all_answered(calls, &answers)
}

/// Names the first call of a reply, in reply order, that no result answered.
fn all_answered(calls: &[Call], answers: &HashMap<&str, bool>) -> Result<(), SplitCall> {
    match calls
        .iter()
        .find(|call| answers.get(call.id.as_str()) == Some(&false))
    {
        Some(call) => Err(SplitCall::Unanswered(call.id.clone())),
        None => Ok(()),
    }
}

/// About how much memory the records one adapter keeps for later steps may
/// take. It is counted in bytes, not in the model's tokens: those leave out
/// thinking and provider replay, which can be far larger than the reply.
const RECORD_CACHE_BYTES: usize = 16 * 1024 * 1024;

/// About how much memory a record takes. Every field is named, so that a new
/// one has to be counted here too.
fn retained_bytes(record: &Record) -> usize {
    let Record { pos: _, entry } = record;
    size_of::<Record>()
        + match entry {
            Entry::User(UserText { text, chips }) => {
                text.len()
                    + items_bytes(
                        chips,
                        |Chip {
                             at: _,
                             len: _,
                             label,
                         }| label.len(),
                    )
            }
            Entry::Message(AgentMessage {
                from,
                text,
                display,
            }) => {
                let display = display.as_ref().map_or(0, |display| {
                    let MessageDisplay {
                        title,
                        status: _,
                        body,
                        tail: _,
                    } = display;
                    title.as_ref().map_or(0, String::len) + body.as_ref().map_or(0, String::len)
                });
                from.len() + text.len() + display
            }
            Entry::Assistant(reply) => reply_bytes(reply),
            Entry::Tool(Outcome {
                id,
                status: _,
                content,
                images,
                children,
            }) => {
                let images = items_bytes(images, |image| {
                    let Image {
                        sha256,
                        media_type,
                        width: _,
                        height: _,
                        bytes: _,
                        data,
                    } = image;
                    sha256.len() + media_type.len() + data.as_ref().map_or(0, |data| data.len())
                });
                let children = items_bytes(children, |child| {
                    let ChildCallRecord {
                        id,
                        name,
                        parent,
                        status: _,
                    } = child;
                    id.len() + name.len() + parent.len()
                });
                id.len() + content.len() + images + children
            }
            Entry::Extension(ExtensionEntry {
                owner,
                kind,
                payload,
            }) => owner.len() + kind.len() + json_bytes(payload),
        }
}

fn reply_bytes(reply: &Reply) -> usize {
    let Reply {
        text,
        thinking,
        sources,
        effort,
        replay,
        calls,
        usage: _,
        metadata,
    } = reply;
    let sources = items_bytes(sources, |Source { url, title }| url.len() + title.len());
    let effort = effort.as_ref().map_or(0, |effort| {
        let ResolvedEffort {
            requested: _,
            effective: _,
            native: _,
            output_reserve: _,
            adjustment,
        } = &**effort;
        size_of::<ResolvedEffort>() + adjustment.as_ref().map_or(0, String::len)
    });
    let replay = replay.as_ref().map_or(0, |replay| {
        let ProviderReplay {
            version: _,
            provider,
            connection,
            model,
            payload,
        } = &**replay;
        size_of::<ProviderReplay>()
            + provider.len()
            + connection.len()
            + model.len()
            + items_bytes(payload, json_bytes)
    });
    let calls = items_bytes(calls, |Call { id, name, args }| {
        id.len() + name.len() + args.len()
    });
    let metadata = metadata.as_ref().map_or(0, |metadata| {
        let ProviderMetadata {
            provider,
            model,
            connection,
            response_id,
        } = &**metadata;
        size_of::<ProviderMetadata>()
            + provider.len()
            + model.len()
            + connection.len()
            + response_id.as_ref().map_or(0, String::len)
    });
    text.len() + thinking.len() + sources + effort + replay + calls + metadata
}

/// A list's items and what each of them holds elsewhere.
fn items_bytes<T>(items: &[T], held: impl Fn(&T) -> usize) -> usize {
    items.iter().map(|item| size_of::<T>() + held(item)).sum()
}

/// What a JSON value holds besides itself.
fn json_bytes(value: &JsonValue) -> usize {
    match value {
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) => 0,
        JsonValue::String(text) => text.len(),
        JsonValue::Array(items) => items_bytes(items, json_bytes),
        JsonValue::Object(fields) => fields
            .iter()
            .map(|(key, value)| {
                size_of::<String>() + key.len() + size_of::<JsonValue>() + json_bytes(value)
            })
            .sum(),
    }
}

/// Records already read during this turn. Accepted records never change, so
/// a later step can resolve the same references without the store.
#[derive(Default)]
struct RecordCache {
    records: BTreeMap<Pos, Record>,
    bytes: usize,
}

struct CachedView {
    inner: Arc<dyn HistoryView>,
    cache: Arc<Mutex<RecordCache>>,
}

impl HistoryView for CachedView {
    fn read(&self, first: Pos, last: Pos) -> Pending<'_, ResultOf<Vec<Record>>> {
        Box::pin(async move {
            if first == 0 || first > last || last > self.inner.bound() {
                return self.inner.read(first, last).await;
            }
            // Serve the cached head and read only what follows it.
            let mut held = Vec::new();
            let mut next = first;
            {
                let cache = self.cache.lock().unwrap();
                for (pos, record) in cache.records.range(first..=last) {
                    if *pos != next {
                        break;
                    }
                    held.push(record.clone());
                    next += 1;
                }
            }
            if next > last {
                return Ok(held);
            }
            let read = self.inner.read(next, last).await?;
            let mut cache = self.cache.lock().unwrap();
            for record in &read {
                if cache.records.contains_key(&record.pos) {
                    continue;
                }
                let bytes = retained_bytes(record);
                if cache.bytes + bytes > RECORD_CACHE_BYTES {
                    break;
                }
                cache.records.insert(record.pos, record.clone());
                cache.bytes += bytes;
            }
            held.extend(read);
            Ok(held)
        })
    }

    fn bound(&self) -> Pos {
        self.inner.bound()
    }

    fn confirmed_through(&self) -> Pos {
        self.inner.confirmed_through()
    }

    fn read_page(&self, first: Pos, last: Pos, limit: usize) -> Pending<'_, ResultOf<Page>> {
        self.inner.read_page(first, last, limit)
    }

    fn latest(&self, owner: &str, key: &str) -> Pending<'_, ResultOf<Option<Record>>> {
        self.inner.latest(owner, key)
    }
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
    contributors: Vec<PromptContributor>,
    identity: Option<String>,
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
    report: Option<ReportFailure>,
    records: Arc<Mutex<RecordCache>>,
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
    #[expect(
        clippy::too_many_arguments,
        reason = "this public constructor wires model identity, Lua roles and per-turn capabilities explicitly"
    )]
    pub fn new(
        host: HostHandle,
        manager_owner: Option<String>,
        prompt_owner: Option<String>,
        contributors: Vec<PromptContributor>,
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
            contributors,
            direct_model,
            appender,
        )
    }

    /// Adapter with an explicit manager (tests, or alternative wiring).
    #[expect(
        clippy::too_many_arguments,
        reason = "the explicit manager, optional prompt host, direct model and appender are independent injection seams"
    )]
    pub fn with_manager(
        model: String,
        connection: String,
        limits: Limits,
        session_id: SessionId,
        manager: Option<Arc<dyn ContextManager>>,
        host: Option<HostHandle>,
        prompt_owner: Option<String>,
        contributors: Vec<PromptContributor>,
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
            contributors,
            identity: None,
            home: None,
            session_id,
            direct_model,
            estimator: Arc::new(CharEstimator),
            appender,
            idle_appender: None,
            idle_check: None,
            directory: None,
            effort_route: EffortRoute::Unknown,
            preparations: AtomicUsize::new(0),
            gate: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            report: None,
            records: Arc::default(),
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

    fn resolve_for(&self, choice: EffortChoice) -> ResolvedEffort {
        self.effort_route.resolve_restored(&self.model, choice)
    }

    /// Who the agent of this session is, as whoever started it said.
    pub fn with_identity(mut self, identity: Option<String>) -> ContextAdapter {
        self.identity = identity;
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

    /// Who hears that a prompt contribution failed.
    pub fn with_report(mut self, report: ReportFailure) -> ContextAdapter {
        self.report = Some(report);
        self
    }

    /// Room for the input. The reserve is the larger of the configured one
    /// and the effort's output requirement, which already includes room for
    /// the answer, so the two are never added together.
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
            Some(host) => host.generation_scope(),
            None => (1, CancelToken::new()),
        }
    }

    fn base_ctx(&self, through: Pos, tools: &[Definition], generation: Generation) -> JsonValue {
        let mut ctx = json!({
            "session_id": self.session_id,
            "generation": generation,
            "through": through,
            "tools": tools,
            "model": self.model_info().json(),
        });
        // Left out if there is none: a JSON null is not a Lua nil.
        let path = |path: &Option<PathBuf>| path.as_ref().map(|path| path.display().to_string());
        for (field, value) in [
            ("identity", self.identity.clone()),
            ("directory", path(&self.directory)),
            ("home", path(&self.home)),
        ] {
            if let Some(value) = value {
                ctx[field] = json!(value);
            }
        }
        ctx
    }

    /// The system prompt the next step would get from the builder. The context
    /// manager may still change it.
    pub async fn system_prompt(
        &self,
        view: Arc<dyn HistoryView>,
        through: Pos,
        tools: &[Definition],
    ) -> ResultOf<String> {
        self.collect_guidance(view, through, tools).await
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
        for contributor in &self.contributors {
            let owner = &contributor.owner;
            if let Some(needed) = &contributor.tool
                && !tools.iter().any(|tool| tool.name == *needed)
            {
                continue;
            }
            let req = InvokeRequest::new(
                generation,
                cancel.clone(),
                owner.clone(),
                contributor.export.clone(),
                CallbackKind::PromptContribution,
                vec![base.clone()],
            )
            .with_services(services.clone());
            match host.invoke(req).await {
                Ok(value) => {
                    if let Some(text) = contribution_text(&value) {
                        let mut contribution = json!({ "owner": owner, "text": text });
                        if let Some(section) = &contributor.section {
                            contribution["section"] = json!(section);
                        }
                        texts.push(contribution);
                    }
                }
                Err(fault) => {
                    // The step goes on, so the user has to hear that the model
                    // did not get this text.
                    if let Some(report) = &self.report
                        && !matches!(fault, Fault::Cancelled)
                    {
                        report(
                            owner,
                            format!(
                                "left out of the system prompt, because it failed: {}",
                                callback_error(&fault)
                            ),
                        );
                    }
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
            CallbackKind::PromptBuild,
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

    #[tracing::instrument(
        name = "context.compact", level = "debug", skip_all,
        fields(session_id = %self.session_id, connection = %self.connection,
            model = %self.model, through, tool_count = tools.len(),
            input_budget = tracing::field::Empty)
    )]
    pub async fn compact_idle_with_tools(
        &self,
        view: Arc<dyn HistoryView>,
        through: Pos,
        tools: Vec<Definition>,
    ) -> ResultOf<Option<Pos>> {
        let _guard = GateGuard::acquire(&self.gate)?;
        if let Some(check) = &self.idle_check
            && !check()
        {
            return Err(Fault::Busy);
        }
        let Some(manager) = &self.manager else {
            return Ok(None);
        };
        let effort = self.resolve_for(EffortChoice::ProviderDefault);
        let budget = self.remaining_budget(&tools, &effort)?;
        tracing::Span::current().record("input_budget", budget);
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
    #[tracing::instrument(
        name = "request.prepare", level = "debug", skip_all,
        fields(session_id = %self.session_id, connection = %self.connection,
            model = %self.model, through, window_tokens = self.limits.window,
            framing_tokens = self.limits.framing,
            reserve_tokens = self.limits.reserve.max(effort.output_reserve),
            tool_count = tools.len(), overflow = rejected_tokens.is_some(),
            effort = ?effort.effective, input_budget = tracing::field::Empty,
            input_count = tracing::field::Empty, outcome = "incomplete")
    )]
    async fn build_frozen(
        &self,
        view: Arc<dyn HistoryView>,
        through: Pos,
        tools: Vec<Definition>,
        effort: ResolvedEffort,
        rejected_tokens: Option<usize>,
    ) -> ResultOf<Request> {
        let _guard = GateGuard::acquire(&self.gate)?;
        let view: Arc<dyn HistoryView> = Arc::new(CachedView {
            inner: view,
            cache: Arc::clone(&self.records),
        });
        self.preparations.fetch_add(1, Ordering::Relaxed);
        let mut budget = self.remaining_budget(&tools, &effort)?;
        if let Some(rejected) = rejected_tokens {
            // The provider counted more than the estimate did. Ask for a
            // clearly smaller request instead of one that barely shrinks.
            budget = budget.min(rejected.saturating_mul(3) / 4);
        }
        tracing::Span::current().record("input_budget", budget);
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
                    overflow: rejected_tokens.is_some(),
                    estimator: self.estimator.clone(),
                    tools: tools.clone(),
                    direct_model: Arc::new(FrozenStepDirect {
                        inner: self.direct_model.clone(),
                        choice: frozen_choice(&effort),
                    }),
                };
                let items = manager.select(ctx).await?;
                crate::agent::context::validate_items(&items, through)?;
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
        let input = resolve_items(items, view.as_ref(), budget, &|message| {
            self.estimator.message(message)
        })
        .await?;
        // Refused, not repaired: adding or dropping a message could break the
        // manager's budget or policy.
        check_call_pairs(&input).map_err(|split| match &self.manager {
            Some(manager) => Fault::extension(manager.owner(), split),
            None => Fault::Invalid(split.to_string()),
        })?;
        tracing::Span::current().record("input_count", input.len());
        tracing::Span::current().record("outcome", "succeeded");
        Ok(Request {
            web_search: false,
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
            let effort = self.resolve_for(EffortChoice::ProviderDefault);
            self.build_frozen(view, through, tools, effort, None).await
        })
    }

    fn resolve_effort(&self, choice: EffortChoice) -> ResolvedEffort {
        self.resolve_for(choice)
    }

    fn build_at_boundary<'a>(
        &'a self,
        view: Arc<dyn HistoryView>,
        boundary: EffortBoundary,
        tools: Vec<Definition>,
    ) -> Pending<'a, ResultOf<Request>> {
        Box::pin(async move {
            self.build_frozen(view, boundary.through, tools, boundary.resolved, None)
                .await
        })
    }

    fn build_after_overflow<'a>(
        &'a self,
        view: Arc<dyn HistoryView>,
        boundary: EffortBoundary,
        tools: Vec<Definition>,
        rejected: Arc<Request>,
    ) -> Pending<'a, ResultOf<Option<Request>>> {
        Box::pin(async move {
            // Without a manager nothing can choose a smaller context.
            if self.manager.is_none() {
                return Ok(None);
            }
            let rejected = rejected
                .input
                .iter()
                .map(|message| self.estimator.message(message))
                .sum();
            self.build_frozen(
                view,
                boundary.through,
                tools,
                boundary.resolved,
                Some(rejected),
            )
            .await
            .map(Some)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{Outcome, Status};
    use std::sync::Mutex;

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
                description: String::new(),
                availability: crate::contracts::Availability::Everywhere,
                name: "read".into(),
                schema: padded(r#"{"path":"string"}"#, 160),
            },
            Definition {
                description: String::new(),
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

    fn said(entry: Entry) -> Message {
        Message::Conversation(entry)
    }

    fn asked(text: &str) -> Message {
        said(Entry::User(text.into()))
    }

    fn calls(ids: &[&str]) -> Message {
        said(Entry::Assistant(Reply {
            thinking: String::new(),
            sources: Vec::new(),
            effort: None,
            replay: None,
            usage: None,
            metadata: None,
            text: String::new(),
            calls: ids
                .iter()
                .map(|id| Call {
                    id: id.to_string(),
                    name: "read".into(),
                    args: "{}".into(),
                })
                .collect(),
        }))
    }

    fn result(id: &str) -> Message {
        said(Entry::Tool(Outcome::new(id, Status::Succeeded, "done")))
    }

    fn from_agent() -> Message {
        said(Entry::Message(crate::contracts::AgentMessage {
            from: "helper".into(),
            text: "news".into(),
            display: None,
        }))
    }

    fn private() -> Message {
        said(Entry::Extension(crate::contracts::ExtensionEntry {
            owner: "test.owner".into(),
            kind: "note".into(),
            payload: serde_json::Value::Null,
        }))
    }

    fn unanswered(id: &str) -> Result<(), SplitCall> {
        Err(SplitCall::Unanswered(id.into()))
    }

    fn orphan(id: &str) -> Result<(), SplitCall> {
        Err(SplitCall::Orphan(id.into()))
    }

    fn duplicate(id: &str) -> Result<(), SplitCall> {
        Err(SplitCall::Duplicate(id.into()))
    }

    fn shared_id(id: &str) -> Result<(), SplitCall> {
        Err(SplitCall::SharedId(id.into()))
    }

    #[test]
    fn answered_call_groups_pass() {
        for input in [
            vec![],
            vec![asked("go"), calls(&[]), asked("more")],
            vec![asked("go"), calls(&["a"]), result("a"), calls(&[])],
            vec![calls(&["a", "b"]), result("b"), result("a"), asked("more")],
            // A later reply may use an ID again.
            vec![calls(&["a"]), result("a"), calls(&["a"]), result("a")],
        ] {
            assert_eq!(check_call_pairs(&input), Ok(()), "{input:?}");
        }
    }

    #[test]
    fn instructions_and_extension_entries_do_not_split_a_group() {
        let input = [
            calls(&["a", "b"]),
            private(),
            result("a"),
            Message::Instruction("Workflow feedback: check".into()),
            private(),
            result("b"),
        ];
        assert_eq!(check_call_pairs(&input), Ok(()));
    }

    #[test]
    fn a_call_without_a_result_is_named() {
        let cut_by = [asked("stop"), from_agent(), calls(&[]), calls(&["b"])];
        for next in cut_by {
            let input = [calls(&["a"]), next.clone(), result("a")];
            assert_eq!(check_call_pairs(&input), unanswered("a"), "{next:?}");
        }
        let at_the_end = [calls(&["a", "b"]), result("a")];
        assert_eq!(check_call_pairs(&at_the_end), unanswered("b"));
    }

    #[test]
    fn an_id_shared_by_two_calls_of_one_reply_is_named() {
        let shared = Err(SplitCall::SharedId("a".into()));
        for results in 0..=2 {
            let mut input = vec![calls(&["a", "b", "a"])];
            input.extend((0..results).map(|_| result("a")));
            assert_eq!(check_call_pairs(&input), shared, "{results} results");
        }
    }

    #[test]
    fn a_result_without_its_call_is_named() {
        assert_eq!(check_call_pairs(&[result("a")]), orphan("a"));
        assert_eq!(check_call_pairs(&[asked("go"), result("a")]), orphan("a"));
        let wrong_id = [calls(&["a"]), result("b")];
        assert_eq!(check_call_pairs(&wrong_id), orphan("b"));
        let before_its_call = [result("a"), calls(&["a"]), result("a")];
        assert_eq!(check_call_pairs(&before_its_call), orphan("a"));
        // The group is over, although the ID was one of its calls.
        let late = [calls(&["a"]), result("a"), asked("more"), result("a")];
        assert_eq!(check_call_pairs(&late), orphan("a"));
    }

    #[test]
    fn a_second_result_is_named() {
        let twice = [calls(&["a"]), result("a"), result("a")];
        assert_eq!(check_call_pairs(&twice), duplicate("a"));
    }

    #[test]
    fn the_first_unanswered_call_of_a_reply_in_reply_order_is_named() {
        // Results may arrive in any order; the report still follows the reply.
        let out_of_order = [calls(&["a", "b", "c"]), result("c"), result("a")];
        assert_eq!(check_call_pairs(&out_of_order), unanswered("b"));
        let later_answered_first = [calls(&["a", "b", "c"]), result("c"), asked("more")];
        assert_eq!(check_call_pairs(&later_answered_first), unanswered("a"));
        let at_the_end = [calls(&["a", "b", "c"]), result("c")];
        assert_eq!(check_call_pairs(&at_the_end), unanswered("a"));
    }

    #[test]
    fn a_shared_id_is_named_at_its_first_repeat_in_call_order() {
        let second_pair = [calls(&["a", "b", "b", "a"])];
        assert_eq!(check_call_pairs(&second_pair), shared_id("b"));
        // Found when the reply arrives, before any result after it.
        let before_results = [calls(&["a", "a"]), result("b")];
        assert_eq!(check_call_pairs(&before_results), shared_id("a"));
    }

    #[test]
    fn a_second_result_and_an_unknown_result_are_named_in_input_order() {
        let unknown_then_second = [calls(&["a"]), result("a"), result("b"), result("a")];
        assert_eq!(check_call_pairs(&unknown_then_second), orphan("b"));
        let second_then_unknown = [calls(&["a"]), result("a"), result("a"), result("b")];
        assert_eq!(check_call_pairs(&second_then_unknown), duplicate("a"));
    }

    #[test]
    fn an_id_reused_by_a_later_reply_is_checked_against_that_reply() {
        let open_again = [calls(&["a"]), result("a"), calls(&["a"])];
        assert_eq!(check_call_pairs(&open_again), unanswered("a"));
        // The earlier reply's answered call does not answer the later one.
        let answered_by_old_reply = [calls(&["a"]), result("a"), calls(&["b"]), result("a")];
        assert_eq!(check_call_pairs(&answered_by_old_reply), orphan("a"));
    }

    #[test]
    fn the_first_problem_in_input_order_is_named() {
        let orphan_before_end = [calls(&["a", "b"]), result("x")];
        assert_eq!(check_call_pairs(&orphan_before_end), orphan("x"));
        let boundary_before_shared = [calls(&["a"]), asked("more"), calls(&["b", "b"])];
        assert_eq!(check_call_pairs(&boundary_before_shared), unanswered("a"));
        let duplicate_before_end = [calls(&["a", "b"]), result("b"), result("b"), result("a")];
        assert_eq!(check_call_pairs(&duplicate_before_end), duplicate("b"));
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
        let resolved = resolve_items(
            vec![
                Item::New(Message::Conversation(Entry::Tool(parent.clone()))),
                Item::History(1, 1),
            ],
            &*view,
            10_000,
            &|message| estimator.message(message),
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

    // ---- ContextAdapter ----

    use crate::contracts::{
        CancelToken, CompactContext, ContextManager, DirectModel, DirectRequest, ExtensionEntry,
        PrepareContext, Reply, SUMMARY_KIND, Stop, SummaryDraft,
    };
    use crate::extensions::runtime::{InvokeRequest, VmOwner, spawn_owner};
    use serde_json::json as adapter_json;
    use std::collections::VecDeque;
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

    struct CompactionGate {
        started: oneshot::Sender<()>,
        release: oneshot::Receiver<()>,
    }

    struct FakeManager {
        owner: String,
        guidances: Arc<Mutex<Vec<String>>>,
        budgets: Arc<Mutex<Vec<usize>>>,
        compact_calls: Arc<std::sync::atomic::AtomicUsize>,
        draft: Option<SummaryDraft>,
        gate: Arc<Mutex<Option<CompactionGate>>>,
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
                if let Some(gate) = gate {
                    let _ = gate.started.send(());
                    let _ = gate.release.await;
                }
                Ok(draft)
            })
        }
    }

    struct PromptInvocation {
        owner: String,
        export: String,
        args: Vec<JsonValue>,
    }

    struct PromptHost {
        seen: Arc<Mutex<Vec<PromptInvocation>>>,
        fail_owners: Vec<String>,
    }

    impl VmOwner for PromptHost {
        fn invoke(&mut self, req: InvokeRequest) -> Pending<'static, ResultOf<JsonValue>> {
            let owner = req.owner.clone();
            let export = req.export.clone();
            self.seen.lock().unwrap().push(PromptInvocation {
                owner: owner.clone(),
                export: export.clone(),
                args: req.args,
            });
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
        host: Option<crate::extensions::runtime::HostHandle>,
        prompt_owner: Option<String>,
        contributors: Vec<PromptContributor>,
    ) -> ContextAdapter {
        let entries = Arc::new(Mutex::new(Vec::new()));
        ContextAdapter::with_manager(
            "scripted".into(),
            "scripted-connection".into(),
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

    /// No host and no manager: fixed guidance plus the whole history.
    fn local(limits: Limits) -> ContextAdapter {
        ContextAdapter::local(
            "scripted".into(),
            "scripted".into(),
            limits,
            "s1".into(),
            Arc::new(NoDirect),
            Arc::new(RecordingAppender {
                entries: Arc::new(Mutex::new(Vec::new())),
            }),
        )
    }

    fn hello() -> Arc<StaticView> {
        StaticView::with(vec![record(1, Entry::User("hello".into()))])
    }

    #[tokio::test]
    async fn manager_budget_excludes_tools_framing_and_the_larger_reserve() {
        let two = fixture_definitions();
        let mut three = two.clone();
        three.push(Definition::new(
            "write",
            padded(r#"{"path":"string"}"#, 100),
        ));
        // Window 1000, framing 20. The configured reserve is 200; an effort
        // that needs more output room replaces it and is not added to it.
        for (tools, output_reserve, expected) in [
            (two.clone(), 0, 700),
            (three, 0, 673),
            (two.clone(), 150, 700),
            (two, 300, 600),
        ] {
            let manager = Arc::new(FakeManager::new("bundled.context"));
            let boundary = EffortBoundary {
                through: 1,
                requested: EffortChoice::ProviderDefault,
                resolved: ResolvedEffort {
                    output_reserve,
                    ..ResolvedEffort::default()
                },
            };
            adapter(manager.clone(), None, None, Vec::new())
                .build_at_boundary(hello(), boundary, tools)
                .await
                .unwrap();
            assert_eq!(*manager.budgets.lock().unwrap(), [expected]);
        }
    }

    #[tokio::test]
    async fn preparation_spans_report_effective_budget_without_content() {
        use std::io::Write;
        use tracing::instrument::WithSubscriber;
        use tracing_subscriber::fmt::format::FmtSpan;

        #[derive(Clone)]
        struct Capture(Arc<Mutex<Vec<u8>>>);
        impl Write for Capture {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let capture = Capture(bytes.clone());
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || capture.clone())
            .without_time()
            .with_ansi(false)
            .with_max_level(tracing::Level::DEBUG)
            .with_span_events(FmtSpan::CLOSE)
            .finish();
        async {
            let manager = Arc::new(FakeManager::new("bundled.context"));
            let prepare = adapter(manager, None, None, Vec::new());
            let view = StaticView::with(vec![record(
                1,
                Entry::User("PRIVATE-PROMPT-SENTINEL".into()),
            )]);
            let effort = ResolvedEffort {
                output_reserve: 300,
                ..ResolvedEffort::default()
            };
            prepare
                .build_frozen(view.clone(), 1, fixture_definitions(), effort.clone(), None)
                .await
                .unwrap();
            prepare
                .build_frozen(view, 1, fixture_definitions(), effort, Some(600))
                .await
                .unwrap();
        }
        .with_subscriber(subscriber)
        .await;
        let text = String::from_utf8(bytes.lock().unwrap().clone()).unwrap();
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len(), 2, "{text}");
        for line in &lines {
            for field in [
                "request.prepare",
                "session_id=s1",
                "window_tokens=1000",
                "framing_tokens=20",
                "reserve_tokens=300",
                "tool_count=2",
                "input_count=2",
                "succeeded",
            ] {
                assert!(line.contains(field), "missing {field}: {line}");
            }
        }
        assert!(lines[0].contains("input_budget=600"), "{text}");
        assert!(lines[0].contains("overflow=false"), "{text}");
        assert!(lines[1].contains("input_budget=450"), "{text}");
        assert!(lines[1].contains("overflow=true"), "{text}");
        assert!(!text.contains("PRIVATE-PROMPT-SENTINEL"));
        assert!(!text.contains("\"path\""));
    }

    #[tokio::test]
    async fn fixed_costs_above_the_window_fail_before_the_manager_runs() {
        let manager = Arc::new(FakeManager::new("bundled.context"));
        let mut adapter = adapter(manager.clone(), None, None, Vec::new());
        adapter.limits = limits(100, 90, 20);
        let view = hello();
        assert_eq!(
            adapter
                .build(view.clone(), 1, Vec::new())
                .await
                .unwrap_err(),
            Fault::Budget
        );
        assert!(manager.budgets.lock().unwrap().is_empty());
        assert!(view.reads().is_empty());
        // The failed step releases the adapter for the next one.
        assert!(!adapter.is_busy());
    }

    #[tokio::test]
    async fn input_must_fit_the_budget_including_guidance() {
        // The fixed guidance is 20 bytes (5 tokens), "hello" is 5 (2 tokens).
        for (window, reads, fits) in [(4, 0, false), (6, 1, false), (7, 1, true)] {
            let view = hello();
            let result = local(limits(window, 0, 0))
                .build(view.clone(), 1, Vec::new())
                .await;
            assert_eq!(view.reads().len(), reads, "window {window}");
            if fits {
                assert_eq!(
                    result.unwrap().input,
                    [
                        Message::Instruction(FIXED_GUIDANCE.into()),
                        Message::Conversation(Entry::User("hello".into())),
                    ]
                );
            } else {
                assert_eq!(result.unwrap_err(), Fault::Budget, "window {window}");
            }
        }
    }

    #[tokio::test]
    async fn unreadable_history_fails_the_step_with_the_read_fault() {
        let fault = Fault::Read("history unavailable".into());
        let result = local(limits(1000, 200, 20))
            .build(StaticView::failing(fault.clone()), 1, Vec::new())
            .await;
        assert_eq!(result.unwrap_err(), fault);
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
                PromptContributor::new("bundled.project-guidance", "prompt.contribute"),
                // An owner with several contributions contributes one
                // pair per export; the second is named prompt.contribute#2.
                PromptContributor::new("bundled.skill-guidance", "prompt.contribute#2"),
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
        let exports: Vec<_> = seen
            .iter()
            .map(|call| (call.owner.as_str(), call.export.as_str()))
            .collect();
        assert_eq!(
            exports,
            [
                ("bundled.project-guidance", "prompt.contribute"),
                ("bundled.skill-guidance", "prompt.contribute#2"),
                ("bundled.prompt", "prompt.build"),
            ]
        );
        let build_ctx = &seen[2].args[0];
        let expected = ModelInfo::new("scripted", "scripted-connection", limits(1000, 200, 20));
        assert_eq!(build_ctx["model"], expected.json());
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
        let failures = Arc::new(Mutex::new(Vec::new()));
        let heard = Arc::clone(&failures);
        let adapter = adapter(
            manager.clone(),
            Some(host),
            Some("bundled.prompt".into()),
            vec![
                PromptContributor::new("bad-guidance", "prompt.contribute"),
                PromptContributor::new("good-guidance", "prompt.contribute"),
            ],
        )
        .with_report(Arc::new(move |owner, message| {
            heard.lock().unwrap().push((owner.to_string(), message));
        }));
        let view = StaticView::with(vec![record(1, Entry::User("hello".into()))]);
        adapter.build(view, 1, Vec::new()).await.unwrap();
        let failures = failures.lock().unwrap();
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].0, "bad-guidance");
        assert!(failures[0].1.contains("boom"), "{}", failures[0].1);
        assert_eq!(adapter.preparations(), 1);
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
        *manager.gate.lock().unwrap() = Some(CompactionGate {
            started: started_tx,
            release: release_rx,
        });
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
        mote.prompt.register_contributor(function(_ctx)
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
            thinking: String::new(),
            sources: Vec::new(),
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
            vec![PromptContributor::new(
                "test.promptmodel",
                "prompt.contribute",
            )],
            direct.clone() as Arc<dyn DirectModel>,
            recording_appender(&entries),
        )
        .with_report(Arc::new(|owner, message| panic!("{owner}: {message}")));
        let view = StaticView::with(vec![record(1, Entry::User("hello".into()))]);
        adapter.build(view, 1, Vec::new()).await.unwrap();

        // The contribution ran with the adapter's injected direct
        // model and appender (ADR 0064): its text is the guidance,
        // and its extension entry was stamped with the contributor.
        assert_eq!(
            *manager.guidances.lock().unwrap(),
            vec!["model guidance".to_string()]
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
                    thinking: String::new(),
                    sources: Vec::new(),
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
                    images: Vec::new(),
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
        mote.context.register({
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
                    thinking: String::new(),
                    sources: Vec::new(),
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
                    images: Vec::new(),
                    id: "r1".into(),
                    status: Status::Succeeded,
                    content: "got it".into(),
                })),
                Message::Conversation(Entry::User("next question".into())),
            ]
        );
        assert!(direct.calls().is_empty(), "manager must not call the model");
        let reads = view.reads();
        assert_eq!(
            reads,
            [(2, 3), (4, 4), (5, 5)],
            "resolution reuses what the manager read"
        );
    }

    #[tokio::test]
    async fn real_host_future_history_reference_is_rejected() {
        let source = r#"
return {
    setup = function()
        mote.context.register({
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

    #[tokio::test]
    async fn prefixed_references_share_reads_and_leave_history_unchanged() {
        let view = RangeView::new(vec![
            record(1, Entry::User("one".into())),
            record(2, Entry::User("two".into())),
            record(
                3,
                Entry::Tool(Outcome::new("t", Status::Succeeded, "three")),
            ),
            record(5, Entry::User("five".into())),
        ]);
        let input = resolve_items(
            vec![
                Item::Prefixed(1, "[1] ".into()),
                Item::History(2, 2),
                Item::Prefixed(3, "[3] ".into()),
                Item::New(Message::Instruction("note".into())),
                Item::Prefixed(5, "[5] ".into()),
            ],
            &*view,
            10_000,
            &|message| CharEstimator.message(message),
        )
        .await
        .unwrap();
        assert_eq!(view.reads(), [(1, 3), (5, 5)]);
        assert_eq!(
            input,
            vec![
                Message::Conversation(Entry::User("[1] one".into())),
                Message::Conversation(Entry::User("two".into())),
                Message::Conversation(Entry::Tool(Outcome::new(
                    "t",
                    Status::Succeeded,
                    "[3] three"
                ))),
                Message::Instruction("note".into()),
                Message::Conversation(Entry::User("[5] five".into())),
            ]
        );
        assert_eq!(view.records[0].entry, Entry::User("one".into()));
    }

    /// The model's token budget does not count replay, which can be far
    /// larger than the reply.
    #[tokio::test]
    async fn a_reply_with_a_large_replay_is_not_kept() {
        let reply = Reply {
            replay: Some(Box::new(crate::contracts::ProviderReplay {
                version: 1,
                provider: "p".into(),
                connection: "c".into(),
                model: "m".into(),
                payload: vec![serde_json::Value::String("r".repeat(17 * 1024 * 1024))],
            })),
            text: "short".into(),
            thinking: String::new(),
            sources: Vec::new(),
            effort: None,
            calls: Vec::new(),
            usage: None,
            metadata: None,
        };
        let inner = RangeView::new(vec![
            record(1, Entry::User("one".into())),
            record(2, Entry::Assistant(reply)),
            record(3, Entry::User("three".into())),
        ]);
        let cache = Arc::new(Mutex::new(RecordCache::default()));
        let view = CachedView {
            inner: inner.clone() as Arc<dyn HistoryView>,
            cache,
        };

        assert_eq!(view.read(1, 3).await.unwrap(), inner.records);
        assert_eq!(view.read(1, 3).await.unwrap(), inner.records);

        assert_eq!(inner.reads(), [(1, 3), (2, 3)]);
    }

    #[test]
    fn every_large_field_counts_against_the_cache() {
        use crate::contracts::{
            AgentMessage, ChildCallRecord, Chip, ExtensionEntry, Image, MessageDisplay,
            ProviderMetadata, ProviderReplay, Source, UserText,
        };
        let big = || "x".repeat(10_000);
        let user = |change: &dyn Fn(&mut UserText)| {
            let mut text = UserText {
                text: String::new(),
                chips: Vec::new(),
            };
            change(&mut text);
            Entry::User(text)
        };
        let message = |change: &dyn Fn(&mut AgentMessage)| {
            let mut message = AgentMessage {
                from: String::new(),
                text: String::new(),
                display: Some(MessageDisplay::default()),
            };
            change(&mut message);
            Entry::Message(message)
        };
        let reply = |change: &dyn Fn(&mut Reply)| {
            let mut reply = Reply {
                text: String::new(),
                thinking: String::new(),
                sources: Vec::new(),
                effort: Some(Box::default()),
                replay: Some(Box::new(ProviderReplay {
                    version: 1,
                    provider: String::new(),
                    connection: String::new(),
                    model: String::new(),
                    payload: Vec::new(),
                })),
                calls: vec![Call {
                    id: String::new(),
                    name: String::new(),
                    args: String::new(),
                }],
                usage: None,
                metadata: Some(Box::new(ProviderMetadata {
                    provider: String::new(),
                    model: String::new(),
                    connection: String::new(),
                    response_id: None,
                })),
            };
            change(&mut reply);
            Entry::Assistant(reply)
        };
        let tool = |change: &dyn Fn(&mut Outcome)| {
            let mut outcome = Outcome::new("", Status::Succeeded, "");
            outcome.images = vec![Image {
                sha256: String::new(),
                media_type: String::new(),
                width: 1,
                height: 1,
                bytes: 1,
                data: None,
            }];
            outcome.children = vec![ChildCallRecord::new("", "", "", Status::Succeeded)];
            change(&mut outcome);
            Entry::Tool(outcome)
        };
        let extension = |change: &dyn Fn(&mut ExtensionEntry)| {
            let mut entry = ExtensionEntry {
                owner: String::new(),
                kind: String::new(),
                payload: serde_json::Value::Null,
            };
            change(&mut entry);
            Entry::Extension(entry)
        };
        let entries = [
            user(&|user| user.text = big()),
            user(&|user| {
                user.chips = vec![Chip {
                    at: 0,
                    len: 0,
                    label: big(),
                }]
            }),
            message(&|message| message.from = big()),
            message(&|message| message.text = big()),
            message(&|message| message.display.as_mut().unwrap().title = Some(big())),
            message(&|message| message.display.as_mut().unwrap().body = Some(big())),
            reply(&|reply| reply.text = big()),
            reply(&|reply| reply.thinking = big()),
            reply(&|reply| {
                reply.sources = vec![Source {
                    url: big(),
                    title: String::new(),
                }]
            }),
            reply(&|reply| {
                reply.sources = vec![Source {
                    url: String::new(),
                    title: big(),
                }]
            }),
            reply(&|reply| reply.effort.as_mut().unwrap().adjustment = Some(big())),
            reply(&|reply| reply.replay.as_mut().unwrap().provider = big()),
            reply(&|reply| reply.replay.as_mut().unwrap().connection = big()),
            reply(&|reply| reply.replay.as_mut().unwrap().model = big()),
            reply(&|reply| reply.replay.as_mut().unwrap().payload = vec![big().into()]),
            reply(&|reply| reply.calls[0].id = big()),
            reply(&|reply| reply.calls[0].name = big()),
            reply(&|reply| reply.calls[0].args = big()),
            reply(&|reply| reply.metadata.as_mut().unwrap().provider = big()),
            reply(&|reply| reply.metadata.as_mut().unwrap().model = big()),
            reply(&|reply| reply.metadata.as_mut().unwrap().connection = big()),
            reply(&|reply| reply.metadata.as_mut().unwrap().response_id = Some(big())),
            tool(&|outcome| outcome.id = big()),
            tool(&|outcome| outcome.content = big()),
            tool(&|outcome| outcome.images[0].sha256 = big()),
            tool(&|outcome| outcome.images[0].media_type = big()),
            tool(&|outcome| outcome.images[0].data = Some(big().into_bytes().into())),
            tool(&|outcome| outcome.children[0].id = big()),
            tool(&|outcome| outcome.children[0].name = big()),
            tool(&|outcome| outcome.children[0].parent = big()),
            extension(&|entry| entry.owner = big()),
            extension(&|entry| entry.kind = big()),
            extension(&|entry| entry.payload = serde_json::json!({ "nested": [{ big(): null }] })),
            extension(&|entry| entry.payload = serde_json::json!({ "nested": [big()] })),
        ];
        for (index, entry) in entries.into_iter().enumerate() {
            let bytes = retained_bytes(&record(1, entry));
            assert!((10_000..12_000).contains(&bytes), "entry {index}: {bytes}");
        }
    }

    /// A read that starts before the cached records returns them again.
    #[tokio::test]
    async fn a_record_already_kept_is_not_charged_again() {
        let large = "x".repeat(10 * 1024 * 1024);
        let inner = RangeView::new(vec![
            record(1, Entry::User("one".into())),
            record(2, Entry::User(large.into())),
            record(3, Entry::User("three".into())),
        ]);
        let view = CachedView {
            inner: inner.clone() as Arc<dyn HistoryView>,
            cache: Arc::default(),
        };

        view.read(2, 2).await.unwrap();
        view.read(1, 3).await.unwrap();
        view.read(3, 3).await.unwrap();

        assert_eq!(inner.reads(), [(2, 2), (1, 3)]);
    }

    #[tokio::test]
    async fn later_steps_read_only_new_records() {
        let inner = RangeView::new(
            (1..=4)
                .map(|pos| record(pos, Entry::User(format!("entry {pos}").into())))
                .collect(),
        );
        let cache = Arc::new(Mutex::new(RecordCache::default()));
        let view = |inner: &Arc<RangeView>| CachedView {
            inner: inner.clone() as Arc<dyn HistoryView>,
            cache: Arc::clone(&cache),
        };
        view(&inner).read(1, 3).await.unwrap();
        let all = view(&inner).read(1, 4).await.unwrap();
        assert_eq!(all, inner.records);
        view(&inner).read(2, 3).await.unwrap();
        assert_eq!(inner.reads(), [(1, 3), (4, 4)]);
    }
}
