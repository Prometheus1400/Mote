//! Code Mode: a `codemode` tool whose JavaScript body runs in a
//! fresh rquickjs (0.15, `futures` + `parallel`) runtime per call
//! and reaches the registry only through the `tools` object built
//! for that call.
//!
//! JS contract (also stated in the tool description):
//!
//! - The script is an async function body: use top-level `await`
//!   and `return`. The final text is any `output(...)` lines plus
//!   the returned value (strings verbatim, anything else as JSON).
//! - `tools.<name>(args)` exists for every tool listed for the
//!   `InsideCodeMode` scope (including dynamic `tools[name](args)`).
//!   Each call returns a promise resolving to the child's
//!   `OutcomeData`: `{id, status, content}` with `status` one of
//!   `succeeded`, `rejected`, `failed`, `cancelled`, `unresolved`.
//!   Tool outcomes resolve the promise; they never reject it. A call
//!   whose task ends without an outcome resolves as `unresolved`, with
//!   an empty `id`.
//! - A tool that only scripts can call is not declared to the model,
//!   so the description says which there are and the script looks
//!   them up with `search` and `describe` ([`discovery`]).
//! - Calling a tool spawns the child at call time (admission is
//!   the spawn), even without `await`. When the script returns or
//!   throws, admission closes,
//!   but the engine still waits for every admitted child before
//!   settling the parent — children started but not awaited are
//!   drained, never dropped (Decision 0073).
//! - Children dispatch through `Tools::invoke_child` with an
//!   `InsideCodeMode`-scoped context, so `codemode` itself is never
//!   listed or bound inside, direct or through Lua (Decision
//!   0039), and each child keeps its own id, reports, outcome and
//!   the shared cancellation token. Child reports go to the parent's
//!   reporter independently of the JS promise.
//! - No host capabilities are ambient: a fresh runtime exposes only
//!   `tools`, `search`, `describe` and `output` over the standard JS
//!   intrinsics (no `fetch`, `process`, filesystem, or module loading).
//! - Cancellation is the shared parent token: it interrupts even a
//!   synchronous JS busy loop via the runtime interrupt handler and
//!   is forwarded to every child. The engine imposes no grace
//!   period of its own; the dispatch layer's cancellation grace
//!   bounds the wait externally (Decision 0032). Dropping the
//!   engine future sets a stop token that interrupts the script
//!   and aborts admitted children rather than leaving detached
//!   work behind.
//!
//! Threading: JS execution never runs on the caller's executor.
//! Each call offloads the whole script — runtime, script driver
//! and child tasks — to a `spawn_blocking` thread with a private
//! current-thread runtime, so a busy JS loop cannot starve the
//! executor that delivers the cancellation signal (the session
//! inbox runs on that same executor). Child tasks live and die
//! with that blocking runtime: when the caller future is dropped
//! the stop token aborts them and the runtime shuts down with the
//! blocking task.

use anyhow::Context as _;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use rquickjs::function::Opt;
use rquickjs::{
    CatchResultExt, CaughtError, Ctx, Exception, Function, Object, Promise, Type, Value as JsValue,
};
use serde_json::{Value, json};
use tokio::task::JoinSet;
use tracing::Instrument;

use crate::contracts::{
    Availability, Call, CancelToken, Definition, Fault, Namespace, Outcome, OutcomeData, Pending,
    ResultOf, Status, ToolContext, ToolScope, Tools,
};
use crate::tools::discovery;
use crate::tools::head_tail::HeadTailBuffer;

pub const CODEMODE_TOOL_NAME: &str = "codemode";

/// Results of `search` unless it says `limit`.
const SEARCH_LIMIT: usize = 8;

/// The most of a script's output that its result keeps.
const OUTPUT_BUDGET: usize = 128 * 1024;

/// Heap cap for each script runtime.
const MEMORY_LIMIT_BYTES: usize = 256 * 1024 * 1024;

const DESCRIPTION: &str = "Run a JavaScript function that calls other tools. Use it to make many calls at once, to \
feed the result of one into the next, or to cut large output down to what you need. `tools.<name>(args)`, or \
`tools[name](args)`, starts a call right away, even if not awaited, and returns a promise of `{id, status, content}`, \
where status is succeeded, rejected, failed, cancelled or unresolved. A failed call does not throw. The script ends only \
after every call it started has ended. `output(value)` adds a line to the result, and the returned value comes last, as \
JSON unless it is a string. Of more than 128 KiB only the start and the end are kept. Every call to this tool starts afresh, with no fetch, process or file system, and without \
`codemode` itself.";

pub fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "code": {
                "type": "string",
                "description": "The body of a JavaScript async function. Use top-level `await` and `return`."
            }
        },
        "required": ["code"],
        "additionalProperties": false
    })
}

/// The `codemode` definition: advertised and dispatchable only
/// outside Code Mode.
pub fn definition() -> Definition {
    Definition::with_availability(
        CODEMODE_TOOL_NAME,
        schema().to_string(),
        Availability::OutsideCodeModeOnly,
    )
    .described(DESCRIPTION)
}

/// Fresh rquickjs async runtime for one invocation. Kept here so
/// the pinned `futures`/`parallel` features are exercised.
pub fn new_runtime() -> Result<rquickjs::AsyncRuntime, rquickjs::Error> {
    rquickjs::AsyncRuntime::new()
}

/// The JavaScript engine behind one `codemode` call. `tools` is the
/// checked registry (`Arc<dyn Tools>` as installed by the session);
/// the engine dispatches children only via
/// `tools.invoke_child(parent, name, args)` with the parent context
/// forced to `InsideCodeMode` — preserving cancellation,
/// generation, parent and scope inheritance — and never hands JS
/// a raw router.
// `Send+Sync` mirrors the other tool-adjacent traits; the runtime
// itself is created per call inside `execute`.
pub trait CodeModeEngine: Send + Sync {
    fn execute<'a>(
        &'a self,
        tools: Arc<dyn Tools>,
        ctx: &'a ToolContext,
        code: String,
    ) -> Pending<'a, ResultOf<String>>;
}

/// rquickjs-backed engine. Unit struct: all per-call state (runtime,
/// admission registry, resolvers) is created inside `execute`.
pub struct QuickJsEngine;

impl CodeModeEngine for QuickJsEngine {
    fn execute<'a>(
        &'a self,
        tools: Arc<dyn Tools>,
        ctx: &'a ToolContext,
        code: String,
    ) -> Pending<'a, ResultOf<String>> {
        Box::pin(async move {
            let parent = ctx.clone();
            parent.cancel.check()?;
            // Children inherit this call's id, generation, parent
            // linkage and cancellation token, with the scope forced
            // inside Code Mode regardless of how the engine was
            // reached.
            let inside = ToolContext {
                scope: ToolScope::InsideCodeMode,
                ..parent.clone()
            };
            let defs = tools.definitions_scoped(&inside).await;
            parent.cancel.check()?;
            let namespaces = tools.namespaces();
            run_script(tools, parent, inside, (defs, namespaces), code).await
        })
    }
}

/// Parse and run one `codemode` call: validate `{"code": string}`
/// args exactly, then map the engine's final text to the call's
/// outcome under the call's own id. Cancellation of `ctx` is the
/// engine's to honour (it forwards `ctx.cancel` to children); a
/// cancelled engine surfaces as a `Cancelled` outcome here.
pub fn execute<'a>(
    engine: &'a dyn CodeModeEngine,
    tools: Arc<dyn Tools>,
    ctx: &'a ToolContext,
    call: &'a Call,
) -> Pending<'a, Outcome> {
    Box::pin(async move {
        let code = match parse_code(&call.args) {
            Ok(code) => code,
            Err(error) => {
                return Outcome::new(call.id.clone(), Status::Failed, format!("{error:#}"));
            }
        };
        match engine.execute(tools, ctx, code).await {
            Ok(text) => Outcome::new(call.id.clone(), Status::Succeeded, text),
            Err(Fault::Cancelled) => Outcome::new(call.id.clone(), Status::Cancelled, "cancelled"),
            // As text, so that its lines stay lines.
            Err(Fault::Invalid(reason)) => Outcome::new(
                call.id.clone(),
                Status::Failed,
                format!("codemode failed: {reason}"),
            ),
            Err(fault) => Outcome::new(
                call.id.clone(),
                Status::Failed,
                format!("codemode failed: {fault:?}"),
            ),
        }
    })
}

