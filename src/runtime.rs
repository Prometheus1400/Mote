//! Shared host wiring: the single-VM-owner actor and the injected direct
//! model service used by extensions, the context manager and the session
//! store.
//!
//! Ownership rules every consumer relies on:
//! - Exactly one task owns the Lua VM (the [`VmOwner`] run by
//!   [`spawn_owner`]); all other code talks to it through [`HostHandle`]
//!   with owned DTOs. No lock and no session inbox is held across an await.
//! - Outstanding callback futures are multiplexed on the owner task, so a
//!   callback awaiting a host operation (history read, nested tool, direct
//!   model, store IO) does not block another callback in the same VM from
//!   running — nested re-entry through the handle completes instead of
//!   deadlocking behind the outer callback.
//! - Reload / session switch bumps the generation and cancels the current
//!   token. Queued and running callbacks for a retired generation are
//!   dropped before they can touch the rebuilt host, and late results
//!   surface as `Fault::Cancelled`.

use std::sync::Arc;

use futures_util::stream::{FuturesUnordered, StreamExt};
use tokio::sync::{mpsc, oneshot};
use tracing::{Instrument, Span};

use crate::contracts::{
    ByteStore, CancelToken, Definition, DirectModel, DirectRequest, Fault, Generation, HistoryView,
    JsonValue, Message, Model, ModelAddress, ModelResolver, Pending, Preview, Reply, Request,
    ResultOf, TokenEstimator, Tools,
};

/// Which kind of plugin callback an invoke targets. The host maps each
/// kind to the Lua export it calls; the names are part of the shared
/// contract.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CallbackKind {
    Setup,
    PromptContribution,
    PromptBuild,
    ContextSelect,
    ContextCompact,
    Tool,
    ToolCheck,
    ToolFilter,
    Command,
    CompletionCheck,
    ReplyFilter,
    Event,
    StoreList,
    StoreCreate,
    StoreOpen,
    StoreRead,
    StoreFork,
    StoreAppend,
    ViewRender,
    ViewAction,
    EditorInput,
    PasteHandler,
    AutocompleteContribute,
    AutocompleteFilter,
    AutocompleteRanker,
    UiComponent,
    /// A value from `mote.extensions.export`. Every other kind names a function
    /// in the host's own table, so neither can stand in for the other.
    Export,
    /// A `mote.timers.after` callback: the export is its key and the only
    /// argument the id of the registration.
    Timer,
    /// A `mote.ui.after` callback, called in the same way.
    UiTimer,
    /// A `mote.process` or `mote.session` callback: the export is its id and the
    /// arguments are the callback's name followed by its own arguments.
    Process,
    /// A `mote.ui.pick` callback: the export is the list's id and the arguments
    /// are the callback's name followed by its own arguments.
    Pick,
}

/// Services made available to one callback invocation. `history` is the
/// read-only bounded view; recording (summaries, feedback) goes through
/// `appender`, never through the view. All values are owned `Arc`s cloned
/// per invoke — nothing is borrowed across an await.
#[derive(Clone)]
pub struct HostServices {
    pub generation: Generation,
    pub cancel: CancelToken,
    pub history: Option<Arc<dyn HistoryView>>,
    pub appender: Option<Arc<dyn crate::contracts::Appender>>,
    pub tools: Option<Arc<dyn Tools>>,
    pub direct_model: Option<Arc<dyn DirectModel>>,
    /// Session- and generation-scoped effort controls (`mote.effort`).
    pub effort: Option<Arc<dyn crate::contracts::EffortControl>>,
    pub estimator: Arc<dyn TokenEstimator>,
    pub store_io: Option<Arc<dyn ByteStore>>,
    /// Tool-routing context for nested calls made from inside a callback
    /// (call id, generation, cancellation, parent call). The host derives
    /// each nested call's context from this; top-level invokes leave it
    /// unset.
    pub tool_context: Option<crate::contracts::ToolContext>,
    /// Where the tool calls of a callback report when it is not inside a tool
    /// call. Set for callbacks that belong to a turn.
    pub report: Option<crate::contracts::CallReporter>,
}

impl HostServices {
    pub fn new(
        generation: Generation,
        cancel: CancelToken,
        estimator: Arc<dyn TokenEstimator>,
    ) -> HostServices {
        HostServices {
            generation,
            cancel,
            history: None,
            appender: None,
            tools: None,
            direct_model: None,
            effort: None,
            estimator,
            store_io: None,
            tool_context: None,
            report: None,
        }
    }
}

#[derive(Clone)]
pub struct InvokeRequest {
    pub generation: Generation,
    pub cancel: CancelToken,
    /// Owning plugin id; used for attribution and diagnostics.
    pub owner: String,
    /// Named export / callback name within the owner.
    pub export: String,
    pub kind: CallbackKind,
    pub args: Vec<JsonValue>,
    pub services: HostServices,
}

impl InvokeRequest {
    pub fn new(
        generation: Generation,
        cancel: CancelToken,
        owner: impl Into<String>,
        export: impl Into<String>,
        kind: CallbackKind,
        args: Vec<JsonValue>,
    ) -> InvokeRequest {
        let services = HostServices::new(
            generation,
            cancel.clone(),
            Arc::new(crate::contracts::CharEstimator),
        );
        InvokeRequest {
            generation,
            cancel,
            owner: owner.into(),
            export: export.into(),
            kind,
            args,
            services,
        }
    }

    pub fn with_services(mut self, mut services: HostServices) -> InvokeRequest {
        services.generation = self.generation;
        services.cancel = self.cancel.clone();
        self.services = services;
        self
    }
}

/// Implemented by the extension host (`src/extensions/host.rs`) on the
/// owner task. `invoke` returns an owned (`'static`) future: the owner
/// task multiplexes outstanding callback futures, polling each in turn,
/// so a callback may re-enter the host (nested tools, history reads)
/// through its [`HostHandle`] while it is suspended. Dropping a callback
/// future is its cancellation; implementations must not borrow the owner
/// across an await inside the returned future.
pub trait VmOwner: Send + 'static {
    fn invoke(&mut self, req: InvokeRequest) -> Pending<'static, ResultOf<JsonValue>>;
    /// Best-effort cancellation notice for a retired generation. Lua
    /// threads suspended on host operations are resumed with a cancellation
    /// error through their operation futures; this is an additional hint.
    fn cancel(&mut self, _generation: Generation, _cancel: CancelToken) {}
}

// Nearly every command is an `Invoke`, so a box would only add a step.
#[expect(
    clippy::large_enum_variant,
    reason = "boxing `Invoke` would allocate for nearly every command"
)]
enum OwnerCommand {
    Invoke {
        req: InvokeRequest,
        reply: oneshot::Sender<ResultOf<JsonValue>>,
        /// Authoritative retirement token for `req.generation`, captured
        /// by the handle that submitted the invoke. Racing this token —
        /// not just the request-carried one — is what cancels the callback
        /// when its generation is retired.
        retirement: CancelToken,
        /// The caller's current span, captured when the invoke future was
        /// first polled. Restored around the synchronous owner call and
        /// every poll of the callback future.
        span: Span,
    },
    Cancel {
        generation: Generation,
        cancel: CancelToken,
    },
}

/// Authoritative per-generation state shared by every handle clone and
/// the owner task. The token is replaced (and the old one cancelled) on
/// every bump, so a token captured for a generation reliably announces
/// that generation's retirement.
struct GenerationState {
    generation: Generation,
    cancel: CancelToken,
}

/// Cloneable handle to the VM owner. Safe to share across tasks.
#[derive(Clone)]
pub struct HostHandle {
    tx: mpsc::UnboundedSender<OwnerCommand>,
    state: Arc<std::sync::Mutex<GenerationState>>,
}

impl HostHandle {
    pub fn generation(&self) -> Generation {
        self.state.lock().unwrap().generation
    }

    /// Token for the current generation.
    pub fn cancel_token(&self) -> CancelToken {
        self.state.lock().unwrap().cancel.clone()
    }

    /// The current generation and its token, read under one lock. Use it
    /// when one operation needs both, so they cannot come from different
    /// generations. The scope can still retire after it is taken: check
    /// the generation again where the operation must not outlive it.
    pub fn generation_scope(&self) -> (Generation, CancelToken) {
        let guard = self.state.lock().unwrap();
        (guard.generation, guard.cancel.clone())
    }

