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
    ContextSelect,
    ContextCompact,
    Tool,
    CompletionCheck,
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
    AutocompleteContribute,
    AutocompleteFilter,
    AutocompleteRanker,
    Export,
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

enum OwnerCommand {
    Invoke {
        req: InvokeRequest,
        reply: oneshot::Sender<ResultOf<JsonValue>>,
        /// Authoritative retirement token for `req.generation`, captured
        /// by the handle that submitted the invoke. Racing this token —
        /// not just the request-carried one — is what cancels the callback
        /// when its generation is retired.
        retirement: CancelToken,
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

    /// Retire the current generation: cancel its token, advance the
    /// generation, and notify the owner. Returns the new generation. The
    /// command channel is unbounded, so the cancellation notice cannot be
    /// lost to a full queue; racing futures observe the cancelled token
    /// regardless of notice delivery.
    pub fn bump_generation(&self) -> Generation {
        let (next, old) = {
            let mut guard = self.state.lock().unwrap();
            let next = guard.generation + 1;
            let old = std::mem::replace(&mut guard.cancel, CancelToken::new());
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
            let retirement = {
                let guard = state.lock().unwrap();
                if guard.generation != expected {
                    return Err(Fault::Cancelled);
                }
                guard.cancel.clone()
            };
            if let Err(err) = req.cancel.check() {
                return Err(err);
            }
            let (reply_tx, reply_rx) = oneshot::channel();
            tx.send(OwnerCommand::Invoke {
                req,
                reply: reply_tx,
                retirement,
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
                            let callback = owner.invoke(req);
                            futures.push(async move {
                                let mut reply = reply;
                                let mut callback = Box::pin(callback);
                                let result = tokio::select! {
                                    biased;
                                    _ = retirement.cancelled() => Err(Fault::Cancelled),
                                    _ = request_cancel.cancelled() => Err(Fault::Cancelled),
                                    _ = reply.closed() => Err(Fault::Cancelled),
                                    result = &mut callback => result,
                                };
                                let _ = reply.send(result);
                            });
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
        }
    }
}

impl DirectModel for InjectedDirectModel {
    fn request(&self, req: DirectRequest, cancel: CancelToken) -> Pending<'_, ResultOf<Reply>> {
        let model = self.model.clone();
        let resolver = self.resolver.clone();
        let preview = self.preview.clone();
        Box::pin(async move {
            cancel.check()?;
            let ModelAddress {
                model: model_name,
                connection,
            } = resolver.resolve(req.model.as_deref())?;
            // The caller settles the requested choice; the target's own
            // capability decides the native mapping and output room.
            let route = crate::providers::EffortRoute::for_connection(&connection);
            let choice = req.effort.unwrap_or_default();
            let resolved = crate::effort::resolve_for_route(
                &route.provider,
                route.protocol,
                &model_name,
                choice,
                crate::effort::ResolveMode::Restored,
            )
            .map_err(|_| Fault::Invalid("effort resolution failed".into()))?;
            let request = Arc::new(Request {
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
                        reply.effort = Some(resolved);
                    }
                    Ok(reply)
                }
                Err(error) if error.is_cancelled() => Err(Fault::Cancelled),
                Err(error) => Err(Fault::Model(error)),
            }
        })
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
    Definition {
        availability: crate::contracts::Availability::Everywhere,
        name: name.into(),
        schema: schema.into(),
    }
}

// Keep `Message` referenced for documentation of the pass-through shapes.
#[allow(dead_code)]
fn _message_shape(_: &Message) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{Call, ModelError, Outcome, Status, Stop};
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
        let requests = model.requests.lock().unwrap();
        assert_eq!(requests[0].model, "cheap-model");
        assert_eq!(requests[0].input.len(), 1);
        assert!(requests[0].tools.is_empty());
        drop(requests);
        assert_eq!(
            *previews.lock().unwrap(),
            vec![Preview::Text("preview".into())]
        );

        // Unknown alias: error, and the model is never called.
        let before = model.requests.lock().unwrap().len();
        let err = direct
            .request(
                DirectRequest {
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
    async fn stale_generation_result_is_discarded() {
        let (gate_tx, gate_rx) = oneshot::channel();
        let (started_tx, started_rx) = oneshot::channel();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let host = spawn_owner(GateOwner {
            gate_rx: Some(gate_rx),
            started_tx: Some(started_tx),
            drop_tx: None,
            seen: seen.clone(),
        });
        let generation_value = host.generation();
        let req = InvokeRequest::new(
            generation_value,
            host.cancel_token(),
            "owner-a",
            "export",
            CallbackKind::Export,
            vec![JsonValue::String("late".into())],
        );
        let pending = tokio::spawn({
            let host = host.clone();
            async move { host.invoke(req).await }
        });
        // Barrier: the owner has taken the invoke before we retire it.
        started_rx.await.unwrap();
        assert_eq!(seen.lock().unwrap().len(), 1);
        host.bump_generation();
        gate_tx.send(Ok(JsonValue::String("late".into()))).unwrap();
        let result = tokio::time::timeout(std::time::Duration::from_secs(5), pending)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(result, Err(Fault::Cancelled));

        // A fresh-generation invoke succeeds on the same owner.
        let req = InvokeRequest::new(
            host.generation(),
            host.cancel_token(),
            "owner-b",
            "export",
            CallbackKind::Export,
            vec![JsonValue::String("fresh".into())],
        );
        assert_eq!(
            host.invoke(req).await,
            Ok(JsonValue::String("fresh".into()))
        );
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

    #[tokio::test]
    async fn retired_generation_cancels_callback_even_with_separate_request_token() {
        let (gate_tx, gate_rx) = oneshot::channel();
        let (started_tx, started_rx) = oneshot::channel();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let host = spawn_owner(GateOwner {
            gate_rx: Some(gate_rx),
            started_tx: Some(started_tx),
            drop_tx: None,
            seen: seen.clone(),
        });
        // The request carries its own token, never cancelled; only the
        // authoritative generation retirement token can cancel this call.
        let separate = CancelToken::new();
        assert!(!separate.is_cancelled());
        let req = InvokeRequest::new(
            host.generation(),
            separate,
            "owner-a",
            "export",
            CallbackKind::Export,
            vec![JsonValue::Null],
        );
        let pending = tokio::spawn({
            let host = host.clone();
            async move { host.invoke(req).await }
        });
        started_rx.await.unwrap();
        assert_eq!(seen.lock().unwrap().len(), 1);
        host.bump_generation();
        // The gate is never released: completion proves the retirement
        // race cancelled the callback.
        let result = tokio::time::timeout(std::time::Duration::from_secs(5), pending)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(result, Err(Fault::Cancelled));
        drop(gate_tx);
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
            if let Some(tx) = self.started_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            let gate = self.gate_rx.lock().unwrap().take();
            Box::pin(async move {
                match gate {
                    Some(rx) => {
                        let _ = rx.await;
                        Ok(Reply {
                            effort: None,
                            replay: None,

                            usage: None,
                            metadata: None,
                            text: "late".into(),
                            calls: Vec::new(),
                        })
                    }
                    None => Ok(Reply {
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
    #[test]
    fn tool_context_shape() {
        let outcome = Outcome {
            children: Vec::new(),
            id: "n1".into(),
            status: Status::Succeeded,
            content: "ok".into(),
        };
        let ctx = crate::contracts::ToolContext {
            scope: crate::contracts::ToolScope::OutsideCodeMode,
            call_id: outcome.id.clone(),
            generation: 1,
            cancel: CancelToken::new(),
            parent: Some("r1".into()),
        };
        assert_eq!(ctx.call_id, "n1");
        assert_eq!(ctx.parent.as_deref(), Some("r1"));
    }
}