fn parse_code(args: &str) -> anyhow::Result<String> {
    let value: Value = serde_json::from_str(args).context("invalid arguments: args is not JSON")?;
    let object = value
        .as_object()
        .context("invalid arguments: args must be an object")?;
    if object.keys().any(|key| key != "code") {
        anyhow::bail!("invalid arguments: unexpected properties (only `code` is allowed)");
    }
    match object.get("code") {
        Some(Value::String(code)) if !code.is_empty() => Ok(code.clone()),
        Some(Value::String(_)) => Err(anyhow::anyhow!(
            "invalid arguments: `code` must not be empty"
        )),
        _ => Err(anyhow::anyhow!(
            "invalid arguments: `code` (string) is required"
        )),
    }
}

/// One admitted child settled into the shape JS receives. Sent from
/// the child's task to the script driver over a channel; the task
/// itself never touches the JS runtime.
struct Completion {
    seq: u64,
    data: OutcomeData,
}

/// The one way a child's result leaves its task: it is sent on drop, so a
/// task that ends without a result, by a panic or an abort, still settles the
/// call, as one whose effect is unknown.
struct Reply {
    seq: u64,
    data: Option<OutcomeData>,
    completion_tx: tokio::sync::mpsc::UnboundedSender<Completion>,
}

impl Reply {
    fn send(mut self, outcome: &Outcome) {
        // Dropping `self` here sends it.
        self.data = Some(OutcomeData::from(outcome));
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        let data = self.data.take().unwrap_or_else(|| OutcomeData {
            // The child gets its id inside `invoke_child`, which is lost.
            id: String::new(),
            status: Status::Unresolved,
            content: "the call ended without a result. It may have taken effect.".to_string(),
            images: Vec::new(),
        });
        // Nobody receives it once the script has settled.
        let _ = self.completion_tx.send(Completion {
            seq: self.seq,
            data,
        });
    }
}

/// The lines of a script's result, joined as they arrive and bounded.
struct Output {
    text: HeadTailBuffer,
    empty: bool,
}

impl Default for Output {
    fn default() -> Output {
        Output {
            text: HeadTailBuffer::new(OUTPUT_BUDGET),
            empty: true,
        }
    }
}

impl Output {
    fn line(&mut self, line: &str) {
        if !self.empty {
            self.text.push(b"\n");
        }
        self.empty = false;
        self.text.push(line.as_bytes());
    }
}

/// Script result as plain Rust data crossing from the blocking
/// thread back to the caller: `Done(None)` is an `undefined`
/// return.
enum ScriptOutcome {
    Done(Option<String>),
    Failed(String),
    /// The engine's own out-of-memory error (see `is_engine_out_of_memory`).
    OutOfMemory,
    Cancelled,
}

/// Whether a caught script error is the engine's own out-of-memory error:
/// an `InternalError` whose message is exactly `out of memory`. The engine
/// raises it on allocation failure. A script's own error text, including
/// `cc: out of memory` from a compiler or tool, does not match.
fn is_engine_out_of_memory(caught: &CaughtError<'_>) -> bool {
    let CaughtError::Exception(exception) = caught else {
        return false;
    };
    exception.message().as_deref() == Some("out of memory")
        && exception.get::<_, String>("name").ok().as_deref() == Some("InternalError")
}

/// Sets the call's stop token on drop. Owned by the engine future,
/// so dropping the future (parent drop, dispatch-layer grace
/// expiry) interrupts a running script and aborts the drain even
/// though the blocking task itself is detached at that point.
struct StopOnDrop(CancelToken);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

async fn run_script(
    tools: Arc<dyn Tools>,
    parent: ToolContext,
    inside: ToolContext,
    (defs, namespaces): (Vec<Definition>, Vec<Namespace>),
    code: String,
) -> ResultOf<String> {
    let token = parent.cancel.clone();
    let stop_token = CancelToken::new();
    let _stop_on_drop = StopOnDrop(stop_token.clone());
    // The entire JS world — rquickjs runtime, script driver and
    // child tasks — lives on one blocking thread under a private
    // current-thread runtime created for this call. JS busy loops
    // therefore never block the caller's executor, and dropping
    // that runtime at the end of the blocking task tears every
    // child task down with it.
    let blocking_token = token.clone();
    let blocking_stop = stop_token.clone();
    let caller_span = tracing::Span::current();
    let blocking = tokio::task::spawn_blocking(move || {
        let local = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime,
            Err(err) => {
                return (
                    ScriptOutcome::Failed(format!("code mode runtime unavailable: {err}")),
                    Output::default(),
                );
            }
        };
        local.block_on(
            run_on_blocking_thread(
                tools,
                inside,
                Catalog {
                    tools: defs,
                    namespaces,
                },
                code,
                blocking_token,
                blocking_stop,
            )
            .instrument(caller_span),
        )
    });

    let (scripted, mut outputs) = blocking
        .await
        .map_err(|err| Fault::Invalid(format!("code mode runtime task failed: {err}")))?;

    if token.is_cancelled() {
        return Err(Fault::Cancelled);
    }
    let error = match scripted {
        ScriptOutcome::Done(returned) => {
            if let Some(text) = returned {
                outputs.line(&text);
            }
            return Ok(outputs.text.render());
        }
        ScriptOutcome::Cancelled => return Err(Fault::Cancelled),
        ScriptOutcome::OutOfMemory => "script ran out of memory (the limit is 256 MiB)".to_string(),
        ScriptOutcome::Failed(message) => format!("script error: {}", message.trim()),
    };
    // The error and the output share one budget, as the text they make.
    let mut result = HeadTailBuffer::new(OUTPUT_BUDGET);
    result.push(error.as_bytes());
    if !outputs.empty {
        result.push(b"\n\nOutput before the error:\n");
        result.append(&outputs.text);
    }
    Err(Fault::Invalid(result.render()))
}

/// Wait for every call a script started, or abort them all once `stop` fires.
async fn drain(mut set: JoinSet<()>, stop: &CancelToken) {
    let stopped = stop.cancelled();
    tokio::pin!(stopped);
    loop {
        tokio::select! {
            _ = &mut stopped => {
                set.abort_all();
                while set.join_next().await.is_some() {}
                break;
            }
            next = set.join_next() => {
                if next.is_none() {
                    break;
                }
            }
        }
    }
}

/// Admission state behind one `tools.<name>` binding. Holds no
/// JS context: `admit` receives the `Ctx` as an injected callback
/// parameter, so retaining the JS function cannot retain the
/// context (or, through it, the runtime).
struct ToolBinding<'js> {
    resolvers: Arc<Mutex<HashMap<u64, (Function<'js>, Function<'js>)>>>,
    next_seq: Arc<AtomicU64>,
    closed: Arc<AtomicBool>,
    joinset: Arc<Mutex<JoinSet<()>>>,
    completion_tx: tokio::sync::mpsc::UnboundedSender<Completion>,
    tools: Arc<dyn Tools>,
    inside: ToolContext,
    admission_token: CancelToken,
    stop_token: CancelToken,
    name: String,
}

impl<'js> ToolBinding<'js> {
    fn admit(
        &self,
        ctx: Ctx<'js>,
        args: Opt<JsValue<'js>>,
    ) -> Result<Promise<'js>, rquickjs::Error> {
        let (promise, resolve, reject) = Promise::new(&ctx)?;
        let seq = self.next_seq.fetch_add(1, Ordering::SeqCst);
        let refusal = if self.closed.load(Ordering::SeqCst) {
            Some("code mode child admission is closed")
        } else if self.admission_token.is_cancelled() || self.stop_token.is_cancelled() {
            Some("code mode cancelled")
        } else if tokio::runtime::Handle::try_current().is_err() {
            Some("code mode requires a tokio runtime")
        } else {
            None
        };
        if let Some(reason) = refusal {
            let _ = reject.call::<_, ()>((reason.to_string(),));
            return Ok(promise);
        }
        // Native JSON serialization: cyclic or otherwise
        // unserializable arguments are rejected here, before
        // admission, rather than expanded or silently nulled.
        let args_string = match &args.0 {
            Some(value) => match stringify_value(&ctx, value) {
                Ok(text) => text,
                Err(reason) => {
                    let _ = reject.call::<_, ()>((format!("{reason:#}"),));
                    return Ok(promise);
                }
            },
            None => "null".to_string(),
        };
        self.resolvers
            .lock()
            .unwrap()
            .insert(seq, (resolve, reject));
        // Admission is the spawn: the child work starts now, at
        // JS call time (its id is minted inside `invoke_child`,
        // on the spawned task), whether or not the returned
        // promise is ever awaited. The task's only way back is
        // its `Reply`, so it holds no JS values and no resolver
        // handles — no reference cycles through the JS heap.
        let inside = self.inside.clone();
        let name = self.name.clone();
        let reply = Reply {
            seq,
            data: None,
            completion_tx: self.completion_tx.clone(),
        };
        let tools = Arc::clone(&self.tools);
        self.joinset.lock().unwrap().spawn(
            async move {
                let outcome = tools.invoke_child(inside, name, args_string).await;
                reply.send(&outcome);
            }
            .in_current_span(),
        );
        Ok(promise)
    }
}

