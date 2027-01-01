use std::collections::VecDeque;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tracing::Instrument;
use tracing::field::Empty;

use crate::contracts::{
    ActiveTurn, Call, CancelToken, EffortBoundary, Entry, Fault, Feedback, Model, ModelError, Next,
    Outcome, Pending, Phase, Pos, Prepare, Preview, READ_TIMEOUT_CODE, Record, Reply, Request,
    ResultOf, RetryWait, Status, StepEnd, Stop, ToolContext, Tools, Usage, turn_reporter,
};
use crate::retry::{RetryPolicy, jitter_sample};

/// Grace a dispatched tool gets to settle after cancellation is
/// signalled before its outcome is recorded `Unresolved`. The tool
/// receives the turn's cancel token, so cooperative operations
/// settle with their real outcome inside the grace; operations that
/// do not may already have taken effect and are never reported as
/// rolled back.
pub const CANCEL_GRACE: Duration = Duration::from_millis(250);

/// Awaited after each tool outcome has been recorded in the session.
/// Listeners observe accepted outcomes only; an error fails the turn
/// before any further dispatch. The call carries the tool name for
/// listener payloads. The record is the outcome as the history has it.
pub type OutcomeHook = Arc<dyn Fn(Call, Record) -> Pending<'static, ResultOf<()>> + Send + Sync>;

/// Awaited after each assistant reply has been accepted in the
/// session, before any of its calls dispatch or a completion check
/// runs. The host refreshes the bounded history view exposed to
/// tool checks there, so they never see a view frozen before the
/// accepted reply; an error fails the turn before dispatch.
pub type AssistantHook = Arc<dyn Fn(Pos) -> Pending<'static, ResultOf<()>> + Send + Sync>;

/// Verdict of an independent completion check on a proposed answer.
pub enum CompletionCheck {
    /// Accept the answer and close the turn.
    Done,
    /// Record the feedback as workflow entries and continue the turn.
    Feedback(Vec<Feedback>),
}

/// Awaited when the model proposes a text-only answer. The closure
/// records nothing itself; returning `Feedback` makes the loop record
/// one workflow entry per item through `end_step(StepEnd::Workflow)`.
pub type CompletionHook = Arc<
    dyn Fn(Arc<dyn ActiveTurn>, Pos, String) -> Pending<'static, ResultOf<CompletionCheck>>
        + Send
        + Sync,
>;

/// Rewrites reply text while it streams, before anything shows or records
/// it. The loop opens one stream per model attempt.
pub trait ReplyFilter: Send + Sync {
    fn open(&self) -> Box<dyn ReplyStream>;
}

pub trait ReplyStream: Send {
    /// Take the next raw text and return what is now safe to show.
    fn push<'a>(&'a mut self, delta: &'a str) -> Pending<'a, ResultOf<String>>;
    /// The reply ended; return whatever is still held back.
    fn finish(&mut self) -> Pending<'_, ResultOf<String>>;
}

/// Optional integration points wired by the headless host. The plain
/// [`run`] entry point uses a hook-free value.
#[derive(Clone)]
pub struct LoopHooks {
    pub prepare: Arc<dyn Prepare>,
    pub after_assistant: Option<AssistantHook>,
    pub after_outcome: Option<OutcomeHook>,
    pub completion_check: Option<CompletionHook>,
    pub reply_filter: Option<Arc<dyn ReplyFilter>>,
    pub retry: RetryPolicy,
}

impl LoopHooks {
    pub fn new(prepare: Arc<dyn Prepare>) -> LoopHooks {
        LoopHooks {
            prepare,
            after_assistant: None,
            after_outcome: None,
            completion_check: None,
            reply_filter: None,
            retry: RetryPolicy::DEFAULT,
        }
    }
}

struct StepTrace {
    span: tracing::Span,
    step: u64,
    through: Pos,
    started: Instant,
    outcome: &'static str,
    calls: Option<usize>,
}

impl StepTrace {
    fn new(span: tracing::Span, step: u64, through: Pos) -> Self {
        StepTrace {
            span,
            step,
            through,
            started: Instant::now(),
            outcome: "incomplete",
            calls: None,
        }
    }

    fn finish(&mut self, outcome: &'static str) {
        self.outcome = outcome;
    }
}

impl Drop for StepTrace {
    fn drop(&mut self) {
        let elapsed_ms = self.started.elapsed().as_millis() as u64;
        self.span.record("outcome", self.outcome);
        self.span.record("elapsed_ms", elapsed_ms);
        if let Some(calls) = self.calls {
            self.span.record("calls", calls);
        }
        tracing::event!(
            name: "step.finished",
            target: "mote::agent_loop",
            parent: &self.span,
            tracing::Level::DEBUG,
            step = self.step,
            through = self.through,
            outcome = self.outcome,
            calls = self.calls,
            elapsed_ms = elapsed_ms
        );
    }
}

struct PrepareTrace {
    span: tracing::Span,
    step: u64,
    phase: &'static str,
    started: Instant,
    outcome: &'static str,
    messages: usize,
    tools: usize,
    output_reserve: usize,
}

impl PrepareTrace {
    fn new(span: tracing::Span, step: u64, phase: &'static str) -> Self {
        PrepareTrace {
            span,
            step,
            phase,
            started: Instant::now(),
            outcome: "incomplete",
            messages: 0,
            tools: 0,
            output_reserve: 0,
        }
    }

    fn finish(&mut self, outcome: &'static str) {
        self.outcome = outcome;
    }

    fn ready(&mut self, request: &Request) {
        self.outcome = "ready";
        self.messages = request.input.len();
        self.tools = request.tools.len();
        self.output_reserve = request.effort.output_reserve;
    }
}

impl Drop for PrepareTrace {
    fn drop(&mut self) {
        let elapsed_ms = self.started.elapsed().as_millis() as u64;
        self.span.record("outcome", self.outcome);
        self.span.record("elapsed_ms", elapsed_ms);
        self.span.record("messages", self.messages);
        self.span.record("tools", self.tools);
        self.span.record("output_reserve", self.output_reserve);
        tracing::event!(
            name: "prepare.finished",
            target: "mote::agent_loop",
            parent: &self.span,
            tracing::Level::DEBUG,
            step = self.step,
            phase = self.phase,
            outcome = self.outcome,
            messages = self.messages,
            tools = self.tools,
            output_reserve = self.output_reserve,
            elapsed_ms = elapsed_ms
        );
    }
}

struct AttemptTrace<'a> {
    span: tracing::Span,
    step: u64,
    attempt: u64,
    connection: &'a str,
    model: &'a str,
    started: Instant,
    outcome: &'static str,
    stop: &'static str,
    provider: Option<String>,
    http_status: Option<u16>,
    calls: Option<usize>,
    usage: Option<Usage>,
}

impl<'a> AttemptTrace<'a> {
    fn new(
        span: tracing::Span,
        step: u64,
        attempt: u64,
        connection: &'a str,
        model: &'a str,
    ) -> Self {
        AttemptTrace {
            span,
            step,
            attempt,
            connection,
            model,
            started: Instant::now(),
            outcome: "incomplete",
            stop: "",
            provider: None,
            http_status: None,
            calls: None,
            usage: None,
        }
    }

    fn succeed(&mut self, reply: &Reply) {
        self.outcome = "ok";
        self.stop = "";
        self.calls = Some(reply.calls.len());
        self.usage = reply.usage.clone();
        self.provider = reply
            .metadata
            .as_ref()
            .map(|metadata| metadata.provider.clone());
    }

    fn fail(&mut self, error: &ModelError) {
        self.outcome = if error.is_cancelled() {
            "cancelled"
        } else {
            "error"
        };
        self.stop = error.stop.category();
        self.http_status = error.http_status;
        self.provider = error.provider.as_deref().map(str::to_string);
    }
}

impl Drop for AttemptTrace<'_> {
    fn drop(&mut self) {
        let elapsed_ms = self.started.elapsed().as_millis() as u64;
        self.span.record("outcome", self.outcome);
        self.span.record("stop", self.stop);
        if let Some(provider) = self.provider.as_deref() {
            self.span.record("provider", provider);
        }
        self.span.record("http_status", self.http_status);
        self.span.record("calls", self.calls);
        self.span.record("elapsed_ms", elapsed_ms);
        if let Some(usage) = &self.usage {
            self.span.record("input_tokens", usage.input_tokens);
            self.span.record("output_tokens", usage.output_tokens);
            self.span.record("cached_tokens", usage.cached_tokens);
            self.span.record("reasoning_tokens", usage.reasoning_tokens);
        }
        let input_tokens = self.usage.as_ref().and_then(|usage| usage.input_tokens);
        let output_tokens = self.usage.as_ref().and_then(|usage| usage.output_tokens);
        let cached_tokens = self.usage.as_ref().and_then(|usage| usage.cached_tokens);
        let reasoning_tokens = self.usage.as_ref().and_then(|usage| usage.reasoning_tokens);
        tracing::event!(
            name: "model.attempt.finished",
            target: "mote::agent_loop",
            parent: &self.span,
            tracing::Level::DEBUG,
            step = self.step,
            attempt = self.attempt,
            connection = self.connection,
            model = self.model,
            provider = self.provider.as_deref(),
            outcome = self.outcome,
            stop = self.stop,
            http_status = self.http_status,
            calls = self.calls,
            input_tokens = input_tokens,
            output_tokens = output_tokens,
            cached_tokens = cached_tokens,
            reasoning_tokens = reasoning_tokens,
            elapsed_ms = elapsed_ms
        );
    }
}

struct RetryWaitTrace {
    span: tracing::Span,
    step: u64,
    attempt: u64,
    max_attempts: u64,
    delay_ms: u64,
    stop: &'static str,
    http_status: Option<u16>,
    started: Instant,
    outcome: &'static str,
}

impl RetryWaitTrace {
    fn new(
        span: tracing::Span,
        step: u64,
        attempt: u64,
        max_attempts: u64,
        delay: Duration,
        stop: &'static str,
        http_status: Option<u16>,
    ) -> Self {
        RetryWaitTrace {
            span,
            step,
            attempt,
            max_attempts,
            delay_ms: delay.as_millis() as u64,
            stop,
            http_status,
            started: Instant::now(),
            outcome: "incomplete",
        }
    }

    fn finish(&mut self, outcome: &'static str) {
        self.outcome = outcome;
    }
}

impl Drop for RetryWaitTrace {
    fn drop(&mut self) {
        let elapsed_ms = self.started.elapsed().as_millis() as u64;
        self.span.record("outcome", self.outcome);
        self.span.record("elapsed_ms", elapsed_ms);
        tracing::event!(
            name: "retry.wait.finished",
            target: "mote::agent_loop",
            parent: &self.span,
            tracing::Level::DEBUG,
            step = self.step,
            attempt = self.attempt,
            max_attempts = self.max_attempts,
            delay_ms = self.delay_ms,
            stop = self.stop,
            http_status = self.http_status,
            outcome = self.outcome,
            elapsed_ms = elapsed_ms
        );
    }
}

fn trace_skipped_calls(parent: &tracing::Span, step: u64, calls: &[Call], reason: &'static str) {
    for call in calls {
        tracing::event!(
            name: "tool.outcome",
            target: "mote::agent_loop",
            parent: parent,
            tracing::Level::DEBUG,
            step = step,
            call_id = %call.id,
            tool = %call.name,
            outcome = "cancelled",
            reason = reason,
            elapsed_ms = 0u64
        );
    }
}

fn trace_unresolved_call(parent: &tracing::Span, step: u64, call: &Call, elapsed_ms: u64) {
    tracing::event!(
        name: "tool.outcome",
        target: "mote::agent_loop",
        parent: parent,
        tracing::Level::DEBUG,
        step = step,
        call_id = %call.id,
        tool = %call.name,
        outcome = "unresolved",
        reason = "cancellation_grace_expired",
        elapsed_ms = elapsed_ms
    );
}

pub async fn run(
    turn: Arc<dyn ActiveTurn>,
    through: Pos,
    model: Arc<dyn Model>,
    tools: Arc<dyn Tools>,
    prepare: Arc<dyn Prepare>,
) -> ResultOf<()> {
    run_with(turn, through, model, tools, LoopHooks::new(prepare)).await
}

/// [`run`] with host hooks: accepted-outcome listeners and independent
/// completion checks. Without hooks this behaves exactly like [`run`].
pub async fn run_with(
    turn: Arc<dyn ActiveTurn>,
    through: Pos,
    model: Arc<dyn Model>,
    tools: Arc<dyn Tools>,
    hooks: LoopHooks,
) -> ResultOf<()> {
    // One token for the whole run: the turn's cancellation signal,
    // linked into every dispatched tool context.
    let cancel = turn.cancel_token();
    let parent = turn.trace_span();
    let loop_span = if parent.is_none() {
        tracing::debug_span!(
            target: "mote::agent_loop",
            "loop",
            outcome = Empty,
            elapsed_ms = Empty
        )
    } else {
        tracing::debug_span!(
            target: "mote::agent_loop",
            parent: &parent,
            "loop",
            outcome = Empty,
            elapsed_ms = Empty
        )
    };
    let started = Instant::now();
    let result = run_inner(&turn, through, &model, &tools, &hooks, &cancel, &loop_span)
        .instrument(loop_span.clone())
        .await;
    let elapsed_ms = started.elapsed().as_millis() as u64;
    let (outcome, category, stop, http_status) = match &result {
        Ok(()) => ("ok", "", "", None),
        Err(Fault::Cancelled) => ("cancelled", "cancelled", "cancelled", None),
        Err(fault) => {
            let (stop, http_status) = match fault {
                Fault::Model(error) => (error.stop.category(), error.http_status),
                _ => ("", None),
            };
            ("failed", fault.category(), stop, http_status)
        }
    };
    loop_span.record("outcome", outcome);
    loop_span.record("elapsed_ms", elapsed_ms);
    tracing::debug!(
        name: "loop.finished",
        target: "mote::agent_loop",
        parent: &loop_span,
        outcome = outcome,
        category = category,
        stop = stop,
        http_status = http_status,
        elapsed_ms = elapsed_ms
    );
    if outcome == "failed" {
        tracing::warn!(
            name: "loop.failed",
            target: "mote::agent_loop",
            parent: &loop_span,
            outcome = outcome,
            category = category,
            stop = stop,
            http_status = http_status,
            elapsed_ms = elapsed_ms
        );
    }
    result
}

fn fault_outcome(fault: &Fault, cancel: &CancelToken) -> &'static str {
    if *fault == Fault::Cancelled || cancel.is_cancelled() {
        "cancelled"
    } else {
        "failed"
    }
}