    /// Retire the current generation: cancel its token, advance the
    /// generation, and notify the owner. Returns the new generation. The
    /// command channel is unbounded, so the cancellation notice cannot be
    /// lost to a full queue; racing futures observe the cancelled token
    /// regardless of notice delivery.
    pub fn bump_generation(&self) -> Generation {
        let (next, old) = {
            let mut guard = self.state.lock().unwrap();
            let next = guard.generation + 1;
            let old = std::mem::take(&mut guard.cancel);
            guard.generation = next;
            (next, old)
        };
        old.cancel();
        let _ = self.tx.send(OwnerCommand::Cancel {
            generation: next,
            cancel: old,
        });
        next
    }

    /// Invoke a callback on the owner. Fails with `Fault::Cancelled` if the
    /// request belongs to a retired generation or the generation changes
    /// while the callback runs — late results are always discarded.
    pub fn invoke(&self, req: InvokeRequest) -> Pending<'_, ResultOf<JsonValue>> {
        let tx = self.tx.clone();
        let state = self.state.clone();
        let expected = req.generation;
        Box::pin(async move {
            let span = Span::current();
            let retirement = {
                let guard = state.lock().unwrap();
                if guard.generation != expected {
                    return Err(Fault::Cancelled);
                }
                guard.cancel.clone()
            };
            req.cancel.check()?;
            let (reply_tx, reply_rx) = oneshot::channel();
            tx.send(OwnerCommand::Invoke {
                req,
                reply: reply_tx,
                retirement,
                span,
            })
            .map_err(|_| Fault::Cancelled)?;
            let result = reply_rx.await.map_err(|_| Fault::Cancelled)?;
            if state.lock().unwrap().generation != expected {
                return Err(Fault::Cancelled);
            }
            result
        })
    }
}

/// Spawn the single owner task. The command channel is unbounded: a
/// cancellation notice must never be dropped because a bounded queue was
/// full, and invoke submission never blocks the caller on queue space.
///
/// Outstanding callback futures live in a [`FuturesUnordered`] driven by
/// the owner's `select!`, so a callback suspended on a host operation
/// never blocks a nested callback re-entering through the handle. Each
/// invocation races three cancellation sources — the authoritative
/// retirement token for its generation, the request-carried token, and
/// the reply channel closing (caller dropped) — against the callback
/// itself; losing the race drops the callback future, which is its
/// cancellation. The generation is also rechecked against the shared
/// authoritative state before queued work is handed to the owner, so a
/// stale invoke never reaches it after a bump.
pub fn spawn_owner(owner: impl VmOwner) -> HostHandle {
    let (tx, mut rx) = mpsc::unbounded_channel::<OwnerCommand>();
    let state = Arc::new(std::sync::Mutex::new(GenerationState {
        generation: 1,
        cancel: CancelToken::new(),
    }));
    let handle = HostHandle {
        tx,
        state: Arc::clone(&state),
    };
    tokio::spawn(async move {
        let mut owner = owner;
        let mut futures = FuturesUnordered::new();
        loop {
            tokio::select! {
                maybe_cmd = rx.recv() => {
                    match maybe_cmd {
                        None => return,
                        Some(OwnerCommand::Cancel { generation, cancel }) => {
                            owner.cancel(generation, cancel);
                        }
                        Some(OwnerCommand::Invoke {
                            req,
                            reply,
                            retirement,
                            span,
                        }) => {
                            let authoritative = state.lock().unwrap().generation;
                            if req.generation != authoritative
                                || retirement.is_cancelled()
                                || req.cancel.check().is_err()
                            {
                                let _ = reply.send(Err(Fault::Cancelled));
                                continue;
                            }
                            let request_cancel = req.cancel.clone();
                            let callback_span = span.in_scope(|| {
                                tracing::debug_span!(
                                    target: "mote::runtime",
                                    "callback",
                                    kind = ?req.kind,
                                    generation = req.generation,
                                    owner = %req.owner,
                                    outcome = tracing::field::Empty,
                                )
                            });
                            let mut callback = callback_span.in_scope(|| owner.invoke(req));
                            let trace_span = callback_span.clone();
                            futures.push(
                                async move {
                                    let mut reply = reply;
                                    let result = tokio::select! {
                                        biased;
                                        _ = retirement.cancelled() => Err(Fault::Cancelled),
                                        _ = request_cancel.cancelled() => Err(Fault::Cancelled),
                                        _ = reply.closed() => Err(Fault::Cancelled),
                                        result = &mut callback => result,
                                    };
                                    match &result {
                                        Ok(_) => {
                                            trace_span.record("outcome", "ok");
                                        }
                                        Err(Fault::Cancelled) => {
                                            trace_span.record("outcome", "cancelled");
                                        }
                                        Err(fault) => {
                                            trace_span.record("outcome", "error");
                                            tracing::warn!(
                                                name: "callback.failed",
                                                target: "mote::runtime",
                                                parent: &trace_span,
                                                outcome = "error",
                                                category = fault.category(),
                                            );
                                        }
                                    }
                                    let _ = reply.send(result);
                                }
                                .instrument(callback_span),
                            );
                        }
                    }
                }
                completed = futures.next(), if !futures.is_empty() => {
                    let _ = completed;
                }
            }
        }
    });
    handle
}

// ---------------------------------------------------------------------------
// Injected direct model: the only path from Lua to a model.
// ---------------------------------------------------------------------------

/// [`DirectModel`] over the injected [`Model`] plus an alias resolver.
/// Caller-supplied input/tools are passed through unchanged; previews are
/// forwarded to the supplied sink (never into a turn implicitly).
pub struct InjectedDirectModel {
    model: Arc<dyn Model>,
    resolver: Arc<dyn ModelResolver>,
    preview: Arc<dyn Fn(Preview) + Send + Sync>,
    /// Without one, the connection's name says what its models take.
    effort_route: Option<crate::providers::EffortRoute>,
}

impl InjectedDirectModel {
    pub fn new(
        model: Arc<dyn Model>,
        resolver: Arc<dyn ModelResolver>,
        preview: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> InjectedDirectModel {
        InjectedDirectModel {
            model,
            resolver,
            preview,
            effort_route: None,
        }
    }

    pub fn with_effort_route(
        mut self,
        route: crate::providers::EffortRoute,
    ) -> InjectedDirectModel {
        self.effort_route = Some(route);
        self
    }
}

impl DirectModel for InjectedDirectModel {
    fn request(&self, req: DirectRequest, cancel: CancelToken) -> Pending<'_, ResultOf<Reply>> {
        let model = self.model.clone();
        let resolver = self.resolver.clone();
        let preview = self.preview.clone();
        let effort_route = self.effort_route.clone();
        Box::pin(async move {
            let started = std::time::Instant::now();
            let parent = Span::current();
            let span = parent.in_scope(|| {
                tracing::debug_span!(
                    target: "mote::runtime",
                    "model.direct",
                    direct = true,
                    input_count = req.input.len(),
                    tool_count = req.tools.len(),
                    connection = tracing::field::Empty,
                    model = tracing::field::Empty,
                    effort = tracing::field::Empty,
                    outcome = "incomplete",
                    category = tracing::field::Empty,
                    stop = tracing::field::Empty,
                    http_status = tracing::field::Empty,
                    elapsed_ms = tracing::field::Empty,
                )
            });
            let record_span = span.clone();
            let result = async move {
                cancel.check()?;
                let ModelAddress {
                    model: model_name,
                    connection,
                } = resolver.resolve(req.model.as_deref())?;
                record_span.record("connection", tracing::field::display(&connection));
                record_span.record("model", tracing::field::display(&model_name));
                // The caller settles the requested choice; the target's own
                // capability decides the native mapping and output room.
                let route = effort_route
                    .unwrap_or_else(|| crate::providers::EffortRoute::for_connection(&connection));
                let choice = req.effort.unwrap_or_default();
                let resolved = route
                    .resolve(&model_name, choice, crate::effort::ResolveMode::Restored)
                    .map_err(|_| Fault::Invalid("effort resolution failed".into()))?;
                record_span.record(
                    "effort",
                    resolved
                        .effective
                        .map(effort_level_name)
                        .unwrap_or("default"),
                );
                let request = Arc::new(Request {
                    web_search: req.web_search,
                    effort: resolved.clone(),
                    model: model_name,
                    connection,
                    input: req.input,
                    tools: req.tools,
                });
                let emit: Arc<dyn Fn(Preview) + Send + Sync> = Arc::new(move |p| preview(p));
                // Race the attempt against cancellation: a cancelled caller
                // stops waiting immediately instead of hanging on the model.
                let attempt = model.attempt(request, cancel.clone(), emit);
                tokio::pin!(attempt);
                let outcome = tokio::select! {
                    _ = cancel.cancelled() => return Err(Fault::Cancelled),
                    result = &mut attempt => result,
                };
                match outcome {
                    Ok(mut reply) => {
                        cancel.check()?;
                        if reply.effort.is_none() && resolved != Default::default() {
                            reply.effort = Some(Box::new(resolved));
                        }
                        Ok(reply)
                    }
                    Err(error) if error.is_cancelled() => Err(Fault::Cancelled),
                    Err(error) => Err(Fault::Model(error)),
                }
            }
            .instrument(span.clone())
            .await;
            record_direct_outcome(&span, &result, started);
            result
        })
    }
}