/// Everything below runs on the dedicated blocking thread, driven
/// by that thread's private runtime. Returns the script outcome
/// plus collected `output(...)` lines as plain owned data.
async fn run_on_blocking_thread(
    tools: Arc<dyn Tools>,
    inside: ToolContext,
    catalog: Catalog,
    code: String,
    token: CancelToken,
    stop_token: CancelToken,
) -> (ScriptOutcome, Output) {
    let fail = |message: String| (ScriptOutcome::Failed(message), Output::default());

    let runtime = match new_runtime() {
        Ok(runtime) => runtime,
        Err(err) => return fail(format!("code mode runtime unavailable: {err}")),
    };
    // The interrupt handler is polled by QuickJS during bytecode
    // execution, so a synchronous busy loop (which never yields)
    // still stops promptly — on the shared parent token, which
    // the caller's executor sets, or on the stop token, which
    // fires when the caller future is dropped.
    {
        let interrupt_token = token.clone();
        let interrupt_stop = stop_token.clone();
        runtime
            .set_interrupt_handler(Some(Box::new(move || {
                interrupt_token.is_cancelled() || interrupt_stop.is_cancelled()
            })))
            .await;
    }
    // A script that exhausts its heap gets an `out of memory`
    // exception; the process and later calls are unaffected.
    runtime.set_memory_limit(MEMORY_LIMIT_BYTES).await;
    let context = match rquickjs::AsyncContext::full(&runtime).await {
        Ok(context) => context,
        Err(err) => return fail(format!("code mode context unavailable: {err}")),
    };

    let closed = Arc::new(AtomicBool::new(false));
    let joinset: Arc<Mutex<JoinSet<()>>> = Arc::new(Mutex::new(JoinSet::new()));
    let outputs: Arc<Mutex<Output>> = Arc::default();
    let (completion_tx, mut completion_rx) = tokio::sync::mpsc::unbounded_channel::<Completion>();

    let closed_root = Arc::clone(&closed);
    let joinset_root = Arc::clone(&joinset);
    let outputs_root = Arc::clone(&outputs);
    let cancel_token = token.clone();
    let stop_token_root = stop_token.clone();

    // The script driver runs inside `async_with`, whose poll loop
    // owns the runtime lock. It alternates between the script
    // promise, child completions (resolved into JS promises here,
    // under the lock) and cancellation.
    let scripted = context
        .async_with(async move |ctx| {
            #[expect(clippy::arc_with_non_send_sync, reason = "the script engine keeps these on one thread at a time, under its runtime lock")]
            let resolvers: Arc<Mutex<HashMap<u64, (Function<'_>, Function<'_>)>>> =
                Arc::new(Mutex::new(HashMap::new()));
            let next_seq = Arc::new(AtomicU64::new(1));

            // `tools` object: one admitting function per listed name.
            let tools_obj = match Object::new(ctx.clone()) {
                Ok(obj) => obj,
                Err(err) => {
                    return ScriptOutcome::Failed(format!("tools object unavailable: {err}"));
                }
            };
            let catalog = Rc::new(catalog);
            for def in &catalog.tools {
                let name = def.name.clone();
                let binding_name = name.clone();
                // The context arrives as an injected callback
                // parameter per call (see `ToolBinding::admit`) —
                // never captured — so a tool function retained by
                // script (e.g. `globalThis.saved = tools.read`)
                // holds no Ctx clone that could keep the runtime
                // alive past teardown.
                let binding = ToolBinding {
                    resolvers: Arc::clone(&resolvers),
                    next_seq: Arc::clone(&next_seq),
                    closed: Arc::clone(&closed_root),
                    joinset: Arc::clone(&joinset_root),
                    completion_tx: completion_tx.clone(),
                    tools: Arc::clone(&tools),
                    inside: inside.clone(),
                    admission_token: cancel_token.clone(),
                    stop_token: stop_token_root.clone(),
                    name,
                };
                let make_tool = move |ctx, args| binding.admit(ctx, args);
                if let Err(err) =
                    tools_obj.set(binding_name.as_str(), Function::new(ctx.clone(), make_tool))
                {
                    return ScriptOutcome::Failed(format!("tools binding unavailable: {err}"));
                }
            }

            let globals = ctx.globals();
            if let Err(err) = globals.set("tools", tools_obj) {
                return ScriptOutcome::Failed(format!("tools global unavailable: {err}"));
            }
            let described = Rc::clone(&catalog);
            let describe = move |ctx, name| describe_call(&described, ctx, name);
            if let Err(err) = Function::new(ctx.clone(), describe)
                .and_then(|describe| globals.set("describe", describe))
            {
                return ScriptOutcome::Failed(format!("describe global unavailable: {err}"));
            }
            let searched = Rc::clone(&catalog);
            let search = move |ctx, query, options| search_call(&searched, ctx, query, options);
            if let Err(err) = Function::new(ctx.clone(), search)
                .and_then(|search| globals.set("search", search))
            {
                return ScriptOutcome::Failed(format!("search global unavailable: {err}"));
            }
            let outputs_call = Arc::clone(&outputs_root);
            let record_output = move |ctx, args| {
                record_output_value(Arc::clone(&outputs_call), ctx, args)
            };
            if let Err(err) = globals.set(
                "output",
                match Function::new(ctx.clone(), record_output) {
                    Ok(func) => func,
                    Err(err) => {
                        return ScriptOutcome::Failed(format!("output helper unavailable: {err}"));
                    }
                },
            ) {
                return ScriptOutcome::Failed(format!("output global unavailable: {err}"));
            }

            let wrapped = format!("(async () => {{\n{code}\n}})()");
            let promise = match ctx.eval::<Promise<'_>, _>(wrapped).catch(&ctx) {
                Ok(promise) => promise,
                Err(caught) => {
                    closed_root.store(true, Ordering::SeqCst);
                    resolvers.lock().unwrap().clear();
                    return if cancel_token.is_cancelled() || stop_token_root.is_cancelled() {
                        ScriptOutcome::Cancelled
                    } else if is_engine_out_of_memory(&caught) {
                        ScriptOutcome::OutOfMemory
                    } else {
                        ScriptOutcome::Failed(caught.to_string())
                    };
                }
            };
            let mut script_future = promise.into_future::<JsValue<'_>>();

            let cancelled = cancel_token.cancelled();
            let stopped = stop_token_root.cancelled();
            tokio::pin!(cancelled, stopped);
            let outcome = loop {
                tokio::select! {
                    settled = &mut script_future => {
                        break match settled.catch(&ctx) {
                            Ok(value) => ScriptOutcome::Done(value_to_return_text(&ctx, &value)),
                            Err(caught) => {
                                if cancel_token.is_cancelled() || stop_token_root.is_cancelled() {
                                    ScriptOutcome::Cancelled
                                } else if is_engine_out_of_memory(&caught) {
                                    ScriptOutcome::OutOfMemory
                                } else {
                                    ScriptOutcome::Failed(caught.to_string())
                                }
                            }
                        };
                    }
                    completion = completion_rx.recv() => {
                        let Some(completion) = completion else {
                            // Every sender lives in a JS-call closure
                            // for the whole script, so the channel
                            // only closes if the runtime is being
                            // torn down; treat it as script end.
                            break ScriptOutcome::Failed("code mode completion channel closed".to_string());
                        };
                        let pending_callbacks = resolvers
                            .lock()
                            .unwrap()
                            .remove(&completion.seq);
                        if let Some((resolve, reject)) = pending_callbacks {
                            match outcome_object(&ctx, &completion.data) {
                                Ok(object) => {
                                    let _ = resolve.call::<_, ()>((object,));
                                }
                                Err(err) => {
                                    let _ = reject
                                        .call::<_, ()>((format!("outcome unavailable: {err}"),));
                                }
                            }
                        }
                    }
                    _ = &mut cancelled => {
                        break ScriptOutcome::Cancelled;
                    }
                    _ = &mut stopped => {
                        break ScriptOutcome::Cancelled;
                    }
                }
            };
            // Admission closes the moment the script settles, errors
            // or is cancelled, and every pending JS handle is
            // dropped here so no resolver/ctx cycle can outlive the
            // script. The drain below (outside the runtime lock)
            // waits for everything admitted up to this point.
            closed_root.store(true, Ordering::SeqCst);
            resolvers.lock().unwrap().clear();
            outcome
        })
        .await;

    let scripted = match scripted {
        Ok(outcome) => outcome,
        Err(job_error) => {
            // An uncatchable interrupt (busy-loop cancellation)
            // surfaces here when it lands inside a queued job
            // rather than in the script promise itself.
            if token.is_cancelled() || stop_token.is_cancelled() {
                ScriptOutcome::Cancelled
            } else {
                ScriptOutcome::Failed(format!("script failed: {job_error:?}"))
            }
        }
    };

    closed.store(true, Ordering::SeqCst);

    // Drain admitted children on every path — success, script
    // error and cancellation alike. No grace period is imposed
    // here: cooperative children share the (possibly cancelled)
    // token and settle promptly, and the dispatch layer's grace
    // bounds the wait from outside by dropping the caller future,
    // which sets the stop token and turns this drain into an
    // abort instead.
    let set = std::mem::take(&mut *joinset.lock().unwrap());
    drain(set, &stop_token).await;

    // The script has settled and runs no more jobs, so nothing writes here again.
    let outputs = std::mem::take(&mut *outputs.lock().unwrap());

    // Teardown: drop the globals holding the tool/output closures
    // (which capture Ctx clones) and sweep unreachable cycles
    // (pending child promises and their reactions) before the
    // context and runtime are freed — otherwise the closures'
    // captured contexts keep the runtime's GC list non-empty at
    // free time.
    context
        .with(|ctx| {
            let globals = ctx.globals();
            for name in ["tools", "describe", "search"] {
                let _ = globals.set(name, JsValue::new_undefined(ctx.clone()));
            }
            let _ = globals.set("output", JsValue::new_undefined(ctx.clone()));
            ctx.run_gc();
        })
        .await;
    (scripted, outputs)
}