async fn run_inner(
    turn: &Arc<dyn ActiveTurn>,
    mut through: Pos,
    model: &Arc<dyn Model>,
    tools: &Arc<dyn Tools>,
    hooks: &LoopHooks,
    cancel: &CancelToken,
    loop_span: &tracing::Span,
) -> ResultOf<()> {
    let prepare = &hooks.prepare;
    let mut step_number = 0u64;

    loop {
        step_number += 1;
        let step = step_number;
        let step_span = tracing::debug_span!(
            target: "mote::agent_loop",
            parent: loop_span,
            "step",
            step = step,
            through = through,
            outcome = Empty,
            calls = Empty,
            elapsed_ms = Empty
        );
        let mut step_trace = StepTrace::new(step_span.clone(), step, through);

        turn.set_phase(Phase::Preparing);
        let prepare_span = tracing::debug_span!(
            target: "mote::agent_loop",
            parent: &step_span,
            "prepare",
            step = step,
            phase = "initial",
            outcome = Empty,
            messages = Empty,
            tools = Empty,
            output_reserve = Empty,
            elapsed_ms = Empty
        );
        let mut prepare_trace = PrepareTrace::new(prepare_span.clone(), step, "initial");
        // Freeze the confirmed effort selection before anything else in this
        // step is read. A change accepted later applies to the next step.
        let boundary = match race_cancel(
            prepare_span
                .in_scope(|| turn.effort_boundary(through))
                .instrument(prepare_span.clone()),
            cancel,
        )
        .await
        {
            Raced::Cancelled => {
                prepare_trace.finish("cancelled");
                step_trace.finish("cancelled");
                return interrupt_turn(turn, Vec::new()).await;
            }
            Raced::Done(Ok(boundary)) => boundary,
            Raced::Done(Err(fault)) => {
                prepare_trace.finish("failed");
                step_trace.finish(fault_outcome(&fault, cancel));
                return fail_or_interrupt(turn, cancel, Vec::new(), fault).await;
            }
        };
        // A step offers the tools of every MCP server, also the first one
        // of a launch, which may come while servers still connect.
        if let Raced::Cancelled = race_cancel(tools.ready(), cancel).await {
            prepare_trace.finish("cancelled");
            step_trace.finish("cancelled");
            return interrupt_turn(turn, Vec::new()).await;
        }
        // Scoped async listing (availability + configured
        // restrictions + dynamic filters) inside the same
        // cancellation race as preparation itself.
        let listing_ctx = tools.context_for("prepare", cancel.clone());
        let definitions = match race_cancel(
            prepare_span
                .in_scope(|| tools.definitions_scoped(&listing_ctx))
                .instrument(prepare_span.clone()),
            cancel,
        )
        .await
        {
            Raced::Cancelled => {
                prepare_trace.finish("cancelled");
                step_trace.finish("cancelled");
                return interrupt_turn(turn, Vec::new()).await;
            }
            Raced::Done(definitions) => definitions,
        };
        let resolved = match prepare_span.in_scope(|| prepare.resolve_effort(boundary.requested)) {
            Ok(resolved) => resolved,
            Err(fault) => {
                prepare_trace.finish("failed");
                step_trace.finish(fault_outcome(&fault, cancel));
                return fail_or_interrupt(turn, cancel, Vec::new(), fault).await;
            }
        };
        let effort = EffortBoundary {
            through: boundary.through,
            requested: boundary.requested,
            resolved,
        };
        let mut request = match race_cancel(
            prepare_span
                .in_scope(|| {
                    prepare.build_at_boundary(
                        turn.view(through),
                        effort.clone(),
                        definitions.clone(),
                    )
                })
                .instrument(prepare_span.clone()),
            cancel,
        )
        .await
        {
            Raced::Cancelled => {
                prepare_trace.finish("cancelled");
                step_trace.finish("cancelled");
                return interrupt_turn(turn, Vec::new()).await;
            }
            Raced::Done(Ok(request)) => Arc::new(request),
            Raced::Done(Err(fault)) => {
                prepare_trace.finish("failed");
                step_trace.finish(fault_outcome(&fault, cancel));
                return fail_or_interrupt(turn, cancel, Vec::new(), fault).await;
            }
        };
        prepare_trace.ready(&request);
        drop(prepare_trace);
        // Retries reuse this exact request; the published settings describe it.
        turn.set_active_effort(Some(request.effort.clone()));

        // Counted across the step, an overflow rebuild included.
        let mut silent = 0;
        let mut attempted = race_cancel(
            attempt(
                turn,
                model,
                Arc::clone(&request),
                cancel.clone(),
                hooks,
                &mut silent,
                &step_span,
                step,
            ),
            cancel,
        )
        .await;
        if let Raced::Done(Err(Fault::Model(error))) = &attempted
            && error.stop == Stop::ContextOverflow
        {
            // Estimates can be too low. Ask once for a smaller request; if
            // there is none, the provider's own error is the useful one.
            let overflow_span = tracing::debug_span!(
                target: "mote::agent_loop",
                parent: &step_span,
                "prepare",
                step = step,
                phase = "overflow",
                outcome = Empty,
                messages = Empty,
                tools = Empty,
                output_reserve = Empty,
                elapsed_ms = Empty
            );
            let mut overflow_trace = PrepareTrace::new(overflow_span.clone(), step, "overflow");
            let rebuilt = overflow_span
                .in_scope(|| {
                    prepare.build_after_overflow(
                        turn.view(through),
                        effort,
                        definitions,
                        Arc::clone(&request),
                    )
                })
                .instrument(overflow_span.clone());
            match race_cancel(rebuilt, cancel).await {
                Raced::Cancelled => {
                    overflow_trace.finish("cancelled");
                    step_trace.finish("cancelled");
                    return interrupt_turn(turn, Vec::new()).await;
                }
                Raced::Done(Ok(Some(smaller))) if smaller.input != request.input => {
                    overflow_trace.ready(&smaller);
                    drop(overflow_trace);
                    request = Arc::new(smaller);
                    turn.set_active_effort(Some(request.effort.clone()));
                    turn.retrying(None);
                    attempted = race_cancel(
                        attempt(
                            turn,
                            model,
                            Arc::clone(&request),
                            cancel.clone(),
                            hooks,
                            &mut silent,
                            &step_span,
                            step,
                        ),
                        cancel,
                    )
                    .await;
                }
                // A context that cannot shrink keeps the original error.
                Raced::Done(Ok(_) | Err(Fault::Budget)) => {
                    overflow_trace.finish("none");
                }
                Raced::Done(Err(fault)) => {
                    overflow_trace.finish("failed");
                    step_trace.finish(fault_outcome(&fault, cancel));
                    return fail_or_interrupt(turn, cancel, Vec::new(), fault).await;
                }
            }
        }
        let mut reply = match attempted {
            Raced::Cancelled => {
                step_trace.finish("cancelled");
                return interrupt_turn(turn, Vec::new()).await;
            }
            Raced::Done(Ok(reply)) => reply,
            Raced::Done(Err(fault)) => {
                step_trace.finish(fault_outcome(&fault, cancel));
                return fail_or_interrupt(turn, cancel, Vec::new(), fault).await;
            }
        };

        // Successful replies keep the effective settings they ran with.
        // Provider-default requests stay unstamped so old histories are unchanged.
        if reply.effort.is_none() && request.effort != Default::default() {
            reply.effort = Some(Box::new(request.effort.clone()));
        }
        step_trace.calls = Some(reply.calls.len());
        // The accepted record is what runs and what the check sees.
        let (assistant_pos, calls, proposal) = match turn.record(Entry::Assistant(reply)).await {
            Ok(Record {
                pos,
                entry: Entry::Assistant(accepted),
            }) => (pos, accepted.calls, accepted.text),
            Ok(_) => {
                let fault =
                    Fault::Invalid("the saved record is not the assistant reply".to_owned());
                step_trace.finish(fault_outcome(&fault, cancel));
                return fail_or_interrupt(turn, cancel, Vec::new(), fault).await;
            }
            Err(fault) => {
                step_trace.finish(fault_outcome(&fault, cancel));
                return fail_or_interrupt(turn, cancel, Vec::new(), fault).await;
            }
        };
        if let Err(halt) = run_calls(
            turn,
            tools,
            hooks,
            cancel,
            &step_span,
            assistant_pos,
            &calls,
        )
        .await
        {
            return settle(turn, cancel, &mut step_trace, &calls, halt).await;
        }

        if calls.is_empty() {
            // No cap on completion-requested continuations (ADR 0054):
            // each check decides when to stop asking for another step.
            if let Some(check) = &hooks.completion_check {
                match race_cancel(
                    step_span
                        .in_scope(|| check(Arc::clone(turn), assistant_pos, proposal))
                        .instrument(step_span.clone()),
                    cancel,
                )
                .await
                {
                    Raced::Cancelled => {
                        step_trace.finish("cancelled");
                        return interrupt_turn(turn, Vec::new()).await;
                    }
                    Raced::Done(Err(fault)) => {
                        step_trace.finish(fault_outcome(&fault, cancel));
                        return fail_or_interrupt(turn, cancel, Vec::new(), fault).await;
                    }
                    Raced::Done(Ok(CompletionCheck::Feedback(items))) if !items.is_empty() => {
                        match turn.end_step(StepEnd::Workflow(items)).await {
                            Ok(Next::Continue(next)) => {
                                step_trace.finish("continued");
                                through = next;
                                continue;
                            }
                            Ok(Next::Closed) => {
                                if cancel.is_cancelled() {
                                    step_trace.finish("cancelled");
                                    return Err(Fault::Cancelled);
                                }
                                step_trace.finish("completed");
                                return Ok(());
                            }
                            Err(Fault::Cancelled) => {
                                step_trace.finish("cancelled");
                                return interrupt_turn(turn, Vec::new()).await;
                            }
                            Err(fault) => {
                                step_trace.finish("failed");
                                return Err(fault);
                            }
                        }
                    }
                    Raced::Done(Ok(CompletionCheck::Done | CompletionCheck::Feedback(_))) => {}
                }
            }
        }

        let reason = if calls.is_empty() {
            StepEnd::Answer
        } else {
            StepEnd::Tools
        };

        match turn.end_step(reason).await {
            Ok(Next::Continue(next)) => {
                step_trace.finish("continued");
                through = next;
            }
            // A closed step converted to an interruption by a
            // cancellation racing this boundary reports cancelled;
            // cancellation after final saving begins never reaches
            // here with the token fired.
            Ok(Next::Closed) => {
                if cancel.is_cancelled() {
                    step_trace.finish("cancelled");
                    return Err(Fault::Cancelled);
                }
                step_trace.finish("completed");
                return Ok(());
            }
            Err(Fault::Cancelled) => {
                step_trace.finish("cancelled");
                return interrupt_turn(turn, Vec::new()).await;
            }
            Err(fault) => {
                step_trace.finish("failed");
                return Err(fault);
            }
        }
    }
}

/// Where [`run_calls`] stopped early, and why. Every call of an accepted reply
/// is owed one outcome: [`run_calls`] records the answers, and [`settle`] deals
/// with the calls that have none.
struct Halt<'a> {
    /// The first call that never started.
    unrun: usize,
    cause: Cause<'a>,
}

impl<'a> Halt<'a> {
    fn new(unrun: usize, cause: Cause<'a>) -> Box<Self> {
        Box::new(Halt { unrun, cause })
    }
}

enum Cause<'a> {
    /// The turn was cancelled. Holds the call before `unrun` if it gave no
    /// answer within [`CANCEL_GRACE`].
    Cancelled(Option<Unanswered<'a>>),
    /// [`may_dispatch`] failed. Reported as it is, also when the turn is
    /// cancelled by then, because a failed save cancels the turn too.
    Refused(Fault),
    /// A hook failed, or an outcome could not be recorded. A cancelled turn
    /// ends as interrupted instead.
    Fault(Fault),
}

/// A call that was abandoned. Its future is kept until the step has ended, so
/// that nothing it does when dropped reaches the recorded outcome.
struct Unanswered<'a> {
    elapsed_ms: u64,
    _running: Pending<'a, Outcome>,
}

/// Run the calls of the reply recorded at `reply`, one at a time and in order,
/// and record each answer.
async fn run_calls<'a>(
    turn: &Arc<dyn ActiveTurn>,
    tools: &'a Arc<dyn Tools>,
    hooks: &LoopHooks,
    cancel: &CancelToken,
    step_span: &tracing::Span,
    reply: Pos,
    calls: &[Call],
) -> Result<(), Box<Halt<'a>>> {
    let cancelled = |unrun| Halt::new(unrun, Cause::Cancelled(None));
    if let Some(hook) = &hooks.after_assistant {
        let heard = step_span
            .in_scope(|| hook(reply))
            .instrument(step_span.clone());
        match race_cancel(heard, cancel).await {
            Raced::Cancelled => return Err(cancelled(0)),
            Raced::Done(Err(fault)) => return Err(Halt::new(0, Cause::Fault(fault))),
            Raced::Done(Ok(())) => {}
        }
    }

    turn.set_phase(Phase::Executing);
    for (index, call) in calls.iter().enumerate() {
        if cancel.is_cancelled() {
            return Err(cancelled(index));
        }
        match may_dispatch(turn, reply, index, cancel)
            .instrument(step_span.clone())
            .await
        {
            Ok(()) => {}
            Err(Fault::Cancelled) => return Err(cancelled(index)),
            Err(fault) => return Err(Halt::new(index, Cause::Refused(fault))),
        }
        if cancel.is_cancelled() {
            return Err(cancelled(index));
        }
        // Dispatch boundary: tools receive the turn token in
        // their context. Cancellation during dispatch signals the
        // pending operation; it gets the grace to settle with its
        // real outcome, after which remaining calls are skipped.
        let ctx = ToolContext {
            report: Some(turn_reporter(Arc::clone(turn))),
            ..tools.context_for(&call.id, cancel.clone())
        };
        let started = Instant::now();
        let mut dispatched: Pending<'a, Outcome> = Box::pin(
            step_span
                .in_scope(|| tools.run_ctx(call.clone(), ctx))
                .instrument(step_span.clone()),
        );
        let next = index + 1;
        let (outcome, in_grace) = tokio::select! {
            biased;
            outcome = &mut dispatched => (outcome, false),
            _ = cancel.cancelled() => {
                match tokio::time::timeout(CANCEL_GRACE, &mut dispatched).await {
                    Ok(outcome) => (outcome, true),
                    Err(_) => {
                        let unanswered = Unanswered {
                            elapsed_ms: started.elapsed().as_millis() as u64,
                            _running: dispatched,
                        };
                        return Err(Halt::new(next, Cause::Cancelled(Some(unanswered))));
                    }
                }
            }
        };
        let faulted = |fault| Halt::new(next, Cause::Fault(fault));
        let recorded = turn.record(Entry::Tool(outcome)).await.map_err(faulted)?;
        // An answer given in the grace is recorded, and no hook hears of it.
        if in_grace {
            return Err(cancelled(next));
        }
        if let Some(hook) = &hooks.after_outcome {
            let heard = step_span
                .in_scope(|| hook(call.clone(), recorded))
                .instrument(step_span.clone());
            match race_cancel(heard, cancel).await {
                Raced::Cancelled => return Err(cancelled(next)),
                Raced::Done(Err(fault)) => return Err(faulted(fault)),
                Raced::Done(Ok(())) => {}
            }
        }
    }
    Ok(())
}