fn effort_level_name(level: crate::effort::EffortLevel) -> &'static str {
    use crate::effort::EffortLevel;
    match level {
        EffortLevel::Off => "off",
        EffortLevel::Minimal => "minimal",
        EffortLevel::Low => "low",
        EffortLevel::Medium => "medium",
        EffortLevel::High => "high",
        EffortLevel::XHigh => "xhigh",
        EffortLevel::Max => "max",
    }
}

fn record_direct_outcome(span: &Span, result: &ResultOf<Reply>, started: std::time::Instant) {
    let elapsed = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    span.record("elapsed_ms", elapsed);
    match result {
        Ok(_) => {
            span.record("outcome", "ok");
            tracing::debug!(
                name: "model.direct.finished",
                target: "mote::runtime",
                parent: span,
                direct = true,
                outcome = "ok",
                elapsed_ms = elapsed,
            );
        }
        Err(Fault::Cancelled) => {
            span.record("outcome", "cancelled");
            span.record("stop", "cancelled");
            tracing::debug!(
                name: "model.direct.finished",
                target: "mote::runtime",
                parent: span,
                direct = true,
                outcome = "cancelled",
                stop = "cancelled",
                elapsed_ms = elapsed,
            );
        }
        Err(fault) => {
            let (stop, http_status) = match fault {
                Fault::Model(error) => (error.stop.category(), error.http_status),
                _ => ("", None),
            };
            span.record("outcome", "error");
            span.record("category", fault.category());
            if !stop.is_empty() {
                span.record("stop", stop);
            }
            if let Some(status) = http_status {
                span.record("http_status", status);
            }
            tracing::warn!(
                name: "model.direct.failed",
                target: "mote::runtime",
                parent: span,
                direct = true,
                outcome = "error",
                category = fault.category(),
                stop = stop,
                http_status = http_status,
                elapsed_ms = elapsed,
            );
        }
    }
}

/// Resolver with one session default and named aliases. Unknown aliases are
/// errors; there is no fallback to the default (no silent billing switch).
pub struct FixedResolver {
    default: ModelAddress,
    named: Vec<(String, ModelAddress)>,
}

impl FixedResolver {
    pub fn new(default: ModelAddress) -> FixedResolver {
        FixedResolver {
            default,
            named: Vec::new(),
        }
    }

    pub fn with_alias(mut self, alias: impl Into<String>, address: ModelAddress) -> Self {
        self.named.push((alias.into(), address));
        self
    }
}

impl ModelResolver for FixedResolver {
    fn resolve(&self, alias: Option<&str>) -> ResultOf<crate::contracts::ModelAddress> {
        match alias {
            None => Ok(self.default.clone()),
            Some(name) => self
                .named
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, address)| address.clone())
                .ok_or_else(|| Fault::Invalid(format!("unknown model alias `{name}`"))),
        }
    }
}

// Re-exported for callers building definition lists for direct requests.
pub fn definition(name: impl Into<String>, schema: impl Into<String>) -> Definition {
    Definition::new(name, schema)
}

// Keep `Message` referenced for documentation of the pass-through shapes.
fn _message_shape(_: &Message) {}