/// Build the `{id, status, content}` object a child promise
/// resolves with.
fn outcome_object<'js>(ctx: &Ctx<'js>, data: &OutcomeData) -> Result<Object<'js>, rquickjs::Error> {
    let object = Object::new(ctx.clone())?;
    object.set("id", data.id.clone())?;
    object.set("status", status_str(&data.status))?;
    object.set("content", data.content.clone())?;
    Ok(object)
}

fn status_str(status: &Status) -> String {
    match status {
        Status::Succeeded => "succeeded",
        Status::Rejected => "rejected",
        Status::Failed => "failed",
        Status::Cancelled => "cancelled",
        Status::Unresolved => "unresolved",
    }
    .to_string()
}

/// Serialize a JS value with the runtime's native
/// `JSON.stringify`. Cyclic or otherwise unserializable values
/// are an error (never silently nulled or expanded); `undefined`,
/// functions and symbols stringify to `null` here, matching the
/// previous argument default. The pending exception is always
/// retrieved and cleared so it cannot leak into job execution.
fn stringify_value<'js>(ctx: &Ctx<'js>, value: &JsValue<'js>) -> anyhow::Result<String> {
    match ctx.json_stringify(value.clone()) {
        Ok(Some(text)) => text
            .to_string()
            .context("arguments are not JSON-serializable"),
        Ok(None) => Ok("null".to_string()),
        Err(err) => {
            // Retrieve and clear the pending exception so it
            // cannot leak into job execution.
            let caught = ctx.catch();
            let detail = match caught.type_of() {
                Type::String => js_string(&caught).unwrap_or_else(|| err.to_string()),
                _ => err.to_string(),
            };
            Err(anyhow::anyhow!(
                "arguments are not JSON-serializable: {detail}"
            ))
        }
    }
}

fn record_output_value<'js>(outputs: Arc<Mutex<Output>>, ctx: Ctx<'js>, args: Opt<JsValue<'js>>) {
    if let Some(value) = &args.0
        && let Some(text) = value_to_output_text(&ctx, value)
    {
        outputs.lock().unwrap().line(&text);
    }
}

/// What one script can call.
struct Catalog {
    tools: Vec<Definition>,
    namespaces: Vec<Namespace>,
}

/// `describe(name)`: a tool or a namespace, or `undefined`.
fn describe_call<'js>(
    catalog: &Catalog,
    ctx: Ctx<'js>,
    name: String,
) -> Result<JsValue<'js>, rquickjs::Error> {
    match discovery::describe(&catalog.tools, &catalog.namespaces, &name) {
        Some(described) => ctx.json_parse(described.to_string()),
        None => Ok(JsValue::new_undefined(ctx)),
    }
}

/// `search(query, {namespace?, limit?})`.
fn search_call<'js>(
    catalog: &Catalog,
    ctx: Ctx<'js>,
    query: String,
    options: Opt<JsValue<'js>>,
) -> Result<JsValue<'js>, rquickjs::Error> {
    let throw =
        |ctx: &Ctx<'js>, error: anyhow::Error| Exception::throw_message(ctx, &format!("{error:#}"));
    let options = match &options.0 {
        Some(value) => stringify_value(&ctx, value).map_err(|error| throw(&ctx, error))?,
        None => "null".to_string(),
    };
    let found = search_options(&options).and_then(|(namespace, limit)| {
        discovery::search(
            &catalog.tools,
            &catalog.namespaces,
            &query,
            namespace.as_deref(),
            limit,
        )
    });
    match found {
        Ok(found) => ctx.json_parse(found.to_string()),
        Err(error) => Err(throw(&ctx, error)),
    }
}

/// The second argument of `search`, as JSON.
fn search_options(options: &str) -> anyhow::Result<(Option<String>, usize)> {
    #[derive(Default, serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Options {
        namespace: Option<String>,
        limit: Option<usize>,
    }
    let options: Option<Options> = serde_json::from_str(options)
        .context("search() takes `{namespace?, limit?}` after the query")?;
    let options = options.unwrap_or_default();
    Ok((options.namespace, options.limit.unwrap_or(SEARCH_LIMIT)))
}

fn js_string(value: &JsValue<'_>) -> Option<String> {
    value.as_string().and_then(|text| text.to_string().ok())
}

/// Text for an `output(...)` call: strings verbatim, other values
/// as JSON, `undefined` records nothing.
fn value_to_output_text<'js>(ctx: &Ctx<'js>, value: &JsValue<'js>) -> Option<String> {
    match value.type_of() {
        Type::Undefined | Type::Uninitialized => None,
        Type::String => js_string(value),
        _ => Some(
            stringify_value(ctx, value).unwrap_or_else(|_| "[unserializable value]".to_string()),
        ),
    }
}