/// End the turn of a reply whose calls stopped early. Cancellation records an
/// outcome for every call still without one. A fault records none, also when
/// the turn is cancelled by then.
async fn settle(
    turn: &Arc<dyn ActiveTurn>,
    cancel: &CancelToken,
    trace: &mut StepTrace,
    calls: &[Call],
    halt: Box<Halt<'_>>,
) -> ResultOf<()> {
    let Halt { unrun, cause } = *halt;
    if let Cause::Cancelled(Some(unanswered)) = &cause {
        let call = &calls[unrun - 1];
        trace_unresolved_call(&trace.span, trace.step, call, unanswered.elapsed_ms);
    }
    trace_skipped_calls(
        &trace.span,
        trace.step,
        &calls[unrun..],
        "cancelled_before_dispatch",
    );
    match cause {
        Cause::Cancelled(unanswered) => {
            let unresolved = unanswered
                .as_ref()
                .map(|_| unresolved_outcome(&calls[unrun - 1]));
            let outcomes = unresolved
                .into_iter()
                .chain(skipped_outcomes(&calls[unrun..]))
                .collect();
            trace.finish("cancelled");
            interrupt_turn(turn, outcomes).await
        }
        Cause::Refused(fault) => {
            trace.finish("failed");
            fail(turn, fault).await
        }
        Cause::Fault(fault) => {
            trace.finish(fault_outcome(&fault, cancel));
            fail_or_interrupt(turn, cancel, Vec::new(), fault).await
        }
    }
}

/// Whether the call at `index` of the reply recorded at `reply` may run now.
async fn may_dispatch(
    turn: &Arc<dyn ActiveTurn>,
    reply: Pos,
    index: usize,
    cancel: &CancelToken,
) -> ResultOf<()> {
    // A call can change things that outlive Mote, so the reply that asked for
    // it is saved first. The save has been running since the reply was
    // recorded, so waiting here, after the hook, adds the least delay.
    if index == 0 {
        tokio::select! {
            // A failed save cancels the turn too. Looked at first, it is
            // reported as what it is.
            biased;
            saved = turn.wait_confirmed(reply) => saved?,
            _ = cancel.cancelled() => return Err(Fault::Cancelled),
        }
    }
    turn.check_active().await
}

enum Raced<T> {
    Done(T),
    Cancelled,
}

/// Race a step-boundary future against the turn token. Dropping the
/// loser is the dispatch boundary: no further work from that future
/// is recorded afterwards.
async fn race_cancel<T>(future: impl Future<Output = T>, cancel: &CancelToken) -> Raced<T> {
    if cancel.is_cancelled() {
        return Raced::Cancelled;
    }
    let mut future = Box::pin(future);
    tokio::select! {
        biased;
        value = &mut future => Raced::Done(value),
        _ = cancel.cancelled() => Raced::Cancelled,
    }
}

fn skipped_outcomes(calls: &[Call]) -> Vec<Outcome> {
    calls
        .iter()
        .map(|call| Outcome {
            children: Vec::new(),
            images: Vec::new(),
            id: call.id.clone(),
            status: Status::Cancelled,
            content: "cancelled before dispatch: the tool did not run".to_string(),
        })
        .collect()
}

fn unresolved_outcome(call: &Call) -> Outcome {
    Outcome {
        children: Vec::new(),
        images: Vec::new(),
        id: call.id.clone(),
        status: Status::Unresolved,
        content: "outcome unknown: cancellation grace expired before the tool settled; the operation may have taken effect".to_string(),
    }
}

/// Record one synthetic outcome per undispatched/uncertain call, then
/// end the turn as interrupted. The session confirms through the
/// last synthetic before publishing the interruption.
async fn interrupt_turn(turn: &Arc<dyn ActiveTurn>, synthetics: Vec<Outcome>) -> ResultOf<()> {
    for outcome in synthetics {
        match turn.record(Entry::Tool(outcome)).await {
            Ok(_) => {}
            Err(Fault::Cancelled) => {}
            Err(fault) => return Err(fault),
        }
    }
    match turn.end_step(StepEnd::Interrupted).await {
        Ok(_) => Err(Fault::Cancelled),
        Err(Fault::Cancelled) => Err(Fault::Cancelled),
        Err(fault) => Err(fault),
    }
}

async fn fail_or_interrupt(
    turn: &Arc<dyn ActiveTurn>,
    cancel: &CancelToken,
    synthetics: Vec<Outcome>,
    fault: Fault,
) -> ResultOf<()> {
    if fault == Fault::Cancelled || cancel.is_cancelled() {
        interrupt_turn(turn, synthetics).await
    } else {
        fail(turn, fault).await
    }
}

/// Send `request` until it succeeds or the retry policy gives up. Every
/// attempt is the same request. The caller races this against cancellation,
/// which drops a wait at once.
async fn attempt(
    turn: &Arc<dyn ActiveTurn>,
    model: &Arc<dyn Model>,
    request: Arc<Request>,
    cancel: CancelToken,
    hooks: &LoopHooks,
    silent: &mut u64,
    step_span: &tracing::Span,
    step: u64,
) -> ResultOf<Reply> {
    let mut failed = 0;

    loop {
        turn.check_active().await?;
        let attempt_number = failed + 1;
        let attempt_span = tracing::debug_span!(
            target: "mote::agent_loop",
            parent: step_span,
            "model.attempt",
            step = step,
            attempt = attempt_number,
            connection = %request.connection,
            model = %request.model,
            provider = Empty,
            outcome = Empty,
            stop = Empty,
            http_status = Empty,
            calls = Empty,
            input_tokens = Empty,
            output_tokens = Empty,
            cached_tokens = Empty,
            reasoning_tokens = Empty,
            elapsed_ms = Empty
        );

        let result = {
            let mut trace = AttemptTrace::new(
                attempt_span.clone(),
                step,
                attempt_number,
                &request.connection,
                &request.model,
            );
            let progress_turn = Arc::clone(turn);
            let emit: Arc<dyn Fn(Preview) + Send + Sync> =
                Arc::new(move |preview| progress_turn.progress(preview));

            let result = match &hooks.reply_filter {
                None => {
                    attempt_span
                        .in_scope(|| model.attempt(Arc::clone(&request), cancel.clone(), emit))
                        .instrument(attempt_span.clone())
                        .await
                }
                Some(filter) => {
                    attempt_span
                        .in_scope(|| {
                            filtered_attempt(
                                model,
                                Arc::clone(&request),
                                cancel.clone(),
                                emit,
                                filter,
                            )
                        })
                        .instrument(attempt_span.clone())
                        .await
                }
            };
            match &result {
                Ok(reply) => trace.succeed(reply),
                Err(error) => trace.fail(error),
            }
            result
        };
        let mut error = match result {
            Ok(reply) => return Ok(reply),
            Err(error) => error,
        };
        failed += 1;
        if error.code.as_deref() == Some(READ_TIMEOUT_CODE) {
            *silent += 1;
        }
        let max_attempts = hooks.retry.limit(failed, *silent, &error);
        let Some(delay) = hooks.retry.delay(failed, *silent, &error, jitter_sample()) else {
            tracing::warn!(
                name: "model.failed",
                target: "mote::agent_loop",
                parent: step_span,
                step = step,
                attempt = failed,
                connection = %request.connection,
                model = %request.model,
                stop = error.stop.category(),
                http_status = error.http_status
            );
            error.attempts = failed;
            return Err(Fault::Model(error));
        };
        let stop = error.stop.category();
        let http_status = error.http_status;
        turn.retrying(Some(RetryWait {
            attempt: failed + 1,
            max_attempts,
            delay,
            error,
        }));
        let wait_span = tracing::debug_span!(
            target: "mote::agent_loop",
            parent: step_span,
            "retry.wait",
            step = step,
            attempt = failed + 1,
            max_attempts = max_attempts,
            delay_ms = delay.as_millis() as u64,
            stop = stop,
            http_status = http_status,
            outcome = Empty,
            elapsed_ms = Empty
        );
        let mut wait_trace = RetryWaitTrace::new(
            wait_span.clone(),
            step,
            failed + 1,
            max_attempts,
            delay,
            stop,
            http_status,
        );
        if !delay.is_zero() {
            tokio::time::sleep(delay)
                .instrument(wait_span.clone())
                .await;
            wait_trace.finish("waited");
        } else {
            wait_trace.finish("immediate");
        }
    }
}

/// One attempt whose text passes through a reply filter. Previews queue
/// while the filter runs, and waiting text is merged, so a slow filter
/// delays the display but never the provider stream.
async fn filtered_attempt(
    model: &Arc<dyn Model>,
    request: Arc<Request>,
    cancel: CancelToken,
    emit: Arc<dyn Fn(Preview) + Send + Sync>,
    filter: &Arc<dyn ReplyFilter>,
) -> Result<Reply, ModelError> {
    let (queue, mut queued) = tokio::sync::mpsc::unbounded_channel();
    let mut text = FilteredText::open(filter);
    let mut running = model.attempt(
        request,
        cancel,
        Arc::new(move |preview| {
            let _ = queue.send(preview);
        }),
    );
    let mut result = None;
    let mut waiting = VecDeque::new();
    loop {
        if waiting.is_empty() && result.is_none() {
            tokio::select! {
                biased;
                done = &mut running => result = Some(done),
                Some(preview) = queued.recv() => waiting.push_back(preview),
            }
        }
        while let Ok(preview) = queued.try_recv() {
            waiting.push_back(preview);
        }
        let Some(preview) = waiting.pop_front() else {
            if result.is_some() {
                break;
            }
            continue;
        };
        let shown = match preview {
            // Text previews are cumulative: the newest replaces the rest.
            Preview::Text(_) if matches!(waiting.front(), Some(Preview::Text(_))) => continue,
            Preview::Text(raw) => {
                let mut advance = Box::pin(text.advance(&raw));
                // Keep polling the model while the filter works.
                loop {
                    tokio::select! {
                        biased;
                        shown = &mut advance => break shown.map(Preview::Text),
                        done = &mut running, if result.is_none() => result = Some(done),
                    }
                }
            }
            other => Some(other),
        };
        if let Some(shown) = shown {
            emit(shown);
        }
    }
    let mut reply = result.expect("the loop ends with a result")?;
    reply.text = text.complete(&reply.text).await;
    Ok(reply)
}

/// Raw reply text and its filtered form. After a filter error the reply is
/// shown and recorded unfiltered; the filter itself reports the error.
struct FilteredText<'a> {
    filter: &'a Arc<dyn ReplyFilter>,
    stream: Box<dyn ReplyStream>,
    raw: String,
    shown: String,
    failed: bool,
}

impl<'a> FilteredText<'a> {
    fn open(filter: &'a Arc<dyn ReplyFilter>) -> Self {
        FilteredText {
            stream: filter.open(),
            filter,
            raw: String::new(),
            shown: String::new(),
            failed: false,
        }
    }

    /// Catch up with cumulative `raw`; `None` when nothing new is visible.
    async fn advance(&mut self, raw: &str) -> Option<String> {
        if self.failed {
            return Some(raw.to_string());
        }
        if !raw.starts_with(&self.raw) {
            // The provider replaced its text, so earlier state is void.
            self.restart();
        }
        let delta = &raw[self.raw.len()..];
        if delta.is_empty() {
            return None;
        }
        match self.stream.push(delta).await {
            Ok(text) => {
                self.raw.push_str(delta);
                self.shown.push_str(&text);
                (!text.is_empty()).then(|| self.shown.clone())
            }
            Err(_) => {
                self.failed = true;
                Some(raw.to_string())
            }
        }
    }

    /// The filtered form of the complete reply text.
    async fn complete(mut self, raw: &str) -> String {
        self.advance(raw).await;
        if self.failed || raw.is_empty() {
            return raw.to_string();
        }
        match self.stream.finish().await {
            Ok(rest) => {
                self.shown.push_str(&rest);
                self.shown
            }
            Err(_) => raw.to_string(),
        }
    }

    fn restart(&mut self) {
        self.stream = self.filter.open();
        self.raw.clear();
        self.shown.clear();
    }
}