#[cfg(test)]
pub(crate) mod test_capture {
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex, OnceLock};

    use tracing::field::{Field, Visit};
    use tracing::span::{Attributes, Id, Record};
    use tracing::{Event, Subscriber};
    use tracing_subscriber::layer::{Context, Layer, SubscriberExt};
    use tracing_subscriber::registry::LookupSpan;

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub(crate) struct CapturedSpan {
        pub(crate) name: &'static str,
        pub(crate) target: &'static str,
        pub(crate) fields: BTreeMap<String, String>,
        pub(crate) parent: Option<u64>,
    }

    #[derive(Clone, Debug)]
    pub(crate) struct CapturedEvent {
        pub(crate) name: &'static str,
        pub(crate) target: &'static str,
        pub(crate) level: tracing::Level,
        pub(crate) fields: BTreeMap<String, String>,
        pub(crate) ancestry: Vec<CapturedSpan>,
    }

    #[derive(Default)]
    struct CaptureState {
        spans: BTreeMap<u64, CapturedSpan>,
        events: Vec<CapturedEvent>,
    }

    #[derive(Clone, Default)]
    pub(crate) struct Capture {
        state: Arc<Mutex<CaptureState>>,
    }

    struct FieldRecorder<'a>(&'a mut BTreeMap<String, String>);

    impl Visit for FieldRecorder<'_> {
        fn record_str(&mut self, field: &Field, value: &str) {
            self.0.insert(field.name().to_string(), value.to_string());
        }

        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            self.0
                .insert(field.name().to_string(), format!("{value:?}"));
        }

        fn record_u64(&mut self, field: &Field, value: u64) {
            self.0.insert(field.name().to_string(), value.to_string());
        }

        fn record_i64(&mut self, field: &Field, value: i64) {
            self.0.insert(field.name().to_string(), value.to_string());
        }

        fn record_bool(&mut self, field: &Field, value: bool) {
            self.0.insert(field.name().to_string(), value.to_string());
        }
    }

    #[derive(Clone)]
    struct CaptureLayer {
        state: Arc<Mutex<CaptureState>>,
    }

    impl<S> Layer<S> for CaptureLayer
    where
        S: Subscriber + for<'a> LookupSpan<'a>,
    {
        fn on_new_span(&self, attrs: &Attributes<'_>, id: &Id, ctx: Context<'_, S>) {
            let mut fields = BTreeMap::new();
            attrs.record(&mut FieldRecorder(&mut fields));
            let parent = if attrs.is_root() {
                None
            } else if attrs.is_contextual() {
                ctx.current_span().id().cloned()
            } else {
                attrs.parent().cloned()
            }
            .map(|id| id.into_u64());
            self.state.lock().unwrap().spans.insert(
                id.into_u64(),
                CapturedSpan {
                    name: attrs.metadata().name(),
                    target: attrs.metadata().target(),
                    fields,
                    parent,
                },
            );
        }

        fn on_record(&self, id: &Id, values: &Record<'_>, _ctx: Context<'_, S>) {
            let mut fields = BTreeMap::new();
            values.record(&mut FieldRecorder(&mut fields));
            if let Some(span) = self
                .state
                .lock()
                .unwrap()
                .spans
                .get_mut(&id.clone().into_u64())
            {
                span.fields.extend(fields);
            }
        }

        fn on_event(&self, event: &Event<'_>, ctx: Context<'_, S>) {
            let mut fields = BTreeMap::new();
            event.record(&mut FieldRecorder(&mut fields));
            let current = ctx.event_span(event).map(|span| span.id().into_u64());
            let mut state = self.state.lock().unwrap();
            let mut ancestry = Vec::new();
            let mut next = current;
            while let Some(id) = next {
                let Some(span) = state.spans.get(&id) else {
                    break;
                };
                ancestry.push(span.clone());
                next = span.parent;
            }
            ancestry.reverse();
            state.events.push(CapturedEvent {
                name: event.metadata().name(),
                target: event.metadata().target(),
                level: *event.metadata().level(),
                fields,
                ancestry,
            });
        }
    }

    impl Capture {
        pub(crate) fn dispatch(&self) -> tracing::Dispatch {
            tracing::Dispatch::new(tracing_subscriber::registry().with(CaptureLayer {
                state: Arc::clone(&self.state),
            }))
        }

        pub(crate) fn install_global(&self) {
            let subscriber = tracing_subscriber::registry().with(CaptureLayer {
                state: Arc::clone(&self.state),
            });
            tracing::subscriber::set_global_default(subscriber)
                .expect("test capture global subscriber");
        }

        pub(crate) fn events(&self) -> Vec<CapturedEvent> {
            self.state.lock().unwrap().events.clone()
        }

        pub(crate) fn span_ancestries(&self, name: &str) -> Vec<Vec<CapturedSpan>> {
            let state = self.state.lock().unwrap();
            state
                .spans
                .values()
                .filter(|span| span.name == name)
                .map(|span| {
                    let mut chain = Vec::new();
                    let mut current = Some(span);
                    while let Some(span) = current {
                        chain.push(span.clone());
                        current = span.parent.and_then(|id| state.spans.get(&id));
                    }
                    chain.reverse();
                    chain
                })
                .collect()
        }

        pub(crate) fn all_field_values(&self) -> Vec<String> {
            let state = self.state.lock().unwrap();
            let mut values: Vec<String> = state
                .spans
                .values()
                .flat_map(|span| span.fields.values().cloned())
                .collect();
            for event in &state.events {
                values.extend(event.fields.values().cloned());
            }
            values
        }
    }

    static GLOBAL: OnceLock<Capture> = OnceLock::new();

    pub(crate) fn global() -> Capture {
        GLOBAL
            .get_or_init(|| {
                let capture = Capture::default();
                capture.install_global();
                capture
            })
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{Call, ModelError, Stop};
    use std::collections::VecDeque;
    use std::sync::Mutex;

    struct ScriptedModel {
        replies: Mutex<VecDeque<Result<Reply, Stop>>>,
        requests: Mutex<Vec<Arc<Request>>>,
    }

    impl Model for ScriptedModel {
        fn attempt(
            &self,
            req: Arc<Request>,
            _cancel: CancelToken,
            emit: Arc<dyn Fn(Preview) + Send + Sync>,
        ) -> Pending<'_, Result<Reply, ModelError>> {
            self.requests.lock().unwrap().push(req.clone());
            emit(Preview::Text("preview".into()));
            let next = self
                .replies
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected model attempt");
            Box::pin(async move { next.map_err(ModelError::from) })
        }
    }

    fn address(model: &str) -> ModelAddress {
        ModelAddress {
            model: model.into(),
            connection: "conn".into(),
        }
    }

    #[tokio::test]
    async fn direct_model_uses_injected_model_and_alias_rules() {
        let model = Arc::new(ScriptedModel {
            replies: Mutex::new(VecDeque::from([Ok(Reply {
                thinking: String::new(),
                sources: Vec::new(),
                effort: None,
                replay: None,

                usage: None,
                metadata: None,
                text: "summary".into(),
                calls: vec![Call {
                    id: "c1".into(),
                    name: "x".into(),
                    args: "{}".into(),
                }],
            })])),
            requests: Mutex::new(Vec::new()),
        });
        let resolver: Arc<dyn ModelResolver> = Arc::new(
            FixedResolver::new(address("default-model"))
                .with_alias("cheap", address("cheap-model")),
        );
        let previews = Arc::new(Mutex::new(Vec::new()));
        let sink = previews.clone();
        let direct = InjectedDirectModel::new(
            model.clone(),
            resolver,
            Arc::new(move |p| sink.lock().unwrap().push(p)),
        );

        let reply = direct
            .request(
                DirectRequest {
                    web_search: false,
                    effort: None,
                    model: Some("cheap".into()),
                    input: vec![Message::Instruction("summarize".into())],
                    tools: Vec::new(),
                },
                CancelToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(reply.text, "summary");
        {
            let requests = model.requests.lock().unwrap();
            assert_eq!(requests[0].model, "cheap-model");
            assert_eq!(requests[0].input.len(), 1);
            assert!(requests[0].tools.is_empty());
        }
        assert_eq!(
            *previews.lock().unwrap(),
            vec![Preview::Text("preview".into())]
        );

        // Unknown alias: error, and the model is never called.
        let before = model.requests.lock().unwrap().len();
        let err = direct
            .request(
                DirectRequest {
                    web_search: false,
                    effort: None,
                    model: Some("nope".into()),
                    input: Vec::new(),
                    tools: Vec::new(),
                },
                CancelToken::new(),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, Fault::Invalid(_)));
        assert_eq!(model.requests.lock().unwrap().len(), before);
    }

    #[tokio::test]
    async fn direct_model_cancelled_token_never_calls_model() {
        let model = Arc::new(ScriptedModel {
            replies: Mutex::new(VecDeque::new()),
            requests: Mutex::new(Vec::new()),
        });
        let direct = InjectedDirectModel::new(
            model.clone(),
            Arc::new(FixedResolver::new(address("m"))),
            Arc::new(|_| {}),
        );
        let token = CancelToken::new();
        token.cancel();
        let err = direct
            .request(
                DirectRequest {
                    web_search: false,
                    effort: None,
                    model: None,
                    input: Vec::new(),
                    tools: Vec::new(),
                },
                token,
            )
            .await
            .unwrap_err();
        assert_eq!(err, Fault::Cancelled);
        assert!(model.requests.lock().unwrap().is_empty());
    }

    /// Signals when the gated callback future holding it is dropped.
    struct DropSignal(Option<oneshot::Sender<()>>);

    impl Drop for DropSignal {
        fn drop(&mut self) {
            if let Some(tx) = self.0.take() {
                let _ = tx.send(());
            }
        }
    }

    struct GateOwner {
        gate_rx: Option<oneshot::Receiver<ResultOf<JsonValue>>>,
        started_tx: Option<oneshot::Sender<()>>,
        drop_tx: Option<oneshot::Sender<()>>,
        seen: Arc<Mutex<Vec<(String, String)>>>,
    }

    impl VmOwner for GateOwner {
        fn invoke(&mut self, req: InvokeRequest) -> Pending<'static, ResultOf<JsonValue>> {
            self.seen
                .lock()
                .unwrap()
                .push((req.owner.clone(), req.export.clone()));
            if let Some(tx) = self.started_tx.take() {
                let _ = tx.send(());
            }
            if let Some(rx) = self.gate_rx.take() {
                let guard = DropSignal(self.drop_tx.take());
                Box::pin(async move {
                    let _guard = guard;
                    rx.await.unwrap_or(Err(Fault::Cancelled))
                })
            } else {
                let value = req.args.into_iter().next().unwrap_or(JsonValue::Null);
                Box::pin(async move { Ok(value) })
            }
        }
    }

    #[tokio::test]
    async fn generation_scope_captured_before_retirement_is_refused() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let host = spawn_owner(GateOwner {
            gate_rx: None,
            started_tx: None,
            drop_tx: None,
            seen: seen.clone(),
        });
        let (generation, cancel) = host.generation_scope();
        assert_eq!(host.bump_generation(), generation + 1);
        assert!(cancel.is_cancelled());
        let (next, fresh) = host.generation_scope();
        assert_eq!(next, generation + 1);
        assert!(!fresh.is_cancelled());
        let req = InvokeRequest::new(
            generation,
            cancel,
            "ghost",
            "export",
            CallbackKind::Export,
            vec![],
        );
        assert_eq!(host.invoke(req).await, Err(Fault::Cancelled));
        assert!(seen.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn invoke_for_retired_generation_fails_without_reaching_owner() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let host = spawn_owner(GateOwner {
            gate_rx: None,
            started_tx: None,
            drop_tx: None,
            seen: seen.clone(),
        });
        let req = InvokeRequest::new(
            999,
            CancelToken::new(),
            "ghost",
            "export",
            CallbackKind::Export,
            vec![],
        );
        assert_eq!(host.invoke(req).await, Err(Fault::Cancelled));
        assert!(seen.lock().unwrap().is_empty());
    }

    /// Owner whose outer callback re-enters the host for a nested invoke
    /// and awaits it — the shape that deadlocks a serial owner loop.
    struct NestedOwner {
        host: Arc<Mutex<Option<HostHandle>>>,
        started_tx: Option<oneshot::Sender<()>>,
    }

    impl VmOwner for NestedOwner {
        fn invoke(&mut self, req: InvokeRequest) -> Pending<'static, ResultOf<JsonValue>> {
            if req.export == "inner" {
                let value = req.args.into_iter().next().unwrap_or(JsonValue::Null);
                return Box::pin(async move { Ok(value) });
            }
            if let Some(tx) = self.started_tx.take() {
                let _ = tx.send(());
            }
            let host = self.host.lock().unwrap().clone();
            let generation = req.generation;
            let cancel = req.cancel.clone();
            Box::pin(async move {
                let host = host.expect("host installed");
                let inner = InvokeRequest::new(
                    generation,
                    cancel,
                    "nested-owner",
                    "inner",
                    CallbackKind::Tool,
                    vec![JsonValue::String("inner-result".into())],
                );
                let value = host.invoke(inner).await?;
                Ok(serde_json::json!({ "nested": value }))
            })
        }
    }

    #[tokio::test]
    async fn dropped_caller_cancels_gated_callback_without_another_invoke() {
        let (gate_tx, gate_rx) = oneshot::channel();
        let (started_tx, started_rx) = oneshot::channel();
        let (dropped_tx, dropped_rx) = oneshot::channel();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let host = spawn_owner(GateOwner {
            gate_rx: Some(gate_rx),
            started_tx: Some(started_tx),
            drop_tx: Some(dropped_tx),
            seen: seen.clone(),
        });
        let req = InvokeRequest::new(
            host.generation(),
            host.cancel_token(),
            "owner-a",
            "export",
            CallbackKind::Export,
            vec![JsonValue::Null],
        );
        // Drive the caller's invoke future exactly once: it submits to the
        // owner and then waits on the reply channel.
        let mut caller = Box::pin(host.invoke(req));
        let waker = futures_util::task::noop_waker();
        let mut cx = std::task::Context::from_waker(&waker);
        assert!(matches!(
            std::future::Future::poll(caller.as_mut(), &mut cx),
            std::task::Poll::Pending
        ));
        // Barrier: the owner is inside the gated callback.
        started_rx.await.unwrap();
        assert_eq!(seen.lock().unwrap().len(), 1);

        // Dropping the caller closes the reply channel; the owner must
        // cancel the gated callback on that signal alone — no further
        // invoke is sent to wake the loop.
        drop(caller);
        tokio::time::timeout(std::time::Duration::from_secs(5), dropped_rx)
            .await
            .expect("gated callback kept running after the caller was dropped")
            .unwrap();
        drop(gate_tx);
    }

    /// Retiring a generation ends its running callback with `Cancelled`, even
    /// when the request token never fires and even when the callback's result
    /// is already there. The owner stays usable for the next generation.
    #[tokio::test]
    async fn retired_generation_cancels_callback_and_discards_a_late_result() {
        for late_result in [false, true] {
            let (gate_tx, gate_rx) = oneshot::channel();
            let (started_tx, started_rx) = oneshot::channel();
            let seen = Arc::new(Mutex::new(Vec::new()));
            let host = spawn_owner(GateOwner {
                gate_rx: Some(gate_rx),
                started_tx: Some(started_tx),
                drop_tx: None,
                seen: seen.clone(),
            });
            let invoke = |token: CancelToken, value: &str| {
                let req = InvokeRequest::new(
                    host.generation(),
                    token,
                    "owner-a",
                    "export",
                    CallbackKind::Export,
                    vec![JsonValue::String(value.into())],
                );
                let host = host.clone();
                tokio::spawn(async move { host.invoke(req).await })
            };
            let pending = invoke(CancelToken::new(), "stale");
            // Barrier: the owner has taken the invoke before we retire it.
            started_rx.await.unwrap();
            assert_eq!(seen.lock().unwrap().len(), 1);
            host.bump_generation();
            let mut gate_tx = Some(gate_tx);
            if late_result {
                let gate = gate_tx.take().unwrap();
                gate.send(Ok(JsonValue::String("late".into()))).unwrap();
            }
            let result = tokio::time::timeout(std::time::Duration::from_secs(5), pending)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(result, Err(Fault::Cancelled), "late_result {late_result}");

            assert_eq!(
                invoke(host.cancel_token(), "fresh").await.unwrap(),
                Ok(JsonValue::String("fresh".into()))
            );
        }
    }

    #[tokio::test]
    async fn nested_reentry_completes_while_outer_callback_is_suspended() {
        let slot = Arc::new(Mutex::new(None));
        let (started_tx, started_rx) = oneshot::channel();
        let host = spawn_owner(NestedOwner {
            host: slot.clone(),
            started_tx: Some(started_tx),
        });
        *slot.lock().unwrap() = Some(host.clone());

        let req = InvokeRequest::new(
            host.generation(),
            host.cancel_token(),
            "outer-owner",
            "outer",
            CallbackKind::Tool,
            vec![],
        );
        let pending = tokio::spawn({
            let host = host.clone();
            async move { host.invoke(req).await }
        });
        // Outer callback is running (and about to suspend on the nested
        // invoke) before we await its result.
        started_rx.await.unwrap();
        let result = tokio::time::timeout(std::time::Duration::from_secs(5), pending)
            .await
            .expect("nested invoke deadlocked behind the outer callback")
            .unwrap();
        assert_eq!(result, Ok(serde_json::json!({ "nested": "inner-result" })));
    }

    struct GatedModel {
        gate_rx: Mutex<Option<oneshot::Receiver<()>>>,
        started_tx: Mutex<Option<oneshot::Sender<()>>>,
    }

    impl Model for GatedModel {
        fn attempt(
            &self,
            _req: Arc<Request>,
            _cancel: CancelToken,
            _emit: Arc<dyn Fn(Preview) + Send + Sync>,
        ) -> Pending<'_, Result<Reply, ModelError>> {
            let held = self.started_tx.lock().unwrap().take();
            if let Some(tx) = held {
                let _ = tx.send(());
            }
            let gate = self.gate_rx.lock().unwrap().take();
            Box::pin(async move {
                match gate {
                    Some(rx) => {
                        let _ = rx.await;
                        Ok(Reply {
                            thinking: String::new(),
                            sources: Vec::new(),
                            effort: None,
                            replay: None,

                            usage: None,
                            metadata: None,
                            text: "late".into(),
                            calls: Vec::new(),
                        })
                    }
                    None => Ok(Reply {
                        thinking: String::new(),
                        sources: Vec::new(),
                        effort: None,
                        replay: None,

                        usage: None,
                        metadata: None,
                        text: String::new(),
                        calls: Vec::new(),
                    }),
                }
            })
        }
    }

    #[tokio::test]
    async fn direct_model_attempt_races_cancellation() {
        let (started_tx, started_rx) = oneshot::channel();
        let (gate_tx, gate_rx) = oneshot::channel();
        let direct = InjectedDirectModel::new(
            Arc::new(GatedModel {
                gate_rx: Mutex::new(Some(gate_rx)),
                started_tx: Mutex::new(Some(started_tx)),
            }),
            Arc::new(FixedResolver::new(address("m"))),
            Arc::new(|_| {}),
        );
        let token = CancelToken::new();
        let direct = Arc::new(direct);
        let pending = tokio::spawn({
            let direct = direct.clone();
            let token = token.clone();
            async move {
                direct
                    .request(
                        DirectRequest {
                            web_search: false,
                            effort: None,
                            model: None,
                            input: Vec::new(),
                            tools: Vec::new(),
                        },
                        token,
                    )
                    .await
            }
        });
        // The model attempt is in flight and gated; cancelling must win
        // the race without releasing the gate.
        started_rx.await.unwrap();
        token.cancel();
        let result = tokio::time::timeout(std::time::Duration::from_secs(5), pending)
            .await
            .expect("direct request did not race cancellation")
            .unwrap();
        assert_eq!(result, Err(Fault::Cancelled));
        drop(gate_tx);
    }

    // Ensure the ToolContext shape compiles for nested routing.

    mod tracing_tests {
        use super::*;
        use crate::runtime::test_capture::Capture;
        use std::collections::HashMap;

        fn text(fields: &std::collections::BTreeMap<String, String>, key: &str) -> String {
            fields
                .get(key)
                .unwrap_or_else(|| panic!("missing field {key} in {fields:?}"))
                .clone()
        }

        fn event_marker(event: &crate::runtime::test_capture::CapturedEvent) -> Option<String> {
            event.fields.get("marker").cloned()
        }

        fn scoped_capture() -> (Capture, tracing::dispatcher::DefaultGuard) {
            // Keep a global capture installed so callsite interest remains
            // enabled while tests without a subscriber run in parallel.
            let _ = crate::runtime::test_capture::global();
            let capture = Capture::default();
            let dispatch = capture.dispatch();
            let guard = tracing::dispatcher::set_default(&dispatch);
            (capture, guard)
        }

        struct RecordingOwner;

        impl VmOwner for RecordingOwner {
            fn invoke(&mut self, req: InvokeRequest) -> Pending<'static, ResultOf<JsonValue>> {
                let owner = req.owner.clone();
                tracing::info!(marker = "owner_sync", owner = %owner);
                Box::pin(async move {
                    tokio::task::yield_now().await;
                    tracing::info!(marker = "owner_poll", owner = %owner);
                    Ok(JsonValue::Null)
                })
            }
        }

        #[tokio::test(flavor = "current_thread")]
        async fn invoke_captures_the_span_current_when_first_polled_and_hides_payload() {
            let (capture, _default) = scoped_capture();
            let host = spawn_owner(RecordingOwner);
            let constructed = tracing::info_span!("constructed", phase = "construction");
            let polled = tracing::info_span!("polled", phase = "polling");
            let req = InvokeRequest::new(
                host.generation(),
                host.cancel_token(),
                "owner-safe",
                "EXPORT-SENTINEL",
                CallbackKind::Export,
                vec![JsonValue::String("ARGS-SENTINEL".into())],
            );
            // Constructing the future under `constructed` must not capture it;
            // polling under `polled` is what attaches the caller context.
            let future = constructed.in_scope(|| host.invoke(req));
            let result = future.instrument(polled.clone()).await;
            assert_eq!(result, Ok(JsonValue::Null));

            let events = capture.events();
            let mut seen = Vec::new();
            for event in &events {
                let Some(marker) = event_marker(event) else {
                    continue;
                };
                if !matches!(marker.as_str(), "owner_sync" | "owner_poll") {
                    continue;
                }
                seen.push(marker.clone());
                let names: Vec<_> = event.ancestry.iter().map(|span| span.name).collect();
                assert_eq!(names, vec!["polled", "callback"], "{marker}: {event:?}");
                let callback = event.ancestry.last().unwrap();
                assert_eq!(text(&callback.fields, "kind"), "Export");
                assert_eq!(text(&callback.fields, "generation"), "1");
                assert_eq!(text(&callback.fields, "owner"), "owner-safe");
            }
            seen.sort();
            assert_eq!(seen, vec!["owner_poll", "owner_sync"]);

            let callbacks = capture.span_ancestries("callback");
            assert_eq!(callbacks.len(), 1, "{callbacks:?}");
            let callback = callbacks[0].last().unwrap();
            let mut keys: Vec<_> = callback.fields.keys().map(String::as_str).collect();
            keys.sort();
            assert_eq!(keys, vec!["generation", "kind", "outcome", "owner"]);
            assert_eq!(text(&callback.fields, "outcome"), "ok");

            let all = capture.all_field_values().join("\n");
            assert!(!all.contains("EXPORT-SENTINEL"), "{all}");
            assert!(!all.contains("ARGS-SENTINEL"), "{all}");
        }

        struct FailingCallbackOwner;

        impl VmOwner for FailingCallbackOwner {
            fn invoke(&mut self, req: InvokeRequest) -> Pending<'static, ResultOf<JsonValue>> {
                if req.owner == "plugin-cancel" {
                    return Box::pin(async { Err(Fault::Cancelled) });
                }
                Box::pin(async {
                    Err(Fault::Extension {
                        owner: "plugin-fail".into(),
                        message: "CALLBACK-SECRET-PAYLOAD".into(),
                    })
                })
            }
        }

        #[tokio::test(flavor = "current_thread")]
        async fn callback_failure_warns_with_category_and_records_outcome_without_content() {
            let (capture, _default) = scoped_capture();
            let host = spawn_owner(FailingCallbackOwner);
            let req = InvokeRequest::new(
                host.generation(),
                host.cancel_token(),
                "plugin-fail",
                "EXPORT-SENTINEL",
                CallbackKind::Event,
                vec![JsonValue::String("ARGS-SENTINEL".into())],
            );
            let result = host.invoke(req).await;
            assert!(matches!(result, Err(Fault::Extension { .. })));

            let spans = capture.span_ancestries("callback");
            assert_eq!(spans.len(), 1, "{spans:?}");
            let fields = &spans[0].last().unwrap().fields;
            assert_eq!(text(fields, "outcome"), "error");
            assert_eq!(text(fields, "kind"), "Event");
            assert_eq!(text(fields, "owner"), "plugin-fail");

            let events = capture.events();
            let failed: Vec<_> = events
                .iter()
                .filter(|event| event.name == "callback.failed")
                .collect();
            assert_eq!(failed.len(), 1, "{events:?}");
            let event = failed[0];
            assert_eq!(event.level, tracing::Level::WARN);
            assert_eq!(event.target, "mote::runtime");
            assert_eq!(text(&event.fields, "outcome"), "error");
            assert_eq!(text(&event.fields, "category"), "extension");
            assert_eq!(
                event
                    .ancestry
                    .iter()
                    .find(|span| span.name == "callback")
                    .expect("parented to callback span")
                    .fields
                    .get("owner")
                    .map(String::as_str),
                Some("plugin-fail")
            );
            let all = capture.all_field_values().join("\n");
            assert!(!all.contains("CALLBACK-SECRET-PAYLOAD"), "{all}");
            assert!(!all.contains("EXPORT-SENTINEL"), "{all}");
            assert!(!all.contains("ARGS-SENTINEL"), "{all}");
        }

        #[tokio::test(flavor = "current_thread")]
        async fn callback_cancel_records_outcome_without_warning() {
            let (capture, _default) = scoped_capture();
            let host = spawn_owner(FailingCallbackOwner);
            let req = InvokeRequest::new(
                host.generation(),
                host.cancel_token(),
                "plugin-cancel",
                "cancel",
                CallbackKind::Timer,
                vec![],
            );
            assert_eq!(host.invoke(req).await, Err(Fault::Cancelled));
            let spans = capture.span_ancestries("callback");
            assert_eq!(spans.len(), 1, "{spans:?}");
            let fields = &spans[0].last().unwrap().fields;
            assert_eq!(text(fields, "outcome"), "cancelled");
            assert!(
                capture
                    .events()
                    .iter()
                    .all(|event| event.level != tracing::Level::WARN),
                "{:?}",
                capture.events()
            );
        }

        struct OuterControl {
            started: oneshot::Sender<()>,
            gate: oneshot::Receiver<()>,
            nested_done: oneshot::Sender<()>,
        }

        struct InterleaveOwner {
            host: Arc<Mutex<Option<HostHandle>>>,
            controls: Arc<Mutex<HashMap<String, OuterControl>>>,
        }

        impl InterleaveOwner {
            fn emit_sync(&self, marker: &'static str, label: &str) {
                tracing::info!(marker = marker, label = %label);
            }
        }

        impl VmOwner for InterleaveOwner {
            fn invoke(&mut self, req: InvokeRequest) -> Pending<'static, ResultOf<JsonValue>> {
                if let Some(label) = req.owner.strip_prefix("plugin-") {
                    let label = label.to_string();
                    let control = self
                        .controls
                        .lock()
                        .unwrap()
                        .remove(&label)
                        .expect("outer control");
                    let host = self.host.lock().unwrap().clone().expect("host installed");
                    self.emit_sync("outer_sync", &label);
                    let generation = req.generation;
                    let cancel = req.cancel.clone();
                    Box::pin(async move {
                        tracing::info!(marker = "outer_first_poll", label = %label);
                        let _ = control.started.send(());
                        let _ = control.gate.await;
                        tracing::info!(marker = "outer_after_gate", label = %label);
                        let inner = InvokeRequest::new(
                            generation,
                            cancel,
                            format!("nested-{label}"),
                            "inner",
                            CallbackKind::Tool,
                            vec![],
                        );
                        let value = host.invoke(inner).await?;
                        tracing::info!(marker = "outer_done", label = %label);
                        let _ = control.nested_done.send(());
                        Ok(value)
                    })
                } else if let Some(label) = req.owner.strip_prefix("nested-") {
                    let label = label.to_string();
                    self.emit_sync("nested_sync", &label);
                    Box::pin(async move {
                        tracing::info!(marker = "nested_first_poll", label = %label);
                        tokio::task::yield_now().await;
                        tracing::info!(marker = "nested_after_yield", label = %label);
                        Ok(JsonValue::String(format!("nested-{label}")))
                    })
                } else {
                    unreachable!("unexpected owner {}", req.owner)
                }
            }
        }

        fn check_lineage(
            events: &[crate::runtime::test_capture::CapturedEvent],
            label: &str,
            turn: &str,
        ) {
            let mut markers = Vec::new();
            for event in events {
                if event.fields.get("label").map(String::as_str) != Some(label) {
                    continue;
                }
                let marker = event.fields.get("marker").expect("marker");
                markers.push(marker.clone());
                let turn_span = event
                    .ancestry
                    .iter()
                    .find(|span| span.name == "turn")
                    .expect("turn ancestor");
                assert_eq!(text(&turn_span.fields, "turn"), turn, "{event:?}");
                let tool_span = event
                    .ancestry
                    .iter()
                    .find(|span| span.name == "tool")
                    .expect("tool ancestor");
                assert_eq!(text(&tool_span.fields, "tool"), label, "{event:?}");
                let callbacks: Vec<_> = event
                    .ancestry
                    .iter()
                    .filter(|span| span.name == "callback")
                    .collect();
                let nested = marker.starts_with("nested_");
                assert_eq!(
                    callbacks.len(),
                    if nested { 2 } else { 1 },
                    "{marker}: {event:?}"
                );
                let outer = callbacks[0];
                assert_eq!(text(&outer.fields, "owner"), format!("plugin-{label}"));
                assert_eq!(text(&outer.fields, "kind"), "Tool");
                assert_eq!(text(&outer.fields, "generation"), "1");
                if nested {
                    let inner = callbacks[1];
                    assert_eq!(text(&inner.fields, "owner"), format!("nested-{label}"));
                    assert_eq!(text(&inner.fields, "kind"), "Tool");
                    assert_eq!(text(&inner.fields, "generation"), "1");
                }
                // No event may carry the other caller's tool ancestry.
                assert!(!event.ancestry.iter().any(|span| {
                    span.name == "tool"
                        && span.fields.get("tool").is_some_and(|other| other != label)
                }));
            }
            markers.sort();
            let mut expected = vec![
                "outer_sync",
                "outer_first_poll",
                "outer_after_gate",
                "outer_done",
                "nested_sync",
                "nested_first_poll",
                "nested_after_yield",
            ];
            expected.sort();
            assert_eq!(markers, expected, "label {label}: {events:?}");
        }

        #[tokio::test(flavor = "current_thread")]
        async fn interleaved_callbacks_and_nested_invokes_keep_their_caller_ancestry() {
            let (capture, _default) = scoped_capture();
            let (started_a_tx, started_a_rx) = oneshot::channel();
            let (started_b_tx, started_b_rx) = oneshot::channel();
            let (gate_a_tx, gate_a_rx) = oneshot::channel();
            let (gate_b_tx, gate_b_rx) = oneshot::channel();
            let (nested_a_tx, nested_a_rx) = oneshot::channel();
            let (nested_b_tx, nested_b_rx) = oneshot::channel();
            let controls = Arc::new(Mutex::new(HashMap::from([
                (
                    "a".to_string(),
                    OuterControl {
                        started: started_a_tx,
                        gate: gate_a_rx,
                        nested_done: nested_a_tx,
                    },
                ),
                (
                    "b".to_string(),
                    OuterControl {
                        started: started_b_tx,
                        gate: gate_b_rx,
                        nested_done: nested_b_tx,
                    },
                ),
            ])));
            let slot = Arc::new(Mutex::new(None));
            let host = spawn_owner(InterleaveOwner {
                host: slot.clone(),
                controls,
            });
            *slot.lock().unwrap() = Some(host.clone());

            let turn_a = tracing::info_span!("turn", turn = 1);
            let tool_a = turn_a.in_scope(|| tracing::info_span!("tool", tool = "a"));
            let turn_b = tracing::info_span!("turn", turn = 2);
            let tool_b = turn_b.in_scope(|| tracing::info_span!("tool", tool = "b"));

            let release = tokio::spawn(async move {
                started_a_rx.await.unwrap();
                started_b_rx.await.unwrap();
                gate_b_tx.send(()).unwrap();
                nested_b_rx.await.unwrap();
                gate_a_tx.send(()).unwrap();
                nested_a_rx.await.unwrap();
            });

            let req_a = InvokeRequest::new(
                host.generation(),
                host.cancel_token(),
                "plugin-a",
                "outer",
                CallbackKind::Tool,
                vec![],
            );
            let req_b = InvokeRequest::new(
                host.generation(),
                host.cancel_token(),
                "plugin-b",
                "outer",
                CallbackKind::Tool,
                vec![],
            );
            let call_a = host.invoke(req_a).instrument(tool_a.clone());
            let call_b = host.invoke(req_b).instrument(tool_b.clone());
            let (result_a, result_b) = tokio::join!(call_a, call_b);
            assert_eq!(result_a, Ok(JsonValue::String("nested-a".into())));
            assert_eq!(result_b, Ok(JsonValue::String("nested-b".into())));
            release.await.unwrap();

            let events = capture.events();
            check_lineage(&events, "a", "1");
            check_lineage(&events, "b", "2");
        }

        fn direct_req(input_sentinel: &str, tool_sentinel: &str) -> DirectRequest {
            DirectRequest {
                web_search: false,
                effort: None,
                model: Some("ALIAS-SENTINEL".into()),
                input: vec![Message::Instruction(input_sentinel.into())],
                tools: vec![Definition {
                    availability: crate::contracts::Availability::Everywhere,
                    name: "TOOL-NAME-SENTINEL".into(),
                    description: "TOOL-DESCRIPTION-SENTINEL".into(),
                    schema: tool_sentinel.into(),
                }],
            }
        }

        #[tokio::test(flavor = "current_thread")]
        async fn direct_model_span_records_route_counts_and_success_without_content() {
            let (capture, _default) = scoped_capture();
            let model = Arc::new(ScriptedModel {
                replies: Mutex::new(VecDeque::from([Ok(Reply {
                    thinking: "THINKING-SENTINEL".into(),
                    sources: Vec::new(),
                    effort: None,
                    replay: None,
                    usage: None,
                    metadata: None,
                    text: "REPLY-SENTINEL".into(),
                    calls: Vec::new(),
                })])),
                requests: Mutex::new(Vec::new()),
            });
            let direct = InjectedDirectModel::new(
                model,
                Arc::new(
                    FixedResolver::new(address("model-x"))
                        .with_alias("ALIAS-SENTINEL", address("model-x")),
                ),
                Arc::new(|_| {}),
            );
            let caller = tracing::info_span!("turn", turn = 5);
            let tool = caller.in_scope(|| tracing::info_span!("tool", tool = "direct-tool"));
            let result = direct
                .request(
                    direct_req("INPUT-SENTINEL", "\"TOOL-SCHEMA-SENTINEL\""),
                    CancelToken::new(),
                )
                .instrument(tool.clone())
                .await;
            assert!(result.is_ok());

            let spans = capture.span_ancestries("model.direct");
            assert_eq!(spans.len(), 1, "{spans:?}");
            let chain = &spans[0];
            let names: Vec<_> = chain.iter().map(|span| span.name).collect();
            assert_eq!(names, vec!["turn", "tool", "model.direct"]);
            let direct_span = chain.last().unwrap();
            assert_eq!(text(&direct_span.fields, "direct"), "true");
            assert_eq!(text(&direct_span.fields, "connection"), "conn");
            assert_eq!(text(&direct_span.fields, "model"), "model-x");
            assert_eq!(text(&direct_span.fields, "input_count"), "1");
            assert_eq!(text(&direct_span.fields, "tool_count"), "1");
            assert_eq!(text(&direct_span.fields, "effort"), "default");
            assert_eq!(text(&direct_span.fields, "outcome"), "ok");
            assert!(direct_span.fields.contains_key("elapsed_ms"));
            assert!(!direct_span.fields.contains_key("stop"));

            assert!(
                capture
                    .events()
                    .iter()
                    .all(|event| event.level != tracing::Level::WARN),
                "successful direct request must not warn: {:?}",
                capture.events()
            );
            let all = capture.all_field_values().join("\n");
            for sentinel in [
                "INPUT-SENTINEL",
                "TOOL-NAME-SENTINEL",
                "TOOL-DESCRIPTION-SENTINEL",
                "TOOL-SCHEMA-SENTINEL",
                "REPLY-SENTINEL",
                "THINKING-SENTINEL",
                "ALIAS-SENTINEL",
            ] {
                assert!(!all.contains(sentinel), "leaked {sentinel}: {all}");
            }
        }

        struct FailingModel {
            error: ModelError,
        }

        impl Model for FailingModel {
            fn attempt(
                &self,
                _req: Arc<Request>,
                _cancel: CancelToken,
                _emit: Arc<dyn Fn(Preview) + Send + Sync>,
            ) -> Pending<'_, Result<Reply, ModelError>> {
                let error = self.error.clone();
                Box::pin(async move { Err(error) })
            }
        }

        #[tokio::test(flavor = "current_thread")]
        async fn direct_model_failure_records_typed_stop_and_http_status_without_raw_error() {
            let (capture, _default) = scoped_capture();
            let direct = InjectedDirectModel::new(
                Arc::new(FailingModel {
                    error: ModelError::with_code(
                        Stop::AuthDenied,
                        "RAW-CODE-SENTINEL",
                        "RAW-MESSAGE-SENTINEL",
                    )
                    .with_http_status(401),
                }),
                Arc::new(
                    FixedResolver::new(address("model-y"))
                        .with_alias("ALIAS-SENTINEL", address("model-y")),
                ),
                Arc::new(|_| {}),
            );
            let result = direct
                .request(
                    direct_req("INPUT-SENTINEL", "\"TOOL-SCHEMA-SENTINEL\""),
                    CancelToken::new(),
                )
                .await;
            assert!(matches!(result, Err(Fault::Model(_))));

            let spans = capture.span_ancestries("model.direct");
            assert_eq!(spans.len(), 1, "{spans:?}");
            let fields = &spans[0].last().unwrap().fields;
            assert_eq!(text(fields, "outcome"), "error");
            assert_eq!(text(fields, "category"), "model");
            assert_eq!(text(fields, "stop"), "auth_denied");
            assert_eq!(text(fields, "http_status"), "401");
            let events = capture.events();
            let failed: Vec<_> = events
                .iter()
                .filter(|event| event.name == "model.direct.failed")
                .collect();
            assert_eq!(failed.len(), 1, "{events:?}");
            let event = failed[0];
            assert_eq!(event.level, tracing::Level::WARN);
            assert_eq!(event.target, "mote::runtime");
            assert_eq!(text(&event.fields, "outcome"), "error");
            assert_eq!(text(&event.fields, "category"), "model");
            assert_eq!(text(&event.fields, "stop"), "auth_denied");
            assert_eq!(text(&event.fields, "http_status"), "401");
            assert_eq!(
                event
                    .ancestry
                    .iter()
                    .find(|span| span.name == "model.direct")
                    .expect("parented to direct span")
                    .target,
                "mote::runtime"
            );
            let all = capture.all_field_values().join("\n");
            for sentinel in [
                "RAW-CODE-SENTINEL",
                "RAW-MESSAGE-SENTINEL",
                "INPUT-SENTINEL",
                "TOOL-SCHEMA-SENTINEL",
            ] {
                assert!(!all.contains(sentinel), "leaked {sentinel}: {all}");
            }
        }

        #[tokio::test(flavor = "current_thread")]
        async fn direct_resolution_failure_warns_with_static_fault_category() {
            let (capture, _default) = scoped_capture();
            let direct = InjectedDirectModel::new(
                Arc::new(FailingModel {
                    error: ModelError::new(Stop::Failed),
                }),
                Arc::new(FixedResolver::new(address("model-y"))),
                Arc::new(|_| {}),
            );
            let mut req = direct_req("INPUT-SENTINEL", "\"TOOL-SCHEMA-SENTINEL\"");
            req.model = Some("MISSING-ALIAS-SENTINEL".into());
            let result = direct.request(req, CancelToken::new()).await;
            assert!(matches!(result, Err(Fault::Invalid(_))));

            let spans = capture.span_ancestries("model.direct");
            assert_eq!(spans.len(), 1, "{spans:?}");
            let fields = &spans[0].last().unwrap().fields;
            assert_eq!(text(fields, "outcome"), "error");
            assert_eq!(text(fields, "category"), "invalid");
            assert!(!fields.contains_key("model"), "{fields:?}");
            assert!(!fields.contains_key("connection"), "{fields:?}");
            let events = capture.events();
            let failed: Vec<_> = events
                .iter()
                .filter(|event| event.name == "model.direct.failed")
                .collect();
            assert_eq!(failed.len(), 1, "{events:?}");
            let event = failed[0];
            assert_eq!(event.level, tracing::Level::WARN);
            assert_eq!(text(&event.fields, "category"), "invalid");
            assert_eq!(text(&event.fields, "outcome"), "error");
            let all = capture.all_field_values().join("\n");
            assert!(!all.contains("MISSING-ALIAS-SENTINEL"), "{all}");
            assert!(!all.contains("INPUT-SENTINEL"), "{all}");
        }

        #[tokio::test(flavor = "current_thread")]
        async fn confirmed_direct_cancel_stays_debug_not_warn() {
            let (capture, _default) = scoped_capture();
            let direct = InjectedDirectModel::new(
                Arc::new(FailingModel {
                    error: ModelError::new(Stop::Failed),
                }),
                Arc::new(FixedResolver::new(address("model-y"))),
                Arc::new(|_| {}),
            );
            let token = CancelToken::new();
            token.cancel();
            let result = direct
                .request(direct_req("INPUT-SENTINEL", "{}"), token)
                .await;
            assert_eq!(result, Err(Fault::Cancelled));
            let spans = capture.span_ancestries("model.direct");
            assert_eq!(spans.len(), 1, "{spans:?}");
            let fields = &spans[0].last().unwrap().fields;
            assert_eq!(text(fields, "outcome"), "cancelled");
            assert_eq!(text(fields, "stop"), "cancelled");
            let events = capture.events();
            assert!(
                events
                    .iter()
                    .all(|event| event.level != tracing::Level::WARN),
                "{events:?}"
            );
            let finished: Vec<_> = events
                .iter()
                .filter(|event| event.name == "model.direct.finished")
                .collect();
            assert_eq!(finished.len(), 1, "{events:?}");
            assert_eq!(finished[0].level, tracing::Level::DEBUG);
        }

        #[tokio::test(flavor = "current_thread")]
        async fn dropped_direct_request_stays_incomplete_not_success() {
            let (capture, _default) = scoped_capture();
            let (started_tx, started_rx) = oneshot::channel();
            let (gate_tx, gate_rx) = oneshot::channel();
            let direct = Arc::new(InjectedDirectModel::new(
                Arc::new(GatedModel {
                    gate_rx: Mutex::new(Some(gate_rx)),
                    started_tx: Mutex::new(Some(started_tx)),
                }),
                Arc::new(
                    FixedResolver::new(address("model-z"))
                        .with_alias("ALIAS-SENTINEL", address("model-z")),
                ),
                Arc::new(|_| {}),
            ));
            let tool = tracing::info_span!("tool", tool = "dropped-direct");
            let task = tokio::spawn(
                async move {
                    direct
                        .request(
                            direct_req("INPUT-SENTINEL", "\"TOOL-SCHEMA-SENTINEL\""),
                            CancelToken::new(),
                        )
                        .await
                }
                .instrument(tool),
            );
            started_rx.await.unwrap();
            task.abort();
            let _ = task.await;
            drop(gate_tx);

            let spans = capture.span_ancestries("model.direct");
            assert_eq!(spans.len(), 1, "{spans:?}");
            let fields = &spans[0].last().unwrap().fields;
            assert_eq!(text(fields, "outcome"), "incomplete");
            assert!(!fields.contains_key("stop"), "{fields:?}");
            assert!(!fields.contains_key("elapsed_ms"), "{fields:?}");
        }
    }
}