/// Text for the script's return value: `undefined` contributes
/// nothing (output lines alone are the result), strings are
/// verbatim, anything else is JSON.
fn value_to_return_text<'js>(ctx: &Ctx<'js>, value: &JsValue<'js>) -> Option<String> {
    match value.type_of() {
        Type::Undefined | Type::Uninitialized => None,
        Type::String => js_string(value),
        _ => Some(
            stringify_value(ctx, value).unwrap_or_else(|_| "[unserializable value]".to_string()),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{CallReport, CancelToken};
    use crate::tools::CheckedTools;
    use std::time::Duration;
    use tokio::sync::watch;

    #[derive(Clone, Debug)]
    struct Recorded {
        id: String,
        name: String,
        parent: Option<String>,
        scope: ToolScope,
        args: String,
    }

    type Handler = Arc<dyn Fn(Call, ToolContext) -> Pending<'static, Outcome> + Send + Sync>;

    struct FakeTools {
        defs: Vec<Definition>,
        dispatched: Arc<Mutex<Vec<Recorded>>>,
        handler: Handler,
    }

    impl Tools for FakeTools {
        fn definitions(&self) -> Vec<Definition> {
            self.defs.clone()
        }

        fn run(&self, call: Call) -> Pending<'_, Outcome> {
            self.run_ctx(
                call,
                ToolContext::new("x", 0, CancelToken::new(), None, ToolScope::OutsideCodeMode),
            )
        }

        fn run_ctx(&self, call: Call, ctx: ToolContext) -> Pending<'_, Outcome> {
            self.dispatched.lock().unwrap().push(Recorded {
                id: call.id.clone(),
                name: call.name.clone(),
                parent: ctx.parent.clone(),
                scope: ctx.scope,
                args: call.args.clone(),
            });
            (self.handler)(call, ctx)
        }
    }

    fn test_defs() -> Vec<Definition> {
        vec![
            Definition::new("read", "{}"),
            Definition::new("write", "{}"),
            Definition::with_availability(
                CODEMODE_TOOL_NAME,
                "{}",
                Availability::OutsideCodeModeOnly,
            ),
            Definition::with_availability("js_only", "{}", Availability::CodeModeOnly),
        ]
    }

    fn fake_tools(handler: Handler) -> (Arc<dyn Tools>, Arc<Mutex<Vec<Recorded>>>) {
        let dispatched = Arc::new(Mutex::new(Vec::new()));
        let checked = CheckedTools::new(
            Arc::new(FakeTools {
                defs: test_defs(),
                dispatched: Arc::clone(&dispatched),
                handler,
            }) as Arc<dyn Tools>,
            None,
            vec![],
            vec![],
            vec![],
        );
        (Arc::new(checked) as Arc<dyn Tools>, dispatched)
    }

    fn immediate_handler() -> Handler {
        Arc::new(|call: Call, _ctx: ToolContext| {
            let path = arg_path(&call.args);
            Box::pin(async move {
                Outcome::new(
                    call.id.clone(),
                    Status::Succeeded,
                    format!("ok:{}:{}", call.name, path),
                )
            })
        })
    }

    fn arg_path(args: &str) -> String {
        serde_json::from_str::<Value>(args)
            .ok()
            .and_then(|value| {
                value
                    .get("path")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_default()
    }

    fn settled_reports(
        reports: &Arc<Mutex<Vec<CallReport>>>,
    ) -> Vec<(String, Status, Option<String>)> {
        reports
            .lock()
            .unwrap()
            .iter()
            .filter_map(|report| match report {
                CallReport::Settled { outcome, parent } => {
                    Some((outcome.id.clone(), outcome.status.clone(), parent.clone()))
                }
                _ => None,
            })
            .collect()
    }

    fn test_ctx(token: CancelToken) -> ToolContext {
        ToolContext::new("c1", 0, token, None, ToolScope::OutsideCodeMode)
    }

    /// A context as `test_ctx` makes it, and the reports of the calls in it.
    fn reporting_ctx(token: CancelToken) -> (ToolContext, Arc<Mutex<Vec<CallReport>>>) {
        let reports = Arc::new(Mutex::new(Vec::new()));
        let kept = Arc::clone(&reports);
        let ctx = ToolContext {
            report: Some(Arc::new(move |report| kept.lock().unwrap().push(report))),
            ..test_ctx(token)
        };
        (ctx, reports)
    }

    fn test_call(code: &str) -> Call {
        Call {
            id: "c1".to_string(),
            name: CODEMODE_TOOL_NAME.to_string(),
            args: json!({ "code": code }).to_string(),
        }
    }

    /// `write` panics in its task, and every other tool answers.
    fn dying_write_handler() -> Handler {
        Arc::new(|call: Call, _ctx: ToolContext| {
            Box::pin(async move {
                assert_ne!(call.name, "write", "the tool died");
                Outcome::new(call.id, Status::Succeeded, "ok")
            })
        })
    }

    #[tokio::test]
    async fn a_call_whose_task_dies_resolves_as_unresolved() {
        let (tools, _) = fake_tools(dying_write_handler());
        let script = run_codemode(
            tools,
            CancelToken::new(),
            "const [lost, kept] = await Promise.all([tools.write({}), tools.read({})]);
             return [lost.status, lost.content, kept.status];",
        );
        // Bounded, as a promise that nothing settles would wait for ever.
        let outcome = tokio::time::timeout(Duration::from_secs(20), script)
            .await
            .expect("the script was left waiting");
        assert_eq!(outcome.status, Status::Succeeded, "{}", outcome.content);
        assert_eq!(
            outcome.content,
            r#"["unresolved","the call ended without a result. It may have taken effect.","succeeded"]"#
        );
    }

    #[tokio::test]
    async fn a_dead_call_nobody_awaits_does_not_fail_the_script() {
        let (tools, dispatched) = fake_tools(dying_write_handler());
        let outcome =
            run_codemode(tools, CancelToken::new(), "tools.write({}); return 'done';").await;
        assert_eq!(outcome.status, Status::Succeeded, "{}", outcome.content);
        assert_eq!(outcome.content, "done");
        assert_eq!(dispatched.lock().unwrap().len(), 1);
    }

    const KEPT: usize = 128 * 1024;

    async fn run_printing(code: &str) -> Outcome {
        let (tools, _) = fake_tools(immediate_handler());
        run_codemode(tools, CancelToken::new(), code).await
    }

    #[tokio::test]
    async fn output_up_to_the_limit_is_kept_whole() {
        let outcome = run_printing("output('a'.repeat(100000)); return 'b'.repeat(31071);").await;
        assert_eq!(outcome.status, Status::Succeeded);
        assert_eq!(
            outcome.content,
            format!("{}\n{}", "a".repeat(100_000), "b".repeat(31_071))
        );
        assert_eq!(outcome.content.len(), KEPT);
    }

    #[tokio::test]
    async fn one_byte_over_the_limit_drops_the_middle() {
        let outcome = run_printing("output('a'.repeat(100000)); return 'b'.repeat(31072);").await;
        assert_eq!(outcome.status, Status::Succeeded);
        let (head, tail) = outcome.content.split_once("[truncated 1 bytes]").unwrap();
        assert_eq!(head, "a".repeat(KEPT / 2));
        assert_eq!(tail.len(), KEPT / 2);
        assert!(tail.ends_with(&"b".repeat(31_072)));
    }

    #[tokio::test]
    async fn many_lines_and_a_large_return_keep_the_first_and_the_last() {
        let lines =
            run_printing("for (let i = 0; i < 5000; i++) output(`line ${i} ${'x'.repeat(90)}`);")
                .await;
        let returned = run_printing("output('first'); return 'z'.repeat(1000000);").await;
        for outcome in [&lines, &returned] {
            assert_eq!(outcome.status, Status::Succeeded);
            assert!(outcome.content.contains("[truncated "));
            assert!(outcome.content.len() < KEPT + 40);
        }
        assert!(lines.content.starts_with("line 0 x"));
        assert!(
            lines
                .content
                .ends_with(&format!("line 4999 {}", "x".repeat(90)))
        );
        assert!(returned.content.starts_with("first\nzz"));
        assert!(returned.content.ends_with("zz"));
    }

    #[tokio::test]
    async fn a_character_cut_by_the_limit_leaves_valid_text() {
        // Two bytes each, so the cut at 64 KiB after one ASCII byte splits one.
        let outcome = run_printing("return 'a' + '\u{e9}'.repeat(100000);").await;
        assert_eq!(outcome.status, Status::Succeeded);
        assert!(outcome.content.starts_with("a\u{e9}"));
        assert!(outcome.content.ends_with('\u{e9}'));
        assert!(outcome.content.contains("\u{fffd}[truncated "));
        assert!(outcome.content.len() < KEPT + 40);
    }

    #[tokio::test]
    async fn a_failed_script_is_cut_as_one_text() {
        let printed = run_printing(
            "output('a'.repeat(100000)); output('b'.repeat(100000)); throw new Error('boom');",
        )
        .await;
        let thrown = run_printing("output('kept'); throw new Error('c'.repeat(1000000));").await;
        for outcome in [&printed, &thrown] {
            assert_eq!(outcome.status, Status::Failed);
            assert!(
                outcome
                    .content
                    .starts_with("codemode failed: script error: ")
            );
            assert!(outcome.content.contains("[truncated "));
            // The tool puts its own short prefix before the text.
            assert!(outcome.content.len() < KEPT + 64);
        }
        assert!(printed.content.contains("boom"));
        assert!(printed.content.contains("Output before the error:\naaa"));
        assert!(printed.content.ends_with(&"b".repeat(KEPT / 2)));
        assert!(thrown.content.ends_with("Output before the error:\nkept"));
    }

    #[tokio::test]
    async fn a_script_of_many_calls_waits_for_cancellation_once() {
        let (tools, _) = fake_tools(immediate_handler());
        let token = CancelToken::new();
        let code = "for (let i = 0; i < 20; i++) await tools.read({path: 'a'});";

        let outcome = run_codemode(tools, token.clone(), code).await;

        assert_eq!(outcome.status, Status::Succeeded, "{}", outcome.content);
        assert_eq!(token.waits(), 1);
    }

    #[tokio::test]
    async fn draining_many_calls_waits_for_stop_once() {
        let mut set = JoinSet::new();
        for _ in 0..20 {
            set.spawn(tokio::task::yield_now());
        }
        let stop = CancelToken::new();

        drain(set, &stop).await;

        assert_eq!(stop.waits(), 1);
    }

    #[tokio::test]
    async fn stop_aborts_calls_that_never_end() {
        let mut set = JoinSet::new();
        set.spawn(std::future::pending());
        set.spawn(tokio::task::yield_now());
        let stop = CancelToken::new();
        stop.cancel();

        tokio::time::timeout(Duration::from_secs(10), drain(set, &stop))
            .await
            .expect("stop ends the drain");
    }

    #[tokio::test]
    async fn scripts_look_up_the_tools_they_can_call() {
        let (tools, dispatched) = fake_tools(immediate_handler());
        let outcome = run_codemode(
            tools,
            CancelToken::new(),
            "let refused; try { search('read', {namespace: 'none'}) } catch (e) { refused = e.message }
             return [describe('read').name, typeof describe('codemode'),
                     search('write', {limit: 1})[0].name, refused];",
        )
        .await;
        assert_eq!(outcome.status, Status::Succeeded, "{}", outcome.content);
        assert_eq!(
            outcome.content,
            r#"["read","undefined","write","there is no namespace \"none\""]"#
        );
        assert!(dispatched.lock().unwrap().is_empty());
    }

    async fn run_codemode(tools: Arc<dyn Tools>, token: CancelToken, code: &str) -> Outcome {
        run_codemode_in(tools, &test_ctx(token), code).await
    }

    async fn run_codemode_in(tools: Arc<dyn Tools>, ctx: &ToolContext, code: &str) -> Outcome {
        execute(&QuickJsEngine, tools, ctx, &test_call(code)).await
    }

    /// Spawn a codemode run, setting `settled` once the parent
    /// outcome exists. Gates in the fake tools make "not settled
    /// yet" assertions deterministic: while a gate is closed the
    /// parent cannot settle, by construction.
    fn spawn_codemode(
        tools: Arc<dyn Tools>,
        ctx: ToolContext,
        code: String,
        settled: Arc<AtomicBool>,
    ) -> tokio::task::JoinHandle<Outcome> {
        tokio::spawn(async move {
            let outcome = run_codemode_in(tools, &ctx, &code).await;
            settled.store(true, Ordering::SeqCst);
            outcome
        })
    }

    fn gated_handler(
        started: watch::Sender<usize>,
        release: watch::Sender<bool>,
        cooperative_cancel: bool,
    ) -> Handler {
        Arc::new(move |call: Call, ctx: ToolContext| {
            let started = started.clone();
            let release = release.clone();
            Box::pin(async move {
                started.send_modify(|count| *count += 1);
                let mut release_rx = release.subscribe();
                if cooperative_cancel {
                    tokio::select! {
                        _ = release_rx.wait_for(|open| *open) => {}
                        _ = ctx.cancel.cancelled() => {
                            return Outcome::new(call.id, Status::Cancelled, "cancelled");
                        }
                    }
                } else {
                    let _ = release_rx.wait_for(|open| *open).await;
                }
                Outcome::new(
                    call.id,
                    Status::Succeeded,
                    format!("data:{}", arg_path(&call.args)),
                )
            })
        })
    }

    /// Two independent gates keyed by the `path` argument (`a`
    /// and `b`); `finished_b` counts completions of the `b` gate.
    fn two_gate_handler(
        started: watch::Sender<usize>,
        release_a: watch::Sender<bool>,
        release_b: watch::Sender<bool>,
        finished_b: watch::Sender<usize>,
    ) -> Handler {
        Arc::new(move |call: Call, _ctx: ToolContext| {
            let started = started.clone();
            let release_a = release_a.clone();
            let release_b = release_b.clone();
            let finished_b = finished_b.clone();
            Box::pin(async move {
                let path = arg_path(&call.args);
                let is_b = path == "b";
                let release = if is_b { release_b } else { release_a };
                started.send_modify(|count| *count += 1);
                let mut release_rx = release.subscribe();
                let _ = release_rx.wait_for(|open| *open).await;
                if is_b {
                    finished_b.send_modify(|count| *count += 1);
                }
                Outcome::new(call.id, Status::Succeeded, format!("data:{path}"))
            })
        })
    }

    #[test]
    fn definition_is_outside_code_mode_only() {
        let def = definition();
        assert_eq!(def.name, "codemode");
        assert_eq!(def.availability, Availability::OutsideCodeModeOnly);
        assert!(def.availability.allows(ToolScope::OutsideCodeMode));
        assert!(!def.availability.allows(ToolScope::InsideCodeMode));
    }

    #[tokio::test]
    async fn invalid_args_fail_before_engine() {
        let engine = QuickJsEngine;
        let tools: Arc<dyn Tools> = Arc::new(CheckedTools::new(
            Arc::new(crate::tools::NativeTools::new(std::env::temp_dir())) as Arc<dyn Tools>,
            None,
            vec![],
            vec![],
            vec![],
        ));
        let outcome = execute(
            &engine,
            tools.clone(),
            &test_ctx(CancelToken::new()),
            &Call {
                id: "c1".to_string(),
                name: CODEMODE_TOOL_NAME.to_string(),
                args: json!({"code": 1}).to_string(),
            },
        )
        .await;
        assert_eq!(outcome.status, Status::Failed);
        assert_eq!(outcome.id, "c1");
    }

    #[tokio::test]
    async fn simultaneous_reads_run_together_with_sequential_child_ids() {
        let (started_tx, mut started_rx) = watch::channel(0usize);
        let (release_a_tx, _release_a_rx) = watch::channel(false);
        let (release_b_tx, _release_b_rx) = watch::channel(false);
        let (finished_b_tx, mut finished_b_rx) = watch::channel(0usize);
        let (tools, dispatched) = fake_tools(two_gate_handler(
            started_tx,
            release_a_tx.clone(),
            release_b_tx.clone(),
            finished_b_tx,
        ));
        let (ctx, reports) = reporting_ctx(CancelToken::new());
        let settled = Arc::new(AtomicBool::new(false));
        let task = spawn_codemode(
            tools,
            ctx,
            "const [a, b] = await Promise.all([tools.read({path:'a'}), tools.read({path:'b'})]); \
             return [a.id, b.id, a.status, b.status, a.content, b.content].join('|');"
                .to_string(),
            Arc::clone(&settled),
        );
        // Both children started, each behind its own gate, before
        // either is released: the reads really are in flight
        // together, and the parent is pending.
        started_rx.wait_for(|count| *count >= 2).await.unwrap();
        assert!(!settled.load(Ordering::SeqCst));

        // Release the second read only. It settles first, but the
        // parent stays pending on the still-gated first read.
        release_b_tx.send(true).unwrap();
        finished_b_rx.wait_for(|count| *count >= 1).await.unwrap();
        assert!(!settled.load(Ordering::SeqCst));

        // Now release the first read; the parent can settle.
        release_a_tx.send(true).unwrap();
        let outcome = task.await.unwrap();
        assert_eq!(outcome.status, Status::Succeeded);
        assert_eq!(
            outcome.content,
            "c1:1|c1:2|succeeded|succeeded|data:a|data:b"
        );
        let seen = dispatched.lock().unwrap();
        assert_eq!(seen.len(), 2);
        let first = seen
            .iter()
            .find(|record| record.id == "c1:1")
            .expect("child c1:1 dispatched");
        assert!(first.args.contains("\"a\""), "args: {}", first.args);
        let second = seen
            .iter()
            .find(|record| record.id == "c1:2")
            .expect("child c1:2 dispatched");
        assert!(second.args.contains("\"b\""), "args: {}", second.args);
        assert!(seen.iter().all(|r| r.scope == ToolScope::InsideCodeMode));
        assert!(seen.iter().all(|r| r.parent.as_deref() == Some("c1")));
        drop(seen);
        // The second child settled first (released first), then
        // the first — report order proves it, no sorting needed.
        assert_eq!(
            settled_reports(&reports),
            vec![
                (
                    "c1:2".to_string(),
                    Status::Succeeded,
                    Some("c1".to_string())
                ),
                (
                    "c1:1".to_string(),
                    Status::Succeeded,
                    Some("c1".to_string())
                ),
            ]
        );
    }

    #[tokio::test]
    async fn unawaited_write_is_admitted_and_drained_before_parent_settles() {
        let (started_tx, mut started_rx) = watch::channel(0usize);
        let (release_tx, _release_rx) = watch::channel(false);
        let (tools, _dispatched) = fake_tools(gated_handler(started_tx, release_tx.clone(), false));
        let (ctx, reports) = reporting_ctx(CancelToken::new());
        let settled = Arc::new(AtomicBool::new(false));
        let task = spawn_codemode(
            tools,
            ctx,
            "tools.write({path:'out'}); return 'done';".to_string(),
            Arc::clone(&settled),
        );
        // The script has returned, but the write was spawned at
        // call time and is gated: the parent must stay pending
        // until the admitted write settles.
        started_rx.wait_for(|count| *count >= 1).await.unwrap();
        assert!(!settled.load(Ordering::SeqCst));
        release_tx.send(true).unwrap();
        let outcome = task.await.unwrap();
        assert_eq!(outcome.status, Status::Succeeded);
        assert_eq!(outcome.content, "done");
        assert_eq!(
            settled_reports(&reports),
            vec![(
                "c1:1".to_string(),
                Status::Succeeded,
                Some("c1".to_string())
            )]
        );
    }

    #[tokio::test]
    async fn child_outcomes_resolve_promise_instead_of_rejecting() {
        let handler: Handler = Arc::new(|call: Call, _ctx: ToolContext| {
            Box::pin(async move { Outcome::new(call.id, Status::Rejected, "nope".to_string()) })
        });
        let (tools, _dispatched) = fake_tools(handler);
        let outcome = run_codemode(
            tools,
            CancelToken::new(),
            "const r = await tools.read({path:'x'}); return r.id + ':' + r.status + ':' + r.content;",
        )
        .await;
        assert_eq!(outcome.status, Status::Succeeded);
        assert_eq!(outcome.content, "c1:1:rejected:nope");
    }

    #[tokio::test]
    async fn dynamic_tool_name_and_output_helper() {
        let (tools, _dispatched) = fake_tools(immediate_handler());
        let outcome = run_codemode(
            tools,
            CancelToken::new(),
            "output('hello'); const name = 'js_only'; const r = await tools[name]({path:'p'}); \
             output(r.content); return 'bye';",
        )
        .await;
        assert_eq!(outcome.status, Status::Succeeded);
        assert_eq!(outcome.content, "hello\nok:js_only:p\nbye");
    }

    #[tokio::test]
    async fn script_error_still_drains_admitted_children() {
        let (started_tx, mut started_rx) = watch::channel(0usize);
        let (release_tx, _release_rx) = watch::channel(false);
        let (tools, _dispatched) = fake_tools(gated_handler(started_tx, release_tx.clone(), false));
        let (ctx, reports) = reporting_ctx(CancelToken::new());
        let settled = Arc::new(AtomicBool::new(false));
        let task = spawn_codemode(
            tools,
            ctx,
            "tools.read({path:'x'}); throw new Error('boom');".to_string(),
            Arc::clone(&settled),
        );
        started_rx.wait_for(|count| *count >= 1).await.unwrap();
        // Script already threw, but the admitted read is gated and
        // the parent outcome must wait for it to drain.
        assert!(!settled.load(Ordering::SeqCst));
        release_tx.send(true).unwrap();
        let outcome = task.await.unwrap();
        assert_eq!(outcome.status, Status::Failed);
        assert!(
            outcome.content.contains("boom"),
            "content: {}",
            outcome.content
        );
        assert_eq!(
            settled_reports(&reports),
            vec![(
                "c1:1".to_string(),
                Status::Succeeded,
                Some("c1".to_string())
            )]
        );
    }

    #[tokio::test]
    async fn cancellation_settles_gated_child_and_parent() {
        let (started_tx, mut started_rx) = watch::channel(0usize);
        let (release_tx, _release_rx) = watch::channel(false);
        let (tools, _dispatched) = fake_tools(gated_handler(started_tx, release_tx, true));
        let token = CancelToken::new();
        let (ctx, reports) = reporting_ctx(token.clone());
        let task = spawn_codemode(
            tools,
            ctx,
            "await tools.read({path:'x'}); return 'unreachable';".to_string(),
            Arc::new(AtomicBool::new(false)),
        );
        started_rx.wait_for(|count| *count >= 1).await.unwrap();
        token.cancel();
        let outcome = task.await.unwrap();
        assert_eq!(outcome.status, Status::Cancelled);
        assert_eq!(
            settled_reports(&reports),
            vec![(
                "c1:1".to_string(),
                Status::Cancelled,
                Some("c1".to_string())
            )]
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn cancellation_interrupts_busy_loop_on_same_executor() {
        // The read signals that the script is about to spin; the
        // test task then cancels from this same current-thread
        // executor — possible only because JS runs on a blocking
        // thread, never on this executor. The watchdog timeout is
        // a fail-fast bound, not synchronization.
        let (started_tx, mut started_rx) = watch::channel(0usize);
        let handler: Handler = Arc::new(move |call: Call, _ctx: ToolContext| {
            let started_tx = started_tx.clone();
            Box::pin(async move {
                started_tx.send_modify(|count| *count += 1);
                Outcome::new(call.id, Status::Succeeded, "ok".to_string())
            })
        });
        let (tools, _dispatched) = fake_tools(handler);
        let token = CancelToken::new();
        let task = spawn_codemode(
            tools,
            test_ctx(token.clone()),
            "await tools.read({path:'spin'}); while (true) {}".to_string(),
            Arc::new(AtomicBool::new(false)),
        );
        started_rx.wait_for(|count| *count >= 1).await.unwrap();
        token.cancel();
        let outcome = tokio::time::timeout(Duration::from_secs(10), task)
            .await
            .expect("busy loop interrupted promptly")
            .unwrap();
        assert_eq!(outcome.status, Status::Cancelled);
    }

    #[tokio::test]
    async fn dropping_parent_aborts_admitted_child() {
        // Non-cooperative gated write: it never observes the shared
        // token, so only the caller-lifecycle tie (stop token ->
        // drain abort -> child task dropped) can end it. The drop
        // guard inside the handler future signals the drop.
        let (started_tx, mut started_rx) = watch::channel(0usize);
        let (_release_tx, _release_rx) = watch::channel(false);
        let (dropped_tx, mut dropped_rx) = watch::channel(false);
        let handler: Handler = Arc::new(move |call: Call, _ctx: ToolContext| {
            let started_tx = started_tx.clone();
            let dropped_tx = dropped_tx.clone();
            let mut release_rx = _release_tx.subscribe();
            Box::pin(async move {
                struct MarkDrop(watch::Sender<bool>);
                impl Drop for MarkDrop {
                    fn drop(&mut self) {
                        let _ = self.0.send(true);
                    }
                }
                let _mark = MarkDrop(dropped_tx);
                started_tx.send_modify(|count| *count += 1);
                let _ = release_rx.wait_for(|open| *open).await;
                Outcome::new(call.id, Status::Succeeded, "written".to_string())
            })
        });
        let (tools, _dispatched) = fake_tools(handler);
        let task = spawn_codemode(
            tools,
            test_ctx(CancelToken::new()),
            "tools.write({path:'out'}); return 'done';".to_string(),
            Arc::new(AtomicBool::new(false)),
        );
        started_rx.wait_for(|count| *count >= 1).await.unwrap();
        task.abort();
        // Watchdog only: the drop signal itself is the synchronization.
        tokio::time::timeout(Duration::from_secs(10), dropped_rx.wait_for(|d| *d))
            .await
            .expect("child dropped after parent abort")
            .unwrap();
    }

    #[tokio::test]
    async fn runtimes_are_isolated_and_expose_no_host_globals() {
        let (tools, _dispatched) = fake_tools(immediate_handler());
        let first = run_codemode(
            Arc::clone(&tools),
            CancelToken::new(),
            "globalThis.leaked = 42; \
             return [typeof fetch, typeof process, typeof require, typeof codemode].join(',');",
        )
        .await;
        assert_eq!(first.status, Status::Succeeded);
        assert_eq!(first.content, "undefined,undefined,undefined,undefined");
        let second = run_codemode(
            tools,
            CancelToken::new(),
            "return typeof globalThis.leaked;",
        )
        .await;
        assert_eq!(second.content, "undefined");
    }

    #[tokio::test]
    async fn codemode_is_not_listed_inside_and_children_are_forced_inside() {
        let (tools, dispatched) = fake_tools(immediate_handler());
        let outcome = run_codemode(
            tools,
            CancelToken::new(),
            "const t = typeof tools.codemode; \
             const r = await tools.read({path:'x'}); \
             return t + ':' + r.status + ':' + typeof tools.js_only;",
        )
        .await;
        assert_eq!(outcome.status, Status::Succeeded);
        assert_eq!(outcome.content, "undefined:succeeded:function");
        let seen = dispatched.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].name, "read");
        assert_eq!(seen[0].scope, ToolScope::InsideCodeMode);
        assert_eq!(seen[0].parent.as_deref(), Some("c1"));
    }

    #[tokio::test]
    async fn cyclic_args_are_rejected_before_admission() {
        // Two cyclic references would make a recursive
        // serializer expand exponentially; native stringify
        // rejects immediately and nothing is admitted.
        let (tools, dispatched) = fake_tools(immediate_handler());
        let (ctx, reports) = reporting_ctx(CancelToken::new());
        let outcome = run_codemode_in(
            tools,
            &ctx,
            "const o = {path:'x'}; o.a = o; o.b = o; \
             try { await tools.read(o); return 'admitted'; } \
             catch (e) { return 'rejected:' + e; }",
        )
        .await;
        assert_eq!(outcome.status, Status::Succeeded);
        assert!(
            outcome.content.starts_with("rejected:")
                && outcome.content.contains("not JSON-serializable"),
            "content: {}",
            outcome.content
        );
        assert!(dispatched.lock().unwrap().is_empty());
        assert!(settled_reports(&reports).is_empty());
    }

    #[tokio::test]
    async fn retained_tool_alias_does_not_block_teardown() {
        // `globalThis.saved` retains the tool function past the
        // clearing of the `tools` global; teardown must still
        // complete (a captured-Ctx cycle here previously aborted
        // the process at runtime free, failing the whole suite).
        let (tools, dispatched) = fake_tools(immediate_handler());
        let outcome = run_codemode(
            tools,
            CancelToken::new(),
            "globalThis.saved = tools.read; globalThis.cycle = globalThis; \
             const r = await globalThis.saved({path:'x'}); \
             return r.status + ':' + r.content;",
        )
        .await;
        assert_eq!(outcome.status, Status::Succeeded);
        assert_eq!(outcome.content, "succeeded:ok:read:x");
        assert_eq!(dispatched.lock().unwrap().len(), 1);
    }

    /// A child shell call takes `timeout_seconds` through the same schema
    /// as a direct call.
    #[cfg(unix)]
    #[tokio::test]
    async fn code_mode_shell_child_accepts_a_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let tools: Arc<dyn Tools> = Arc::new(CheckedTools::new(
            Arc::new(crate::tools::NativeTools::new(dir.path().to_path_buf())) as Arc<dyn Tools>,
            None,
            vec![],
            vec![],
            vec![],
        ));
        let outcome = run_codemode(
            tools,
            CancelToken::new(),
            "const r = await tools.shell({command: 'printf hi', timeout_seconds: 5}); \
             return r.status + ':' + r.content;",
        )
        .await;
        assert_eq!(outcome.status, Status::Succeeded, "{}", outcome.content);
        assert_eq!(outcome.content, "succeeded:hi\nexit status: 0");
    }

    /// A script's own "out of memory" text is its error, not the engine's
    /// heap limit.
    #[tokio::test]
    async fn script_error_text_that_mentions_out_of_memory_is_not_the_heap_limit() {
        let (tools, _dispatched) = fake_tools(immediate_handler());
        let outcome = run_codemode(
            tools,
            CancelToken::new(),
            "throw new Error('cc: out of memory');",
        )
        .await;
        assert_eq!(outcome.status, Status::Failed, "{}", outcome.content);
        assert!(
            !outcome.content.contains("ran out of memory"),
            "{}",
            outcome.content
        );
        assert!(
            outcome.content.contains("cc: out of memory"),
            "{}",
            outcome.content
        );
    }

    #[tokio::test]
    async fn a_script_that_throws_keeps_the_output_before_the_error() {
        let (tools, _dispatched) = fake_tools(immediate_handler());
        let outcome = run_codemode(
            Arc::clone(&tools),
            CancelToken::new(),
            "output('one'); output({two: 2}); throw new Error('first line\\nsecond line');",
        )
        .await;
        assert_eq!(outcome.status, Status::Failed, "{}", outcome.content);
        let (error, output) = outcome
            .content
            .split_once("\n\nOutput before the error:\n")
            .unwrap_or_else(|| panic!("no output section: {}", outcome.content));
        assert!(
            error.starts_with("codemode failed: script error: Error: first line\nsecond line"),
            "{error}"
        );
        assert_eq!(output, "one\n{\"two\":2}");

        let silent = run_codemode(tools, CancelToken::new(), "throw new Error('boom');").await;
        assert!(
            silent
                .content
                .starts_with("codemode failed: script error: Error: boom"),
            "{}",
            silent.content
        );
        assert!(!silent.content.contains("Output"), "{}", silent.content);
    }

    #[tokio::test]
    async fn malformed_script_fails_without_panicking() {
        let (tools, _dispatched) = fake_tools(immediate_handler());
        let outcome = run_codemode(Arc::clone(&tools), CancelToken::new(), "const = ;").await;
        assert_eq!(outcome.status, Status::Failed);
        assert!(
            outcome.content.contains("script error"),
            "content: {}",
            outcome.content
        );
        // A fresh call afterwards is unaffected.
        let outcome = run_codemode(tools, CancelToken::new(), "return 'still works';").await;
        assert_eq!(outcome.status, Status::Succeeded);
        assert_eq!(outcome.content, "still works");
    }

    /// Peak resident set size of this process, in bytes.
    fn peak_rss_bytes() -> u64 {
        // SAFETY: `rusage` is plain numbers, for which all zeroes is a value.
        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        // SAFETY: `usage` is a live `rusage` for the call to write.
        unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) };
        let max = usage.ru_maxrss as u64;
        // macOS reports bytes; Linux reports kilobytes.
        if cfg!(target_os = "macos") {
            max
        } else {
            max * 1024
        }
    }

    /// Aborts this test process if its peak resident set passes 1 GiB,
    /// so a missing memory cap cannot exhaust the machine. Stops when
    /// dropped at the end of the test.
    struct MemoryWatchdog(Arc<AtomicBool>);

    impl MemoryWatchdog {
        fn start() -> MemoryWatchdog {
            let done = Arc::new(AtomicBool::new(false));
            let stop = Arc::clone(&done);
            std::thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    if peak_rss_bytes() > (1 << 30) {
                        eprintln!("memory watchdog: peak RSS above 1 GiB, aborting");
                        std::process::abort();
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            });
            MemoryWatchdog(done)
        }
    }

    impl Drop for MemoryWatchdog {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn script_that_exhausts_memory_fails_and_the_next_call_works() {
        let _watchdog = MemoryWatchdog::start();
        let (tools, _dispatched) = fake_tools(immediate_handler());
        let outcome = run_codemode(
            Arc::clone(&tools),
            CancelToken::new(),
            "output('begun'); const kept = []; for (;;) { kept.push(new Array(1000).fill(1)); }",
        )
        .await;
        assert_eq!(outcome.status, Status::Failed, "{}", outcome.content);
        assert_eq!(
            outcome.content,
            "codemode failed: script ran out of memory (the limit is 256 MiB)\
             \n\nOutput before the error:\nbegun"
        );
        let next = run_codemode(tools, CancelToken::new(), "return 'still works';").await;
        assert_eq!(next.status, Status::Succeeded);
        assert_eq!(next.content, "still works");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn codemode_children_keep_caller_turn_and_tool_ancestry() {
        let capture = crate::runtime::test_capture::global();
        let turn = tracing::info_span!("turn", codemode_test = "turn");
        let tool = turn.in_scope(|| tracing::info_span!("tool", codemode_test = "tool"));
        let handler: Handler = Arc::new(|call: Call, _ctx: ToolContext| {
            Box::pin(async move {
                tracing::info!(
                    code_mode_test = "child_before_yield",
                    tool_name = %call.name
                );
                tokio::task::yield_now().await;
                tracing::info!(
                    code_mode_test = "child_after_yield",
                    tool_name = %call.name
                );
                Outcome::new(call.id, Status::Succeeded, "child-ok")
            })
        });
        let (tools, _dispatched) = fake_tools(handler);
        let ctx = test_ctx(CancelToken::new());
        let call = test_call("const r = await tools.read({path:'a'}); return r.content;");
        let outcome = execute(&QuickJsEngine, tools, &ctx, &call)
            .instrument(tool.clone())
            .await;
        assert_eq!(outcome.status, Status::Succeeded, "{}", outcome.content);
        assert_eq!(outcome.content, "child-ok");

        let mut seen = Vec::new();
        for event in capture.events() {
            let Some(marker) = event.fields.get("code_mode_test") else {
                continue;
            };
            if !matches!(marker.as_str(), "child_before_yield" | "child_after_yield")
                || event.fields.get("tool_name").map(String::as_str) != Some("read")
            {
                continue;
            }
            seen.push(marker.clone());
            let turn_span = event
                .ancestry
                .iter()
                .find(|span| {
                    span.name == "turn"
                        && span.fields.get("codemode_test").map(String::as_str) == Some("turn")
                })
                .expect("turn ancestor");
            let tool_span = event
                .ancestry
                .iter()
                .find(|span| {
                    span.name == "tool"
                        && span.fields.get("codemode_test").map(String::as_str) == Some("tool")
                })
                .expect("tool ancestor");
            assert!(
                event.ancestry.iter().position(|span| span == turn_span)
                    < event.ancestry.iter().position(|span| span == tool_span)
            );
            assert_eq!(turn_span.fields.get("codemode_test").unwrap(), "turn");
            assert_eq!(tool_span.fields.get("codemode_test").unwrap(), "tool");
        }
        seen.sort();
        assert_eq!(seen, vec!["child_after_yield", "child_before_yield"]);
    }
}