async fn fail(turn: &Arc<dyn ActiveTurn>, fault: Fault) -> ResultOf<()> {
    match turn.end_step(StepEnd::Failed(fault.clone())).await {
        Ok(_) => Err(fault),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::ToolPreview;
    use std::collections::VecDeque;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::contracts::{
        Call, Definition, HistoryView, ModelError, Observe, Outcome, Pending, Record, Status, Stop,
        Store, ToolContext,
    };
    use crate::session::Session;
    use crate::session::start as start_session;
    use crate::session::tests::{AppendRequest, controlled_store, next_append};

    struct EmptyView;

    impl HistoryView for EmptyView {
        fn read(&self, first: Pos, last: Pos) -> Pending<'_, ResultOf<Vec<Record>>> {
            let _ = (first, last);
            Box::pin(async { Ok(Vec::new()) })
        }
    }

    struct FakeTurn {
        next_pos: Mutex<Pos>,
        check_active_calls: AtomicUsize,
        check_active_plan: Mutex<VecDeque<ResultOf<()>>>,
        record_plan: Mutex<VecDeque<Fault>>,
        /// The record that would get this position fails.
        record_fault_at: Mutex<Option<(Pos, Fault)>>,
        /// The next saved entry is stored as this one instead.
        accepted_as: Mutex<Option<Entry>>,
        /// This `check_active` call, counted from 1, cancels the turn.
        cancel_on_check: Mutex<Option<usize>>,
        entries: Mutex<Vec<(Pos, Entry)>>,
        progress: Mutex<Vec<Preview>>,
        waits: Mutex<Vec<Option<RetryWait>>>,
        step_ends: Mutex<Vec<StepEnd>>,
        saves_awaited: Mutex<Vec<Pos>>,
        views: Mutex<Vec<Pos>>,
        cancel: CancelToken,
        phases: Mutex<Vec<Phase>>,
    }

    impl FakeTurn {
        fn new(through: Pos) -> Self {
            Self {
                next_pos: Mutex::new(through + 1),
                check_active_calls: AtomicUsize::new(0),
                check_active_plan: Mutex::new(VecDeque::new()),
                record_plan: Mutex::new(VecDeque::new()),
                record_fault_at: Mutex::new(None),
                accepted_as: Mutex::new(None),
                cancel_on_check: Mutex::new(None),
                entries: Mutex::new(Vec::new()),
                progress: Mutex::new(Vec::new()),
                waits: Mutex::new(Vec::new()),
                step_ends: Mutex::new(Vec::new()),
                saves_awaited: Mutex::new(Vec::new()),
                views: Mutex::new(Vec::new()),
                cancel: CancelToken::new(),
                phases: Mutex::new(Vec::new()),
            }
        }

        fn last_pos(&self) -> Pos {
            *self.next_pos.lock().unwrap() - 1
        }
    }

    impl ActiveTurn for FakeTurn {
        fn view(&self, through: Pos) -> Arc<dyn HistoryView> {
            self.views.lock().unwrap().push(through);
            Arc::new(EmptyView)
        }

        fn record(&self, entry: Entry) -> Pending<'_, ResultOf<Record>> {
            let failure = self.record_plan.lock().unwrap().pop_front().or_else(|| {
                let next = *self.next_pos.lock().unwrap();
                let planned = self.record_fault_at.lock().unwrap();
                let (at, fault) = planned.as_ref()?;
                (*at == next).then(|| fault.clone())
            });
            let result = if let Some(fault) = failure {
                Err(fault)
            } else {
                let mut next = self.next_pos.lock().unwrap();
                let pos = *next;
                *next += 1;
                let entry = self.accepted_as.lock().unwrap().take().unwrap_or(entry);
                self.entries.lock().unwrap().push((pos, entry.clone()));
                Ok(Record { pos, entry })
            };
            Box::pin(async move { result })
        }

        fn wait_confirmed(&self, pos: Pos) -> Pending<'_, ResultOf<()>> {
            self.saves_awaited.lock().unwrap().push(pos);
            Box::pin(async { Ok(()) })
        }

        fn end_step(&self, reason: StepEnd) -> Pending<'_, ResultOf<Next>> {
            self.step_ends.lock().unwrap().push(reason.clone());
            let next = match reason {
                StepEnd::Tools => Ok(Next::Continue(self.last_pos())),
                StepEnd::Answer => Ok(Next::Closed),
                StepEnd::Failed(_) => Ok(Next::Closed),
                StepEnd::Interrupted => Ok(Next::Closed),
                StepEnd::Workflow(_) => Ok(Next::Continue(self.last_pos())),
            };
            Box::pin(async move { next })
        }

        fn progress(&self, preview: Preview) {
            self.progress.lock().unwrap().push(preview);
        }

        fn cancel_token(&self) -> CancelToken {
            self.cancel.clone()
        }

        fn set_phase(&self, phase: Phase) {
            self.phases.lock().unwrap().push(phase);
        }

        fn retrying(&self, wait: Option<RetryWait>) {
            self.waits.lock().unwrap().push(wait);
        }

        fn check_active(&self) -> Pending<'_, ResultOf<()>> {
            let number = self.check_active_calls.fetch_add(1, Ordering::SeqCst) + 1;
            if *self.cancel_on_check.lock().unwrap() == Some(number) {
                self.cancel.cancel();
            }
            let result = self
                .check_active_plan
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(Ok(()));
            Box::pin(async move { result })
        }
    }

    enum ModelStep {
        Reply {
            previews: Vec<Preview>,
            reply: Reply,
        },
        Stop {
            previews: Vec<Preview>,
            stop: Stop,
        },
        Fail(ModelError),
    }

    struct FakeModel {
        steps: Mutex<VecDeque<ModelStep>>,
        requests: Mutex<Vec<Arc<Request>>>,
    }

    impl FakeModel {
        fn new(steps: Vec<ModelStep>) -> Self {
            Self {
                steps: Mutex::new(steps.into()),
                requests: Mutex::new(Vec::new()),
            }
        }
    }

    impl Model for FakeModel {
        fn attempt(
            &self,
            req: Arc<Request>,
            _cancel: CancelToken,
            emit: Arc<dyn Fn(Preview) + Send + Sync>,
        ) -> Pending<'_, Result<Reply, ModelError>> {
            self.requests.lock().unwrap().push(req);
            let step = self
                .steps
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected model attempt");
            let result = match step {
                ModelStep::Reply { previews, reply } => {
                    for preview in previews {
                        emit(preview);
                    }
                    Ok(reply)
                }
                ModelStep::Stop { previews, stop } => {
                    for preview in previews {
                        emit(preview);
                    }
                    Err(stop.into())
                }
                ModelStep::Fail(error) => Err(error),
            };
            Box::pin(async move { result })
        }
    }

    struct PrepareCall {
        through: Pos,
        tools: Vec<Definition>,
    }

    struct FakePrepare {
        planned: Mutex<VecDeque<ResultOf<Request>>>,
        calls: Mutex<Vec<PrepareCall>>,
    }

    impl FakePrepare {
        fn new() -> Self {
            Self {
                planned: Mutex::new(VecDeque::new()),
                calls: Mutex::new(Vec::new()),
            }
        }

        fn with_plan(plan: Vec<ResultOf<Request>>) -> Self {
            Self {
                planned: Mutex::new(plan.into()),
                calls: Mutex::new(Vec::new()),
            }
        }
    }

    impl Prepare for FakePrepare {
        fn build<'a>(
            &'a self,
            _view: Arc<dyn HistoryView>,
            through: Pos,
            tools: Vec<Definition>,
        ) -> Pending<'a, ResultOf<Request>> {
            let planned = self.planned.lock().unwrap().pop_front();
            let request = match planned {
                Some(result) => result,
                None => Ok(Request {
                    web_search: false,
                    effort: Default::default(),
                    model: "scripted".to_owned(),
                    connection: "scripted".to_owned(),
                    input: Vec::new(),
                    tools: tools.clone(),
                }),
            };
            self.calls
                .lock()
                .unwrap()
                .push(PrepareCall { through, tools });
            Box::pin(async move { request })
        }
    }

    struct FakeTools {
        definitions: Vec<Definition>,
        definitions_calls: AtomicUsize,
        planned: Mutex<VecDeque<Outcome>>,
        calls: Mutex<Vec<Call>>,
    }

    impl FakeTools {
        fn new() -> Self {
            Self {
                definitions: vec![
                    Definition {
                        description: String::new(),
                        availability: crate::contracts::Availability::Everywhere,
                        name: "read".to_owned(),
                        schema: "{}".to_owned(),
                    },
                    Definition {
                        description: String::new(),
                        availability: crate::contracts::Availability::Everywhere,
                        name: "edit".to_owned(),
                        schema: "{}".to_owned(),
                    },
                ],
                definitions_calls: AtomicUsize::new(0),
                planned: Mutex::new(VecDeque::new()),
                calls: Mutex::new(Vec::new()),
            }
        }

        fn with_outcomes(outcomes: Vec<Outcome>) -> Self {
            let tools = Self::new();
            *tools.planned.lock().unwrap() = outcomes.into();
            tools
        }
    }

    impl Tools for FakeTools {
        fn definitions(&self) -> Vec<Definition> {
            self.definitions_calls.fetch_add(1, Ordering::SeqCst);
            self.definitions.clone()
        }

        fn run(&self, call: Call) -> Pending<'_, Outcome> {
            self.calls.lock().unwrap().push(call.clone());
            let outcome = self.planned.lock().unwrap().pop_front().unwrap_or(Outcome {
                children: Vec::new(),
                images: Vec::new(),
                id: call.id,
                status: Status::Succeeded,
                content: format!("ran {}", call.name),
            });
            Box::pin(async move { outcome })
        }
    }

    fn call(id: &str, name: &str) -> Call {
        Call {
            id: id.to_owned(),
            name: name.to_owned(),
            args: "{}".to_owned(),
        }
    }

    fn reply(text: &str, calls: Vec<Call>) -> Reply {
        Reply {
            thinking: String::new(),
            sources: Vec::new(),
            effort: None,
            replay: None,

            usage: None,
            metadata: None,
            text: text.to_owned(),
            calls,
        }
    }

    fn outcome(id: &str, status: Status, content: &str) -> Outcome {
        Outcome {
            children: Vec::new(),
            images: Vec::new(),
            id: id.to_owned(),
            status,
            content: content.to_owned(),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn retries_after_dropped_preview_with_same_request() {
        let read_call = call("r1", "read");
        let edit_call = call("e1", "edit");
        let model = Arc::new(FakeModel::new(vec![
            ModelStep::Reply {
                previews: vec![Preview::Tool(ToolPreview::new("read", "preview"))],
                reply: reply("reading", vec![read_call.clone()]),
            },
            ModelStep::Stop {
                previews: vec![Preview::Tool(ToolPreview::new("edit", "preview"))],
                stop: Stop::Transient,
            },
            ModelStep::Reply {
                previews: vec![Preview::Tool(ToolPreview::new("edit", "preview 2"))],
                reply: reply("editing", vec![edit_call.clone()]),
            },
            ModelStep::Reply {
                previews: Vec::new(),
                reply: reply("done", Vec::new()),
            },
        ]));
        let tools = Arc::new(FakeTools::new());
        let prepare = Arc::new(FakePrepare::new());
        let turn = Arc::new(FakeTurn::new(1));

        let result = run(
            turn.clone(),
            1,
            model.clone(),
            tools.clone(),
            prepare.clone(),
        )
        .await;

        assert_eq!(result, Ok(()));
        assert_eq!(prepare.calls.lock().unwrap().len(), 3);
        assert_eq!(tools.definitions_calls.load(Ordering::SeqCst), 3);
        assert_eq!(model.requests.lock().unwrap().len(), 4);
        {
            let requests = model.requests.lock().unwrap();
            assert!(Arc::ptr_eq(&requests[1], &requests[2]));
        }
        assert_eq!(turn.waits.lock().unwrap().len(), 1);
        assert_eq!(
            *turn.progress.lock().unwrap(),
            vec![
                Preview::Tool(ToolPreview::new("read", "preview")),
                Preview::Tool(ToolPreview::new("edit", "preview")),
                Preview::Tool(ToolPreview::new("edit", "preview 2")),
            ]
        );
        let dispatched: Vec<String> = tools
            .calls
            .lock()
            .unwrap()
            .iter()
            .map(|call| call.id.clone())
            .collect();
        assert_eq!(dispatched, vec!["r1".to_owned(), "e1".to_owned()]);
        let entries: Vec<Entry> = turn
            .entries
            .lock()
            .unwrap()
            .iter()
            .map(|(_, entry)| entry.clone())
            .collect();
        assert_eq!(
            entries,
            vec![
                Entry::Assistant(reply("reading", vec![read_call])),
                Entry::Tool(outcome("r1", Status::Succeeded, "ran read")),
                Entry::Assistant(reply("editing", vec![edit_call])),
                Entry::Tool(outcome("e1", Status::Succeeded, "ran edit")),
                Entry::Assistant(reply("done", Vec::new())),
            ]
        );
        assert_eq!(
            *turn.step_ends.lock().unwrap(),
            vec![StepEnd::Tools, StepEnd::Tools, StepEnd::Answer]
        );
        assert_eq!(*turn.views.lock().unwrap(), vec![1, 3, 5]);
        let prepares: Vec<Pos> = prepare
            .calls
            .lock()
            .unwrap()
            .iter()
            .map(|call| call.through)
            .collect();
        assert_eq!(prepares, vec![1, 3, 5]);
        for prepared in prepare.calls.lock().unwrap().iter() {
            assert_eq!(prepared.tools.len(), 2);
            assert_eq!(prepared.tools[0].name, "read");
            assert_eq!(prepared.tools[1].name, "edit");
        }
        assert_eq!(turn.check_active_calls.load(Ordering::SeqCst), 6);
    }

    #[tokio::test]
    async fn stops_without_dispatch_when_acceptance_fails() {
        let model = Arc::new(FakeModel::new(vec![ModelStep::Reply {
            previews: Vec::new(),
            reply: reply("editing", vec![call("e1", "edit")]),
        }]));
        let tools = Arc::new(FakeTools::new());
        let prepare = Arc::new(FakePrepare::new());
        let turn = Arc::new(FakeTurn::new(1));
        turn.record_plan
            .lock()
            .unwrap()
            .push_back(Fault::Save("disk full".to_owned()));

        let result = run(
            turn.clone(),
            1,
            model.clone(),
            tools.clone(),
            prepare.clone(),
        )
        .await;

        assert_eq!(result, Err(Fault::Save("disk full".to_owned())));
        assert_eq!(model.requests.lock().unwrap().len(), 1);
        assert!(tools.calls.lock().unwrap().is_empty());
        assert!(turn.entries.lock().unwrap().is_empty());
        assert_eq!(
            *turn.step_ends.lock().unwrap(),
            vec![StepEnd::Failed(Fault::Save("disk full".to_owned()))]
        );
        assert_eq!(turn.check_active_calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn permanent_model_failure_ends_step_and_propagates() {
        for stop in [
            Stop::Failed,
            Stop::Truncated,
            Stop::ContextOverflow,
            Stop::Cancelled,
            Stop::Limit,
            Stop::AuthDenied,
        ] {
            let model = Arc::new(FakeModel::new(vec![ModelStep::Stop {
                previews: vec![Preview::Text("partial".to_owned())],
                stop: stop.clone(),
            }]));
            let tools = Arc::new(FakeTools::new());
            let prepare = Arc::new(FakePrepare::new());
            let turn = Arc::new(FakeTurn::new(1));

            let result = run(
                turn.clone(),
                1,
                model.clone(),
                tools.clone(),
                prepare.clone(),
            )
            .await;

            assert_eq!(result, Err(Fault::Model(stop.clone().into())));
            assert_eq!(model.requests.lock().unwrap().len(), 1);
            assert_eq!(turn.waits.lock().unwrap().len(), 0);
            assert!(tools.calls.lock().unwrap().is_empty());
            assert!(turn.entries.lock().unwrap().is_empty());
            assert_eq!(
                *turn.step_ends.lock().unwrap(),
                vec![StepEnd::Failed(Fault::Model(stop.into()))]
            );
            assert_eq!(
                *turn.progress.lock().unwrap(),
                vec![Preview::Text("partial".to_owned())]
            );
        }
    }

    /// Run one step against `steps` with no jitter. Returns the result, the
    /// requests sent and how long the run took on the paused clock.
    async fn run_retries(
        turn: &Arc<FakeTurn>,
        steps: Vec<ModelStep>,
    ) -> (ResultOf<()>, Vec<Arc<Request>>, Duration) {
        let model = Arc::new(FakeModel::new(steps));
        let mut hooks = LoopHooks::new(Arc::new(FakePrepare::new()));
        hooks.retry.jitter = 0.0;
        let started = tokio::time::Instant::now();
        let tools = Arc::new(FakeTools::new());
        let result = run_with(turn.clone(), 1, model.clone(), tools, hooks).await;
        let requests = model.requests.lock().unwrap().clone();
        (result, requests, started.elapsed())
    }

    fn overloaded(retry_after: Option<u64>) -> ModelError {
        ModelError {
            retry_after: retry_after.map(Duration::from_secs),
            ..ModelError::new(Stop::Transient).with_http_status(529)
        }
    }

    fn waited(turn: &FakeTurn) -> Vec<(u64, u64)> {
        turn.waits
            .lock()
            .unwrap()
            .iter()
            .map(|wait| {
                let wait = wait.as_ref().expect("a retry after a failure says why");
                (wait.attempt, wait.delay.as_secs())
            })
            .collect()
    }

    #[tokio::test(start_paused = true)]
    async fn backoff_waits_then_reuses_identical_request() {
        let turn = Arc::new(FakeTurn::new(1));
        let steps = (0..5).map(|_| ModelStep::Fail(overloaded(None))).collect();

        let (result, requests, elapsed) = run_retries(&turn, steps).await;

        let failure = Fault::Model(ModelError {
            attempts: 5,
            ..overloaded(None)
        });
        assert_eq!(result, Err(failure.clone()));
        assert_eq!(requests.len(), 5);
        assert!(requests.iter().all(|r| Arc::ptr_eq(r, &requests[0])));
        assert_eq!(waited(&turn), [(2, 1), (3, 2), (4, 4), (5, 8)]);
        assert_eq!(elapsed.as_secs(), 15);
        assert_eq!(turn.check_active_calls.load(Ordering::SeqCst), 5);
        assert!(turn.entries.lock().unwrap().is_empty());
        assert_eq!(
            *turn.step_ends.lock().unwrap(),
            vec![StepEnd::Failed(failure)]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_second_silence_in_a_step_ends_it() {
        let silent = || ModelError::new(Stop::Transient).with_raw_code(READ_TIMEOUT_CODE);
        let counts = |turn: &FakeTurn| -> Vec<(u64, u64)> {
            let waits = turn.waits.lock().unwrap();
            waits
                .iter()
                .flatten()
                .map(|wait| (wait.attempt, wait.max_attempts))
                .collect()
        };

        let turn = Arc::new(FakeTurn::new(1));
        let steps = (0..2).map(|_| ModelStep::Fail(silent())).collect();
        let (result, requests, _) = run_retries(&turn, steps).await;
        assert!(matches!(result, Err(Fault::Model(error)) if error.attempts == 2));
        assert_eq!(requests.len(), 2);
        assert_eq!(counts(&turn), [(2, 2)]);

        let turn = Arc::new(FakeTurn::new(1));
        let steps = [silent(), overloaded(None), silent()]
            .map(ModelStep::Fail)
            .into();
        let (result, requests, _) = run_retries(&turn, steps).await;
        assert!(matches!(result, Err(Fault::Model(error)) if error.attempts == 3));
        assert_eq!(requests.len(), 3);
        assert_eq!(counts(&turn), [(2, 2), (3, 5)]);
    }

    #[tokio::test(start_paused = true)]
    async fn server_delay_overrides_backoff() {
        let turn = Arc::new(FakeTurn::new(1));
        let steps = vec![
            ModelStep::Fail(overloaded(Some(7))),
            ModelStep::Reply {
                previews: Vec::new(),
                reply: reply("done", Vec::new()),
            },
        ];

        let (result, _, elapsed) = run_retries(&turn, steps).await;

        assert_eq!(result, Ok(()));
        assert_eq!(waited(&turn), [(2, 7)]);
        assert_eq!(elapsed.as_secs(), 7);
    }

    #[tokio::test(start_paused = true)]
    async fn long_server_delay_fails_without_waiting() {
        let turn = Arc::new(FakeTurn::new(1));

        let (result, requests, elapsed) =
            run_retries(&turn, vec![ModelStep::Fail(overloaded(Some(300)))]).await;

        assert_eq!(result, Err(Fault::Model(overloaded(Some(300)))));
        assert_eq!(requests.len(), 1);
        assert!(waited(&turn).is_empty());
        assert_eq!(elapsed, Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn cancel_during_wait_sends_no_request() {
        let turn = Arc::new(FakeTurn::new(1));
        let canceller = {
            let turn = turn.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(3)).await;
                turn.cancel.cancel();
            })
        };

        let (result, requests, elapsed) =
            run_retries(&turn, vec![ModelStep::Fail(overloaded(Some(60)))]).await;

        canceller.await.unwrap();
        assert_eq!(result, Err(Fault::Cancelled));
        assert_eq!(requests.len(), 1);
        assert_eq!(elapsed.as_secs(), 3);
        assert_eq!(*turn.step_ends.lock().unwrap(), vec![StepEnd::Interrupted]);
    }

    #[tokio::test]
    async fn preparation_failure_skips_model() {
        for fault in [Fault::Read("history unavailable".to_owned()), Fault::Budget] {
            let model = Arc::new(FakeModel::new(Vec::new()));
            let tools = Arc::new(FakeTools::new());
            let prepare = Arc::new(FakePrepare::with_plan(vec![Err(fault.clone())]));
            let turn = Arc::new(FakeTurn::new(1));

            let result = run(
                turn.clone(),
                1,
                model.clone(),
                tools.clone(),
                prepare.clone(),
            )
            .await;

            assert_eq!(result, Err(fault.clone()));
            assert!(model.requests.lock().unwrap().is_empty());
            assert!(tools.calls.lock().unwrap().is_empty());
            assert_eq!(turn.check_active_calls.load(Ordering::SeqCst), 0);
            assert!(turn.entries.lock().unwrap().is_empty());
            assert_eq!(
                *turn.step_ends.lock().unwrap(),
                vec![StepEnd::Failed(fault)]
            );
            assert_eq!(prepare.calls.lock().unwrap().len(), 1);
        }
    }

    #[tokio::test]
    async fn failed_and_rejected_tools_are_ordinary_outcomes() {
        let model = Arc::new(FakeModel::new(vec![
            ModelStep::Reply {
                previews: Vec::new(),
                reply: reply("trying", vec![call("r1", "read"), call("e1", "edit")]),
            },
            ModelStep::Reply {
                previews: Vec::new(),
                reply: reply("recovered", Vec::new()),
            },
        ]));
        let tools = Arc::new(FakeTools::with_outcomes(vec![
            outcome("r1", Status::Rejected, "missing path"),
            outcome("e1", Status::Failed, "conflict"),
        ]));
        let prepare = Arc::new(FakePrepare::new());
        let turn = Arc::new(FakeTurn::new(1));

        let result = run(
            turn.clone(),
            1,
            model.clone(),
            tools.clone(),
            prepare.clone(),
        )
        .await;

        assert_eq!(result, Ok(()));
        let entries: Vec<Entry> = turn
            .entries
            .lock()
            .unwrap()
            .iter()
            .map(|(_, entry)| entry.clone())
            .collect();
        assert_eq!(
            entries,
            vec![
                Entry::Assistant(reply(
                    "trying",
                    vec![call("r1", "read"), call("e1", "edit")]
                )),
                Entry::Tool(outcome("r1", Status::Rejected, "missing path")),
                Entry::Tool(outcome("e1", Status::Failed, "conflict")),
                Entry::Assistant(reply("recovered", Vec::new())),
            ]
        );
        assert_eq!(
            *turn.step_ends.lock().unwrap(),
            vec![StepEnd::Tools, StepEnd::Answer]
        );
        assert_eq!(*turn.views.lock().unwrap(), vec![1, 4]);
        assert_eq!(model.requests.lock().unwrap().len(), 2);
        assert_eq!(prepare.calls.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn a_reply_is_waited_for_once_however_many_calls_it_has() {
        let turn = Arc::new(FakeTurn::new(1));
        let model = Arc::new(FakeModel::new(vec![
            ModelStep::Reply {
                previews: Vec::new(),
                reply: reply("editing", vec![call("e1", "edit"), call("e2", "edit")]),
            },
            ModelStep::Reply {
                previews: Vec::new(),
                reply: reply("done", Vec::new()),
            },
        ]));
        let tools = Arc::new(FakeTools::new());
        let prepare = Arc::new(FakePrepare::new());
        let result = run(turn.clone(), 1, model, tools.clone(), prepare).await;
        assert_eq!(result, Ok(()));
        assert_eq!(dispatched(&tools), ["e1", "e2"]);
        // Position 2 is the reply with calls. The answer has none to run.
        assert_eq!(*turn.saves_awaited.lock().unwrap(), [2]);
    }

    #[tokio::test]
    async fn check_active_failure_before_dispatch_stops_remaining_calls() {
        let model = Arc::new(FakeModel::new(vec![ModelStep::Reply {
            previews: Vec::new(),
            reply: reply("trying", vec![call("r1", "read"), call("e1", "edit")]),
        }]));
        let tools = Arc::new(FakeTools::new());
        let prepare = Arc::new(FakePrepare::new());
        let turn = Arc::new(FakeTurn::new(1));
        {
            let mut plan = turn.check_active_plan.lock().unwrap();
            plan.push_back(Ok(()));
            plan.push_back(Ok(()));
            plan.push_back(Err(Fault::StaleTurn));
        }

        let result = run(
            turn.clone(),
            1,
            model.clone(),
            tools.clone(),
            prepare.clone(),
        )
        .await;

        assert_eq!(result, Err(Fault::StaleTurn));
        assert_eq!(model.requests.lock().unwrap().len(), 1);
        let dispatched: Vec<String> = tools
            .calls
            .lock()
            .unwrap()
            .iter()
            .map(|call| call.id.clone())
            .collect();
        assert_eq!(dispatched, vec!["r1".to_owned()]);
        assert_eq!(turn.entries.lock().unwrap().len(), 2);
        assert_eq!(
            *turn.step_ends.lock().unwrap(),
            vec![StepEnd::Failed(Fault::StaleTurn)]
        );
        assert_eq!(turn.check_active_calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn completion_check_and_assistant_hook_see_accepted_reply_position() {
        let model = Arc::new(FakeModel::new(vec![ModelStep::Reply {
            previews: Vec::new(),
            reply: reply("done", Vec::new()),
        }]));
        let tools = Arc::new(FakeTools::new());
        let prepare = Arc::new(FakePrepare::new());
        let turn = Arc::new(FakeTurn::new(1));
        let assistant_positions = Arc::new(Mutex::new(Vec::new()));
        let check_positions = Arc::new(Mutex::new(Vec::new()));
        let mut hooks = LoopHooks::new(prepare.clone());
        hooks.after_assistant = Some({
            let assistant_positions = Arc::clone(&assistant_positions);
            Arc::new(move |pos| {
                let assistant_positions = Arc::clone(&assistant_positions);
                Box::pin(async move {
                    assistant_positions.lock().unwrap().push(pos);
                    Ok(())
                })
            })
        });
        hooks.completion_check = Some({
            let check_positions = Arc::clone(&check_positions);
            Arc::new(move |turn, through, proposal| {
                let check_positions = Arc::clone(&check_positions);
                Box::pin(async move {
                    assert_eq!(proposal, "done");
                    let _view = turn.view(through);
                    check_positions.lock().unwrap().push(through);
                    Ok(CompletionCheck::Done)
                })
            })
        });

        let result = run_with(turn.clone(), 1, model, tools, hooks).await;

        assert_eq!(result, Ok(()));
        // The user record is pos 1, so the accepted assistant reply
        // is pos 2: both hooks observe it, never the pre-reply
        // `through` the request was prepared at.
        assert_eq!(*assistant_positions.lock().unwrap(), vec![2]);
        assert_eq!(*check_positions.lock().unwrap(), vec![2]);
        assert_eq!(*turn.views.lock().unwrap(), vec![1, 2]);
    }

    #[tokio::test]
    async fn the_calls_run_are_those_of_the_accepted_reply() {
        let model = Arc::new(FakeModel::new(vec![
            ModelStep::Reply {
                previews: Vec::new(),
                reply: reply("editing", vec![call("e1", "edit")]),
            },
            ModelStep::Reply {
                previews: Vec::new(),
                reply: reply("done", Vec::new()),
            },
        ]));
        let tools = Arc::new(FakeTools::new());
        let prepare = Arc::new(FakePrepare::new());
        let turn = Arc::new(FakeTurn::new(1));
        *turn.accepted_as.lock().unwrap() =
            Some(Entry::Assistant(reply("saved", vec![call("e2", "edit")])));

        let result = run(turn.clone(), 1, model, tools.clone(), prepare).await;

        assert_eq!(result, Ok(()));
        assert_eq!(dispatched(&tools), ["e2"]);
    }

    #[tokio::test]
    async fn the_completion_check_reads_the_accepted_text() {
        let model = Arc::new(FakeModel::new(vec![ModelStep::Reply {
            previews: Vec::new(),
            reply: reply("proposed", Vec::new()),
        }]));
        let tools = Arc::new(FakeTools::new());
        let prepare = Arc::new(FakePrepare::new());
        let turn = Arc::new(FakeTurn::new(1));
        *turn.accepted_as.lock().unwrap() = Some(Entry::Assistant(reply("saved", Vec::new())));
        let proposals = Arc::new(Mutex::new(Vec::new()));
        let mut hooks = LoopHooks::new(prepare);
        hooks.completion_check = Some({
            let proposals = Arc::clone(&proposals);
            Arc::new(move |_turn, _through, proposal| {
                let proposals = Arc::clone(&proposals);
                Box::pin(async move {
                    proposals.lock().unwrap().push(proposal);
                    Ok(CompletionCheck::Done)
                })
            })
        });

        let result = run_with(turn.clone(), 1, model, tools, hooks).await;

        assert_eq!(result, Ok(()));
        assert_eq!(*proposals.lock().unwrap(), ["saved"]);
    }

    #[tokio::test]
    async fn a_saved_entry_that_is_not_the_reply_fails_the_turn_without_dispatch() {
        let model = Arc::new(FakeModel::new(vec![
            ModelStep::Reply {
                previews: Vec::new(),
                reply: reply("editing", vec![call("e1", "edit")]),
            },
            ModelStep::Reply {
                previews: Vec::new(),
                reply: reply("done", Vec::new()),
            },
        ]));
        let tools = Arc::new(FakeTools::new());
        let prepare = Arc::new(FakePrepare::new());
        let turn = Arc::new(FakeTurn::new(1));
        *turn.accepted_as.lock().unwrap() = Some(Entry::Tool(outcome(
            "e1",
            Status::Succeeded,
            "not the reply",
        )));

        let result = run(turn.clone(), 1, model, tools.clone(), prepare).await;

        let fault = Fault::Invalid("the saved record is not the assistant reply".to_owned());
        assert_eq!(result, Err(fault.clone()));
        assert_eq!(dispatched(&tools), Vec::<String>::new());
        assert_eq!(*turn.step_ends.lock().unwrap(), [StepEnd::Failed(fault)]);
    }

    #[tokio::test]
    async fn a_rejected_text_reply_runs_no_completion_check() {
        let model = Arc::new(FakeModel::new(vec![ModelStep::Reply {
            previews: Vec::new(),
            reply: reply("done", Vec::new()),
        }]));
        let tools = Arc::new(FakeTools::new());
        let prepare = Arc::new(FakePrepare::new());
        let turn = Arc::new(FakeTurn::new(1));
        turn.record_plan
            .lock()
            .unwrap()
            .push_back(Fault::Save("disk full".to_owned()));
        let checks = Arc::new(AtomicUsize::new(0));
        let mut hooks = LoopHooks::new(prepare);
        hooks.completion_check = Some({
            let checks = Arc::clone(&checks);
            Arc::new(move |_turn, _through, _proposal| {
                let checks = Arc::clone(&checks);
                Box::pin(async move {
                    checks.fetch_add(1, Ordering::SeqCst);
                    Ok(CompletionCheck::Done)
                })
            })
        });

        let result = run_with(turn.clone(), 1, model, tools.clone(), hooks).await;

        assert_eq!(result, Err(Fault::Save("disk full".to_owned())));
        assert_eq!(checks.load(Ordering::SeqCst), 0);
        assert_eq!(dispatched(&tools), Vec::<String>::new());
    }

    #[tokio::test]
    async fn empty_feedback_closes_the_turn_as_an_answer() {
        let model = Arc::new(FakeModel::new(vec![ModelStep::Reply {
            previews: Vec::new(),
            reply: reply("done", Vec::new()),
        }]));
        let tools = Arc::new(FakeTools::new());
        let prepare = Arc::new(FakePrepare::new());
        let turn = Arc::new(FakeTurn::new(1));
        let mut hooks = LoopHooks::new(prepare);
        hooks.completion_check = Some(Arc::new(|_turn, _through, _proposal| {
            Box::pin(async { Ok(CompletionCheck::Feedback(Vec::new())) })
        }));

        let result = run_with(turn.clone(), 1, model.clone(), tools, hooks).await;

        assert_eq!(result, Ok(()));
        assert_eq!(model.requests.lock().unwrap().len(), 1);
        assert_eq!(*turn.step_ends.lock().unwrap(), [StepEnd::Answer]);
    }

    fn entries_of(turn: &Arc<FakeTurn>) -> Vec<Entry> {
        turn.entries
            .lock()
            .unwrap()
            .iter()
            .map(|(_, entry)| entry.clone())
            .collect()
    }

    #[tokio::test]
    async fn cancel_between_edits_skips_undispatched_call() {
        let edits = vec![call("e1", "edit"), call("e2", "edit")];
        let model = Arc::new(FakeModel::new(vec![ModelStep::Reply {
            previews: Vec::new(),
            reply: reply("editing", edits.clone()),
        }]));
        let tools = Arc::new(FakeTools::new());
        let prepare = Arc::new(FakePrepare::new());
        let turn = Arc::new(FakeTurn::new(1));
        let mut hooks = LoopHooks::new(prepare.clone());
        hooks.after_outcome = Some({
            let cancel = turn.cancel.clone();
            Arc::new(move |_call, _record| {
                let cancel = cancel.clone();
                Box::pin(async move {
                    cancel.cancel();
                    Ok(())
                })
            })
        });

        let result = run_with(turn.clone(), 1, model, tools.clone(), hooks).await;

        assert_eq!(result, Err(Fault::Cancelled));
        // e2 was never dispatched: single synthetic Cancelled outcome.
        let dispatched: Vec<String> = tools
            .calls
            .lock()
            .unwrap()
            .iter()
            .map(|call| call.id.clone())
            .collect();
        assert_eq!(dispatched, vec!["e1".to_owned()]);
        assert_eq!(
            entries_of(&turn),
            vec![
                Entry::Assistant(reply("editing", edits)),
                Entry::Tool(outcome("e1", Status::Succeeded, "ran edit")),
                Entry::Tool(outcome(
                    "e2",
                    Status::Cancelled,
                    "cancelled before dispatch: the tool did not run"
                )),
            ]
        );
        assert_eq!(*turn.step_ends.lock().unwrap(), vec![StepEnd::Interrupted]);
        assert_eq!(
            *turn.phases.lock().unwrap(),
            vec![Phase::Preparing, Phase::Executing]
        );
    }

    #[tokio::test]
    async fn cancel_during_after_outcome_hook_skips_remaining_calls() {
        let edits = vec![call("e1", "edit"), call("e2", "edit")];
        let model = Arc::new(FakeModel::new(vec![ModelStep::Reply {
            previews: Vec::new(),
            reply: reply("editing", edits.clone()),
        }]));
        let tools = Arc::new(FakeTools::new());
        let prepare = Arc::new(FakePrepare::new());
        let turn = Arc::new(FakeTurn::new(1));
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let entered = Arc::new(Mutex::new(Some(entered_tx)));
        let mut hooks = LoopHooks::new(prepare.clone());
        hooks.after_outcome = Some(Arc::new(move |_call, _record| {
            let entered = Arc::clone(&entered);
            Box::pin(async move {
                let held = entered.lock().unwrap().take();
                if let Some(entered) = held {
                    let _ = entered.send(());
                }
                std::future::pending::<ResultOf<()>>().await
            })
        }));
        let handle = tokio::spawn({
            let turn: Arc<dyn ActiveTurn> = turn.clone();
            let model: Arc<dyn Model> = model;
            let tools: Arc<dyn Tools> = tools.clone();
            async move { run_with(turn, 1, model, tools, hooks).await }
        });
        tokio::time::timeout(Duration::from_secs(5), entered_rx)
            .await
            .expect("hook never entered")
            .expect("entered channel closed");
        turn.cancel.cancel();
        let result = tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("loop never finished")
            .expect("loop task panicked");

        assert_eq!(result, Err(Fault::Cancelled));
        // e1's real outcome was recorded before the hook; e2 was
        // never dispatched and gets its single synthetic outcome.
        let dispatched: Vec<String> = tools
            .calls
            .lock()
            .unwrap()
            .iter()
            .map(|call| call.id.clone())
            .collect();
        assert_eq!(dispatched, vec!["e1".to_owned()]);
        assert_eq!(
            entries_of(&turn),
            vec![
                Entry::Assistant(reply("editing", edits)),
                Entry::Tool(outcome("e1", Status::Succeeded, "ran edit")),
                Entry::Tool(outcome(
                    "e2",
                    Status::Cancelled,
                    "cancelled before dispatch: the tool did not run"
                )),
            ]
        );
        assert_eq!(*turn.step_ends.lock().unwrap(), vec![StepEnd::Interrupted]);
    }

    struct CooperativeTools {
        entered: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
        calls: Mutex<Vec<Call>>,
    }

    impl Tools for CooperativeTools {
        fn definitions(&self) -> Vec<Definition> {
            Vec::new()
        }

        fn run(&self, call: Call) -> Pending<'_, Outcome> {
            self.run_ctx(
                call,
                ToolContext {
                    scope: crate::contracts::ToolScope::OutsideCodeMode,
                    call_id: String::new(),
                    generation: 0,
                    cancel: CancelToken::new(),
                    parent: None,
                    report: None,
                },
            )
        }

        fn run_ctx(&self, call: Call, ctx: ToolContext) -> Pending<'_, Outcome> {
            self.calls.lock().unwrap().push(call.clone());
            let held = self.entered.lock().unwrap().take();
            if let Some(entered) = held {
                let _ = entered.send(());
            }
            Box::pin(async move {
                ctx.cancel.cancelled().await;
                // Most of the grace, on the paused clock.
                tokio::time::sleep(Duration::from_millis(200)).await;
                Outcome {
                    children: Vec::new(),
                    images: Vec::new(),
                    id: call.id,
                    status: Status::Succeeded,
                    content: "settled after cancel".to_string(),
                }
            })
        }
    }

    async fn run_until_tool_entered(
        turn: Arc<FakeTurn>,
        model: Arc<FakeModel>,
        entered_rx: tokio::sync::oneshot::Receiver<()>,
        tools: Arc<dyn Tools>,
    ) -> tokio::task::JoinHandle<ResultOf<()>> {
        let prepare = Arc::new(FakePrepare::new());
        let handle =
            tokio::spawn(
                async move { run_with(turn, 1, model, tools, LoopHooks::new(prepare)).await },
            );
        tokio::time::timeout(Duration::from_secs(5), entered_rx)
            .await
            .expect("tool never entered")
            .expect("entered channel closed");
        handle
    }

    #[tokio::test(start_paused = true)]
    async fn cooperative_tool_settles_within_grace_keeps_real_outcome() {
        let edits = vec![call("e1", "edit"), call("e2", "edit")];
        let model = Arc::new(FakeModel::new(vec![ModelStep::Reply {
            previews: Vec::new(),
            reply: reply("editing", edits.clone()),
        }]));
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let tools = Arc::new(CooperativeTools {
            entered: Mutex::new(Some(entered_tx)),
            calls: Mutex::new(Vec::new()),
        });
        let turn = Arc::new(FakeTurn::new(1));
        let handle = run_until_tool_entered(turn.clone(), model, entered_rx, tools.clone()).await;
        turn.cancel.cancel();
        let result = tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("loop never finished")
            .expect("loop task panicked");

        assert_eq!(result, Err(Fault::Cancelled));
        // The in-flight edit settled inside the grace with its real
        // outcome; only the undispatched edit is synthetic. No false
        // rollback is claimed for the settled edit.
        assert_eq!(
            entries_of(&turn),
            vec![
                Entry::Assistant(reply("editing", edits)),
                Entry::Tool(outcome("e1", Status::Succeeded, "settled after cancel")),
                Entry::Tool(outcome(
                    "e2",
                    Status::Cancelled,
                    "cancelled before dispatch: the tool did not run"
                )),
            ]
        );
        assert_eq!(tools.calls.lock().unwrap().len(), 1);
        assert_eq!(*turn.step_ends.lock().unwrap(), vec![StepEnd::Interrupted]);
    }

    fn two_edits() -> Vec<Call> {
        vec![call("e1", "edit"), call("e2", "edit")]
    }

    fn skipped(id: &str) -> Outcome {
        outcome(
            id,
            Status::Cancelled,
            "cancelled before dispatch: the tool did not run",
        )
    }

    fn outcomes_of(turn: &Arc<FakeTurn>) -> Vec<Outcome> {
        entries_of(turn)
            .into_iter()
            .filter_map(|entry| match entry {
                Entry::Tool(outcome) => Some(outcome),
                _ => None,
            })
            .collect()
    }

    /// Run one reply of two edits, with the hooks that `setup` sets.
    async fn run_two_edits(
        turn: &Arc<FakeTurn>,
        tools: Arc<dyn Tools>,
        setup: impl FnOnce(&mut LoopHooks),
    ) -> ResultOf<()> {
        let model = Arc::new(FakeModel::new(vec![ModelStep::Reply {
            previews: Vec::new(),
            reply: reply("editing", two_edits()),
        }]));
        let mut hooks = LoopHooks::new(Arc::new(FakePrepare::new()));
        setup(&mut hooks);
        run_with(turn.clone(), 1, model, tools, hooks).await
    }

    /// A tool that answers shortly after the turn is cancelled, which happens
    /// as soon as it runs.
    fn cancelled_while_running(turn: &Arc<FakeTurn>) -> Arc<CooperativeTools> {
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let cancel = turn.cancel.clone();
        tokio::spawn(async move {
            entered_rx.await.expect("tool never entered");
            cancel.cancel();
        });
        Arc::new(CooperativeTools {
            entered: Mutex::new(Some(entered_tx)),
            calls: Mutex::new(Vec::new()),
        })
    }

    #[tokio::test]
    async fn cancel_during_after_assistant_hook_runs_no_call() {
        let turn = Arc::new(FakeTurn::new(1));
        let tools = Arc::new(FakeTools::new());
        let cancel = turn.cancel.clone();
        let result = run_two_edits(&turn, tools.clone(), |hooks| {
            hooks.after_assistant = Some(Arc::new(move |_pos| {
                let cancel = cancel.clone();
                Box::pin(async move {
                    cancel.cancel();
                    std::future::pending::<ResultOf<()>>().await
                })
            }));
        })
        .await;

        assert_eq!(result, Err(Fault::Cancelled));
        assert_eq!(dispatched(&tools), Vec::<String>::new());
        assert_eq!(outcomes_of(&turn), [skipped("e1"), skipped("e2")]);
        assert_eq!(*turn.step_ends.lock().unwrap(), [StepEnd::Interrupted]);
        assert_eq!(*turn.phases.lock().unwrap(), [Phase::Preparing]);
    }

    #[tokio::test]
    async fn cancel_during_the_dispatch_check_skips_that_call() {
        let turn = Arc::new(FakeTurn::new(1));
        // The first check is the model attempt's, then one for each call.
        *turn.cancel_on_check.lock().unwrap() = Some(3);
        let tools = Arc::new(FakeTools::new());
        let result = run_two_edits(&turn, tools.clone(), |_| {}).await;

        assert_eq!(result, Err(Fault::Cancelled));
        assert_eq!(dispatched(&tools), ["e1"]);
        assert_eq!(
            outcomes_of(&turn),
            [outcome("e1", Status::Succeeded, "ran edit"), skipped("e2")]
        );
        assert_eq!(*turn.step_ends.lock().unwrap(), [StepEnd::Interrupted]);
    }

    #[tokio::test]
    async fn a_dispatch_check_fault_is_reported_even_when_cancelled() {
        let turn = Arc::new(FakeTurn::new(1));
        *turn.cancel_on_check.lock().unwrap() = Some(3);
        *turn.check_active_plan.lock().unwrap() = [Ok(()), Ok(()), Err(Fault::StaleTurn)].into();
        let tools = Arc::new(FakeTools::new());
        let result = run_two_edits(&turn, tools.clone(), |_| {}).await;

        assert_eq!(result, Err(Fault::StaleTurn));
        assert_eq!(dispatched(&tools), ["e1"]);
        assert_eq!(
            outcomes_of(&turn),
            [outcome("e1", Status::Succeeded, "ran edit")]
        );
        assert_eq!(
            *turn.step_ends.lock().unwrap(),
            [StepEnd::Failed(Fault::StaleTurn)]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_call_settled_within_the_grace_does_not_reach_after_outcome() {
        let turn = Arc::new(FakeTurn::new(1));
        let tools = cancelled_while_running(&turn);
        let heard = Arc::new(AtomicUsize::new(0));
        let result = run_two_edits(&turn, tools, |hooks| {
            let heard = Arc::clone(&heard);
            hooks.after_outcome = Some(Arc::new(move |_call, _record| {
                heard.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { Ok(()) })
            }));
        })
        .await;

        assert_eq!(result, Err(Fault::Cancelled));
        assert_eq!(heard.load(Ordering::SeqCst), 0);
        assert_eq!(
            outcomes_of(&turn),
            [
                outcome("e1", Status::Succeeded, "settled after cancel"),
                skipped("e2")
            ]
        );
    }

    /// Cancels its turn and never answers. When its call is dropped it notes
    /// how many entries and step ends the turn had.
    struct SilentTools {
        turn: Arc<FakeTurn>,
        dropped_at: Arc<Mutex<Option<(usize, usize)>>>,
    }

    struct NoteOnDrop {
        turn: Arc<FakeTurn>,
        at: Arc<Mutex<Option<(usize, usize)>>>,
    }

    impl Drop for NoteOnDrop {
        fn drop(&mut self) {
            let entries = self.turn.entries.lock().unwrap().len();
            let ends = self.turn.step_ends.lock().unwrap().len();
            *self.at.lock().unwrap() = Some((entries, ends));
        }
    }

    impl Tools for SilentTools {
        fn definitions(&self) -> Vec<Definition> {
            Vec::new()
        }

        fn run(&self, _call: Call) -> Pending<'_, Outcome> {
            let note = NoteOnDrop {
                turn: Arc::clone(&self.turn),
                at: Arc::clone(&self.dropped_at),
            };
            Box::pin(async move {
                note.turn.cancel.cancel();
                std::future::pending::<Outcome>().await
            })
        }
    }

    /// Nested calls of a dropped call report as they stop, so it is kept until
    /// its outcome is recorded.
    #[tokio::test(start_paused = true)]
    async fn a_call_without_an_answer_is_dropped_after_the_step_ends() {
        let turn = Arc::new(FakeTurn::new(1));
        let dropped_at = Arc::new(Mutex::new(None));
        let tools = Arc::new(SilentTools {
            turn: Arc::clone(&turn),
            dropped_at: Arc::clone(&dropped_at),
        });
        let result = run_two_edits(&turn, tools, |_| {}).await;

        assert_eq!(result, Err(Fault::Cancelled));
        // The reply, the unresolved and the skipped outcome; one step end.
        assert_eq!(*dropped_at.lock().unwrap(), Some((3, 1)));
    }

    #[tokio::test]
    async fn an_outcome_that_cannot_be_recorded_fails_the_step() {
        let fault = Fault::Save("disk full".to_owned());
        let turn = Arc::new(FakeTurn::new(1));
        // The reply is at 2, so the first outcome would be at 3.
        *turn.record_fault_at.lock().unwrap() = Some((3, fault.clone()));
        let tools = Arc::new(FakeTools::new());
        let result = run_two_edits(&turn, tools.clone(), |_| {}).await;

        assert_eq!(result, Err(fault.clone()));
        assert_eq!(dispatched(&tools), ["e1"]);
        assert_eq!(outcomes_of(&turn), []);
        assert_eq!(*turn.step_ends.lock().unwrap(), [StepEnd::Failed(fault)]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_record_fault_during_the_grace_ends_the_turn_as_interrupted() {
        let turn = Arc::new(FakeTurn::new(1));
        *turn.record_fault_at.lock().unwrap() = Some((3, Fault::Save("disk full".to_owned())));
        let tools = cancelled_while_running(&turn);
        let result = run_two_edits(&turn, tools, |_| {}).await;

        assert_eq!(result, Err(Fault::Cancelled));
        assert_eq!(outcomes_of(&turn), []);
        assert_eq!(*turn.step_ends.lock().unwrap(), [StepEnd::Interrupted]);
    }

    /// A hook fault records no outcome for the calls left, also when the turn
    /// is cancelled by then and ends as interrupted.
    #[tokio::test]
    async fn an_after_assistant_fault_records_no_outcome() {
        for cancelled in [false, true] {
            let fault = Fault::Read("no view".to_owned());
            let turn = Arc::new(FakeTurn::new(1));
            let tools = Arc::new(FakeTools::new());
            let result = run_two_edits(&turn, tools.clone(), |hooks| {
                let fault = fault.clone();
                let cancel = turn.cancel.clone();
                hooks.after_assistant = Some(Arc::new(move |_pos| {
                    let (fault, cancel) = (fault.clone(), cancel.clone());
                    Box::pin(async move {
                        if cancelled {
                            cancel.cancel();
                        }
                        Err(fault)
                    })
                }));
            })
            .await;

            let (returned, end) = if cancelled {
                (Fault::Cancelled, StepEnd::Interrupted)
            } else {
                (fault.clone(), StepEnd::Failed(fault))
            };
            assert_eq!(result, Err(returned));
            assert_eq!(dispatched(&tools), Vec::<String>::new());
            assert_eq!(outcomes_of(&turn), []);
            assert_eq!(*turn.step_ends.lock().unwrap(), [end]);
        }
    }

    #[tokio::test]
    async fn an_after_outcome_fault_records_nothing_for_later_calls() {
        for cancelled in [false, true] {
            let fault = Fault::Read("no view".to_owned());
            let turn = Arc::new(FakeTurn::new(1));
            let tools = Arc::new(FakeTools::new());
            let result = run_two_edits(&turn, tools.clone(), |hooks| {
                let fault = fault.clone();
                let cancel = turn.cancel.clone();
                hooks.after_outcome = Some(Arc::new(move |_call, _record| {
                    let (fault, cancel) = (fault.clone(), cancel.clone());
                    Box::pin(async move {
                        if cancelled {
                            cancel.cancel();
                        }
                        Err(fault)
                    })
                }));
            })
            .await;

            let (returned, end) = if cancelled {
                (Fault::Cancelled, StepEnd::Interrupted)
            } else {
                (fault.clone(), StepEnd::Failed(fault))
            };
            assert_eq!(result, Err(returned));
            assert_eq!(dispatched(&tools), ["e1"]);
            assert_eq!(
                outcomes_of(&turn),
                [outcome("e1", Status::Succeeded, "ran edit")]
            );
            assert_eq!(*turn.step_ends.lock().unwrap(), [end]);
        }
    }

    struct BlockingModel {
        entered: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    }

    impl Model for BlockingModel {
        fn attempt(
            &self,
            _req: Arc<Request>,
            _cancel: CancelToken,
            _emit: Arc<dyn Fn(Preview) + Send + Sync>,
        ) -> Pending<'_, Result<Reply, ModelError>> {
            let held = self.entered.lock().unwrap().take();
            if let Some(entered) = held {
                let _ = entered.send(());
            }
            Box::pin(async move { std::future::pending().await })
        }
    }

    #[tokio::test]
    async fn cancel_during_model_attempt_ends_interrupted_without_dispatch() {
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let model = Arc::new(BlockingModel {
            entered: Mutex::new(Some(entered_tx)),
        });
        let tools = Arc::new(FakeTools::new());
        let prepare = Arc::new(FakePrepare::new());
        let turn = Arc::new(FakeTurn::new(1));
        let handle = tokio::spawn({
            let turn: Arc<dyn ActiveTurn> = turn.clone();
            let model: Arc<dyn Model> = model;
            let tools: Arc<dyn Tools> = tools.clone();
            async move { run_with(turn, 1, model, tools, LoopHooks::new(prepare)).await }
        });
        tokio::time::timeout(Duration::from_secs(5), entered_rx)
            .await
            .expect("model never entered")
            .expect("entered channel closed");
        turn.cancel.cancel();
        let result = tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("loop never finished")
            .expect("loop task panicked");

        assert_eq!(result, Err(Fault::Cancelled));
        assert!(entries_of(&turn).is_empty());
        assert!(tools.calls.lock().unwrap().is_empty());
        assert_eq!(*turn.step_ends.lock().unwrap(), vec![StepEnd::Interrupted]);
    }

    /// A stop that lands while an attempt is failing must not cost a second
    /// provider request.
    #[tokio::test]
    async fn cancel_during_a_failing_attempt_prevents_the_retry() {
        struct CancelledMidAttempt {
            cancel: CancelToken,
            attempts: AtomicUsize,
        }
        impl Model for CancelledMidAttempt {
            fn attempt(
                &self,
                _req: Arc<Request>,
                _cancel: CancelToken,
                _emit: Arc<dyn Fn(Preview) + Send + Sync>,
            ) -> Pending<'_, Result<Reply, ModelError>> {
                self.attempts.fetch_add(1, Ordering::SeqCst);
                self.cancel.cancel();
                Box::pin(async { Err(Stop::Transient.into()) })
            }
        }
        let turn = Arc::new(FakeTurn::new(1));
        // As the real session answers: active, then stopping.
        *turn.check_active_plan.lock().unwrap() = VecDeque::from([Ok(()), Err(Fault::Cancelled)]);
        let model = Arc::new(CancelledMidAttempt {
            cancel: turn.cancel.clone(),
            attempts: AtomicUsize::new(0),
        });
        let result = run(
            turn.clone(),
            1,
            model.clone(),
            Arc::new(FakeTools::new()),
            Arc::new(FakePrepare::new()),
        )
        .await;

        assert_eq!(result, Err(Fault::Cancelled));
        assert_eq!(model.attempts.load(Ordering::SeqCst), 1);
        assert!(entries_of(&turn).is_empty());
        assert_eq!(*turn.step_ends.lock().unwrap(), vec![StepEnd::Interrupted]);
    }

    struct InstantStore {
        next: Mutex<Pos>,
    }

    impl Store for InstantStore {
        fn append(&self, record: Record) -> Pending<'_, ResultOf<Pos>> {
            let mut next = self.next.lock().unwrap();
            let pos = *next;
            *next += 1;
            let _ = record;
            Box::pin(async move { Ok(pos) })
        }
    }

    #[tokio::test]
    async fn real_session_runs_queued_followup_as_next_turn() {
        let observe: Observe = Arc::new(|_turn, _event| {});
        let session = Arc::new(start_session(
            Arc::new(InstantStore {
                next: Mutex::new(1),
            }),
            observe,
        ));
        let (turn_id, through, handle) = session.submit("first".into()).await.unwrap();
        assert_eq!(turn_id, 1);

        // Queue the follow-up from inside turn 1 (after its assistant
        // reply is accepted), once only.
        let queued = Arc::new(AtomicUsize::new(0));
        let mut hooks = LoopHooks::new(Arc::new(FakePrepare::new()));
        hooks.after_assistant = Some({
            let session = Arc::clone(&session);
            let queued = Arc::clone(&queued);
            Arc::new(move |_pos| {
                let session = Arc::clone(&session);
                let queued = Arc::clone(&queued);
                Box::pin(async move {
                    if queued.swap(1, Ordering::SeqCst) == 0 {
                        session.follow_up("later".into()).await?;
                    }
                    Ok(())
                })
            })
        });
        let model1 = Arc::new(FakeModel::new(vec![ModelStep::Reply {
            previews: Vec::new(),
            reply: reply("done", Vec::new()),
        }]));
        let tools = Arc::new(FakeTools::new());
        assert_eq!(
            run_with(handle, through, model1, tools.clone(), hooks).await,
            Ok(())
        );

        // Minimal 3D-style handoff: take the ready next turn and run it.
        let pending = tokio::time::timeout(Duration::from_secs(5), session.take_next_turn())
            .await
            .expect("take_next_turn timed out")
            .unwrap()
            .expect("follow-up turn ready");
        assert_eq!(pending.turn, 2);
        assert_eq!(pending.through, 3);
        let model2 = Arc::new(FakeModel::new(vec![ModelStep::Reply {
            previews: Vec::new(),
            reply: reply("done later", Vec::new()),
        }]));
        assert_eq!(
            run_with(
                pending.handle,
                pending.through,
                model2,
                tools,
                LoopHooks::new(Arc::new(FakePrepare::new())),
            )
            .await,
            Ok(())
        );
        session.wait_confirmed(4).await.unwrap();
        let history = session
            .view(4)
            .read(1, 4)
            .await
            .unwrap()
            .into_iter()
            .map(|record| record.entry)
            .collect::<Vec<_>>();
        assert_eq!(
            history,
            vec![
                Entry::User("first".into()),
                Entry::Assistant(reply("done", Vec::new())),
                Entry::User("later".into()),
                Entry::Assistant(reply("done later", Vec::new())),
            ]
        );
        let session = match Arc::try_unwrap(session) {
            Ok(session) => session,
            Err(_) => panic!("session still shared"),
        };
        assert_eq!(session.shutdown().await, Ok(()));
    }

    /// First call settles immediately with its real outcome; the
    /// second signals entry and then never settles, ignoring its
    /// cancel token. Any later call records dispatch and succeeds,
    /// so a test can prove it was never reached.
    struct SecondEditNeverSettlesTools {
        entered_second: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
        dispatched: Mutex<Vec<String>>,
    }

    impl Tools for SecondEditNeverSettlesTools {
        fn definitions(&self) -> Vec<Definition> {
            Vec::new()
        }

        fn run(&self, call: Call) -> Pending<'_, Outcome> {
            self.run_ctx(
                call,
                ToolContext {
                    scope: crate::contracts::ToolScope::OutsideCodeMode,
                    call_id: String::new(),
                    generation: 0,
                    cancel: CancelToken::new(),
                    parent: None,
                    report: None,
                },
            )
        }

        fn run_ctx(&self, call: Call, _ctx: ToolContext) -> Pending<'_, Outcome> {
            self.dispatched.lock().unwrap().push(call.id.clone());
            if call.id == "e2" {
                let held = self.entered_second.lock().unwrap().take();
                if let Some(entered) = held {
                    let _ = entered.send(());
                }
                Box::pin(async move { std::future::pending::<Outcome>().await })
            } else {
                let outcome = Outcome {
                    children: Vec::new(),
                    images: Vec::new(),
                    id: call.id.clone(),
                    status: Status::Succeeded,
                    content: format!("ran {}", call.name),
                };
                Box::pin(async move { outcome })
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn cancel_during_second_edit_keeps_first_and_unresolved_second() {
        let edits = vec![call("e1", "edit"), call("e2", "edit"), call("e3", "edit")];
        let model = Arc::new(FakeModel::new(vec![ModelStep::Reply {
            previews: Vec::new(),
            reply: reply("editing", edits.clone()),
        }]));
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let tools = Arc::new(SecondEditNeverSettlesTools {
            entered_second: Mutex::new(Some(entered_tx)),
            dispatched: Mutex::new(Vec::new()),
        });
        let turn = Arc::new(FakeTurn::new(1));
        let prepare = Arc::new(FakePrepare::new());
        let handle = tokio::spawn({
            let turn: Arc<dyn ActiveTurn> = turn.clone();
            let model: Arc<dyn Model> = model.clone();
            let tools: Arc<dyn Tools> = tools.clone();
            async move { run_with(turn, 1, model, tools, LoopHooks::new(prepare)).await }
        });
        // e2 is in flight: e1 has already settled and been recorded.
        entered_rx.await.expect("second edit never entered");
        assert_eq!(
            entries_of(&turn),
            vec![
                Entry::Assistant(reply("editing", edits.clone())),
                Entry::Tool(outcome("e1", Status::Succeeded, "ran edit")),
            ]
        );
        turn.cancel.cancel();
        let result = handle.await.expect("loop task panicked");

        assert_eq!(result, Err(Fault::Cancelled));
        // Exactly one outcome per call: e1 keeps its real success,
        // e2 (in flight at cancel, grace expired under paused
        // time) is Unresolved — never claimed rolled back — and
        // e3 was never dispatched.
        assert_eq!(
            entries_of(&turn),
            vec![
                Entry::Assistant(reply("editing", edits)),
                Entry::Tool(outcome("e1", Status::Succeeded, "ran edit")),
                Entry::Tool(outcome(
                    "e2",
                    Status::Unresolved,
                    "outcome unknown: cancellation grace expired before the tool settled; the operation may have taken effect"
                )),
                Entry::Tool(outcome(
                    "e3",
                    Status::Cancelled,
                    "cancelled before dispatch: the tool did not run"
                )),
            ]
        );
        assert_eq!(
            *tools.dispatched.lock().unwrap(),
            vec!["e1".to_owned(), "e2".to_owned()]
        );
        assert_eq!(model.requests.lock().unwrap().len(), 1);
        assert_eq!(*turn.step_ends.lock().unwrap(), vec![StepEnd::Interrupted]);
    }

    /// Returns once nothing more can happen: the clock is paused, so it moves
    /// only when every task waits.
    async fn settle() {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }

    fn dispatched(tools: &FakeTools) -> Vec<String> {
        let calls = tools.calls.lock().unwrap();
        calls.iter().map(|call| call.id.clone()).collect()
    }

    struct HeldReply {
        session: Session,
        turn_id: crate::contracts::TurnId,
        events: tokio::sync::mpsc::UnboundedReceiver<crate::contracts::Event>,
        store: tokio::sync::mpsc::UnboundedReceiver<AppendRequest>,
        /// The save of the reply, not yet answered.
        save: AppendRequest,
        tools: Arc<FakeTools>,
        running: tokio::task::JoinHandle<ResultOf<()>>,
    }

    /// A turn whose model made two calls, with the save of that reply held.
    async fn hold_reply_save() -> HeldReply {
        let (store, mut store_rx) = controlled_store();
        let (event_tx, events) = tokio::sync::mpsc::unbounded_channel();
        let observe: Observe = Arc::new(move |_turn, event| {
            let _ = event_tx.send(event);
        });
        let session = start_session(store, observe);
        let (turn_id, through, handle) = session.submit("edit both".into()).await.unwrap();
        let prompt = next_append(&mut store_rx).await;
        prompt.reply.send(Ok(1)).unwrap();

        let model = Arc::new(FakeModel::new(vec![
            ModelStep::Reply {
                previews: Vec::new(),
                reply: reply("editing", vec![call("e1", "edit"), call("e2", "edit")]),
            },
            ModelStep::Reply {
                previews: Vec::new(),
                reply: reply("done", Vec::new()),
            },
        ]));
        let tools = Arc::new(FakeTools::new());
        let running = tokio::spawn(run(
            handle,
            through,
            model,
            tools.clone(),
            Arc::new(FakePrepare::new()),
        ));
        let save = next_append(&mut store_rx).await;
        assert!(matches!(save.record.entry, Entry::Assistant(_)));
        settle().await;
        HeldReply {
            session,
            turn_id,
            events,
            store: store_rx,
            save,
            tools,
            running,
        }
    }

    async fn confirm(store: &mut tokio::sync::mpsc::UnboundedReceiver<AppendRequest>, pos: Pos) {
        let request = next_append(store).await;
        assert_eq!(request.record.pos, pos);
        request.reply.send(Ok(pos)).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn no_call_runs_before_its_reply_is_saved() {
        let mut held = hold_reply_save().await;
        assert_eq!(dispatched(&held.tools), Vec::<String>::new());

        held.save.reply.send(Ok(2)).unwrap();
        settle().await;
        // Both ran while the first result is unsaved: only the reply is
        // waited for.
        assert_eq!(dispatched(&held.tools), ["e1", "e2"]);

        for pos in 3..=5 {
            confirm(&mut held.store, pos).await;
        }
        assert_eq!(held.running.await.unwrap(), Ok(()));
        assert_eq!(dispatched(&held.tools), ["e1", "e2"]);
    }

    #[tokio::test(start_paused = true)]
    async fn cancelling_while_the_reply_is_being_saved_runs_no_call() {
        let mut held = hold_reply_save().await;
        assert_eq!(dispatched(&held.tools), Vec::<String>::new());
        held.session.cancel(held.turn_id).await.unwrap();
        settle().await;

        // Both outcomes are recorded at once, while the save is still held.
        let records = held.session.view(4).read(3, 4).await.unwrap();
        let skipped = |id: &str| {
            Entry::Tool(outcome(
                id,
                Status::Cancelled,
                "cancelled before dispatch: the tool did not run",
            ))
        };
        let entries: Vec<_> = records.into_iter().map(|record| record.entry).collect();
        assert_eq!(entries, [skipped("e1"), skipped("e2")]);
        assert!(!held.running.is_finished(), "ended before saving did");

        held.save.reply.send(Ok(2)).unwrap();
        confirm(&mut held.store, 3).await;
        confirm(&mut held.store, 4).await;
        assert_eq!(held.running.await.unwrap(), Err(Fault::Cancelled));
        assert_eq!(dispatched(&held.tools), Vec::<String>::new());
        let mut last = None;
        while let Ok(event) = held.events.try_recv() {
            last = Some(event);
        }
        assert_eq!(last, Some(crate::contracts::Event::Interrupted(4)));
    }

    #[tokio::test(start_paused = true)]
    async fn a_reply_that_cannot_be_saved_runs_no_call() {
        let held = hold_reply_save().await;
        let fault = Fault::Save("disk full".into());
        held.save.reply.send(Err(fault.clone())).unwrap();
        // The failure also cancels the turn. It is still reported as itself.
        assert_eq!(held.running.await.unwrap(), Err(fault));
        assert_eq!(dispatched(&held.tools), Vec::<String>::new());
    }

    #[tokio::test(start_paused = true)]
    async fn closing_the_session_while_the_reply_is_being_saved_runs_no_call() {
        let held = hold_reply_save().await;
        assert_eq!(dispatched(&held.tools), Vec::<String>::new());
        let closing = tokio::spawn(held.session.shutdown());
        settle().await;
        held.save.reply.send(Ok(2)).unwrap();
        assert_eq!(closing.await.unwrap(), Ok(()));
        assert_eq!(held.running.await.unwrap(), Err(Fault::StaleTurn));
        assert_eq!(dispatched(&held.tools), Vec::<String>::new());
    }

    /// First build signals entry and holds until released; later
    /// builds return immediately.
    struct GatedPrepare {
        entered: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
        release: Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
    }

    impl Prepare for GatedPrepare {
        fn build<'a>(
            &'a self,
            _view: Arc<dyn HistoryView>,
            _through: Pos,
            tools: Vec<Definition>,
        ) -> Pending<'a, ResultOf<Request>> {
            let held = self.entered.lock().unwrap().take();
            if let Some(entered) = held {
                let _ = entered.send(());
            }
            let release = self.release.lock().unwrap().take();
            Box::pin(async move {
                if let Some(release) = release {
                    let _ = release.await;
                }
                Ok(Request {
                    web_search: false,
                    effort: Default::default(),
                    model: "scripted".to_owned(),
                    connection: "scripted".to_owned(),
                    input: Vec::new(),
                    tools,
                })
            })
        }
    }

    #[tokio::test]
    async fn steering_during_held_preparation_queued_until_next_boundary_once() {
        let observe: Observe = Arc::new(|_turn, _event| {});
        let session = Arc::new(start_session(
            Arc::new(InstantStore {
                next: Mutex::new(1),
            }),
            observe,
        ));
        let (turn_id, through, handle) = session.submit("first".into()).await.unwrap();
        assert_eq!(turn_id, 1);

        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        let prepare = Arc::new(GatedPrepare {
            entered: Mutex::new(Some(entered_tx)),
            release: Mutex::new(Some(release_rx)),
        });
        let edits = vec![call("e1", "edit")];
        let model = Arc::new(FakeModel::new(vec![
            ModelStep::Reply {
                previews: Vec::new(),
                reply: reply("editing", edits.clone()),
            },
            ModelStep::Reply {
                previews: Vec::new(),
                reply: reply("done", Vec::new()),
            },
        ]));
        let tools = Arc::new(FakeTools::new());
        let running = tokio::spawn({
            let model: Arc<dyn Model> = model.clone();
            let tools: Arc<dyn Tools> = tools.clone();
            async move { run_with(handle, through, model, tools, LoopHooks::new(prepare)).await }
        });
        // Preparation for the first attempt is held.
        tokio::time::timeout(Duration::from_secs(5), entered_rx)
            .await
            .expect("preparation never entered")
            .expect("entered channel closed");

        // Steering lands while preparation is held: queued for the
        // active turn, visible as pending input, but not recorded.
        assert!(matches!(
            session.steer(turn_id, "steer now".into()).await,
            Ok(crate::contracts::ControlReply::Queued(1))
        ));
        let snapshot = session.attach().await.unwrap().snapshot;
        assert_eq!(snapshot.turn, Some(turn_id));
        assert_eq!(snapshot.phase, Phase::Preparing);
        assert_eq!(
            snapshot.pending_input,
            vec![crate::contracts::PendingInput {
                id: 1,
                kind: crate::contracts::PendingKind::Steering,
                text: "steer now".to_string(),
                chips: Vec::new(),
            }]
        );
        let held_history = session
            .view(1)
            .read(1, 1)
            .await
            .unwrap()
            .into_iter()
            .map(|record| record.entry)
            .collect::<Vec<_>>();
        assert_eq!(held_history, vec![Entry::User("first".into())]);

        release_tx.send(()).unwrap();
        let result = tokio::time::timeout(Duration::from_secs(5), running)
            .await
            .expect("loop never finished")
            .expect("loop task panicked");
        assert_eq!(result, Ok(()));

        // Delivered exactly once at the following (Tools) boundary:
        // after the assistant reply and its tool outcome, before
        // the next attempt's answer.
        session.wait_confirmed(5).await.unwrap();
        let history = session
            .view(5)
            .read(1, 5)
            .await
            .unwrap()
            .into_iter()
            .map(|record| record.entry)
            .collect::<Vec<_>>();
        assert_eq!(
            history,
            vec![
                Entry::User("first".into()),
                Entry::Assistant(reply("editing", edits)),
                Entry::Tool(outcome("e1", Status::Succeeded, "ran edit")),
                Entry::User("steer now".into()),
                Entry::Assistant(reply("done", Vec::new())),
            ]
        );
        let snapshot = session.attach().await.unwrap().snapshot;
        assert!(snapshot.pending_input.is_empty());
        assert_eq!(model.requests.lock().unwrap().len(), 2);
        assert_eq!(tools.calls.lock().unwrap().len(), 1);

        let session = match Arc::try_unwrap(session) {
            Ok(session) => session,
            Err(_) => panic!("session still shared"),
        };
        assert_eq!(session.shutdown().await, Ok(()));
    }

    /// Drops every "#". `push` is slow enough for text to queue behind it.
    struct HashFilter {
        opened: AtomicUsize,
        pushes: Arc<Mutex<Vec<String>>>,
        fail_on: Option<&'static str>,
    }

    struct HashStream {
        pushes: Arc<Mutex<Vec<String>>>,
        fail_on: Option<&'static str>,
    }

    impl HashFilter {
        fn new(fail_on: Option<&'static str>) -> Arc<HashFilter> {
            Arc::new(HashFilter {
                opened: AtomicUsize::new(0),
                pushes: Arc::default(),
                fail_on,
            })
        }
    }

    impl ReplyFilter for HashFilter {
        fn open(&self) -> Box<dyn ReplyStream> {
            self.opened.fetch_add(1, Ordering::SeqCst);
            Box::new(HashStream {
                pushes: Arc::clone(&self.pushes),
                fail_on: self.fail_on,
            })
        }
    }

    impl ReplyStream for HashStream {
        fn push<'a>(&'a mut self, delta: &'a str) -> Pending<'a, ResultOf<String>> {
            Box::pin(async move {
                tokio::task::yield_now().await;
                self.pushes.lock().unwrap().push(delta.to_string());
                if self.fail_on.is_some_and(|text| delta.contains(text)) {
                    return Err(Fault::Invalid("filter broke".into()));
                }
                Ok(delta.replace('#', ""))
            })
        }

        fn finish(&mut self) -> Pending<'_, ResultOf<String>> {
            Box::pin(async { Ok("!".to_string()) })
        }
    }

    async fn run_filtered(steps: Vec<ModelStep>, filter: &Arc<HashFilter>) -> Arc<FakeTurn> {
        let turn = Arc::new(FakeTurn::new(1));
        let mut hooks = LoopHooks::new(Arc::new(FakePrepare::new()));
        hooks.reply_filter = Some(filter.clone() as Arc<dyn ReplyFilter>);
        run_with(
            turn.clone(),
            1,
            Arc::new(FakeModel::new(steps)),
            Arc::new(FakeTools::new()),
            hooks,
        )
        .await
        .unwrap();
        turn
    }

    fn text(value: &str) -> Preview {
        Preview::Text(value.to_owned())
    }

    fn recorded_text(turn: &FakeTurn) -> String {
        match &turn.entries.lock().unwrap()[0].1 {
            Entry::Assistant(reply) => reply.text.clone(),
            other => panic!("expected a reply, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn reply_filter_merges_queued_text_and_keeps_other_previews_in_order() {
        let filter = HashFilter::new(None);
        let turn = run_filtered(
            vec![ModelStep::Reply {
                previews: vec![
                    text("a"),
                    text("a#b"),
                    Preview::Thinking("#plan".into()),
                    Preview::Tool(ToolPreview::new("read", "")),
                    text("a#b#c"),
                ],
                reply: Reply {
                    thinking: "#plan finished".into(),
                    ..reply("a#b#c#d", vec![])
                },
            }],
            &filter,
        )
        .await;
        assert_eq!(
            *turn.progress.lock().unwrap(),
            vec![
                text("ab"),
                Preview::Thinking("#plan".into()),
                Preview::Tool(ToolPreview::new("read", "")),
                text("abc")
            ]
        );
        assert_eq!(*filter.pushes.lock().unwrap(), ["a#b", "#c", "#d"]);
        assert_eq!(recorded_text(&turn), "abcd!");
        let entries = turn.entries.lock().unwrap();
        let Entry::Assistant(reply) = &entries[0].1 else {
            panic!("expected a reply")
        };
        assert_eq!(reply.thinking, "#plan finished");
    }

    #[tokio::test]
    async fn failed_reply_filter_keeps_the_original_text() {
        let filter = HashFilter::new(Some("c"));
        let turn = run_filtered(
            vec![ModelStep::Reply {
                previews: vec![
                    text("a#b"),
                    Preview::Tool(ToolPreview::new("read", "")),
                    text("a#bc"),
                ],
                reply: reply("a#bc#", vec![]),
            }],
            &filter,
        )
        .await;
        assert_eq!(turn.progress.lock().unwrap().last(), Some(&text("a#bc")));
        assert_eq!(recorded_text(&turn), "a#bc#");
    }

    #[tokio::test]
    async fn each_attempt_gets_a_fresh_reply_filter() {
        let filter = HashFilter::new(None);
        let turn = run_filtered(
            vec![
                ModelStep::Stop {
                    previews: vec![text("lost#")],
                    stop: Stop::Transient,
                },
                ModelStep::Reply {
                    previews: vec![],
                    reply: reply("kept#", vec![]),
                },
            ],
            &filter,
        )
        .await;
        assert_eq!(filter.opened.load(Ordering::SeqCst), 2);
        assert_eq!(recorded_text(&turn), "kept!");
    }
}
