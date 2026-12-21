use std::sync::Arc;

use crate::contracts::{
    ActiveTurn, Call, Entry, Fault, Feedback, Model, Next, Outcome, Pending, Pos, Prepare, Preview,
    Reply, Request, ResultOf, StepEnd, Stop, Tools,
};

/// Awaited after each tool outcome has been recorded in the session.
/// Listeners observe accepted outcomes only; an error fails the turn
/// before any further dispatch. The call carries the tool name for
/// listener payloads.
pub type OutcomeHook =
    Arc<dyn Fn(Call, Outcome, Pos) -> Pending<'static, ResultOf<()>> + Send + Sync>;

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

/// Optional integration points wired by the headless host. The plain
/// [`run`] entry point uses a hook-free value.
#[derive(Clone)]
pub struct LoopHooks {
    pub prepare: Arc<dyn Prepare>,
    pub after_assistant: Option<AssistantHook>,
    pub after_outcome: Option<OutcomeHook>,
    pub completion_check: Option<CompletionHook>,
}

impl LoopHooks {
    pub fn new(prepare: Arc<dyn Prepare>) -> LoopHooks {
        LoopHooks {
            prepare,
            after_assistant: None,
            after_outcome: None,
            completion_check: None,
        }
    }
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
    let prepare = &hooks.prepare;
    let mut through = through;

    loop {
        let request = match prepare
            .build(turn.view(through), through, tools.definitions())
            .await
        {
            Ok(request) => Arc::new(request),
            Err(fault) => return fail(&turn, fault).await,
        };

        let reply = match attempt(&turn, &model, Arc::clone(&request)).await {
            Ok(reply) => reply,
            Err(fault) => return fail(&turn, fault).await,
        };

        let calls = reply.calls.clone();
        let proposal = reply.text.clone();
        let assistant_pos = match turn.record(Entry::Assistant(reply)).await {
            Ok(pos) => pos,
            Err(fault) => return fail(&turn, fault).await,
        };
        if let Some(hook) = &hooks.after_assistant {
            if let Err(fault) = hook(assistant_pos).await {
                return fail(&turn, fault).await;
            }
        }

        for call in &calls {
            if let Err(fault) = turn.check_active().await {
                return fail(&turn, fault).await;
            }
            let outcome = tools.run(call.clone()).await;
            let recorded = match turn.record(Entry::Tool(outcome.clone())).await {
                Ok(pos) => pos,
                Err(fault) => return fail(&turn, fault).await,
            };
            if let Some(hook) = &hooks.after_outcome {
                if let Err(fault) = hook(call.clone(), outcome, recorded).await {
                    return fail(&turn, fault).await;
                }
            }
        }

        if calls.is_empty() {
            // No cap on completion-requested continuations (ADR 0054):
            // each check decides when to stop asking for another step.
            if let Some(check) = &hooks.completion_check {
                match check(Arc::clone(&turn), assistant_pos, proposal).await {
                    Ok(CompletionCheck::Feedback(items)) if !items.is_empty() => {
                        match turn.end_step(StepEnd::Workflow(items)).await {
                            Ok(Next::Continue(next)) => {
                                through = next;
                                continue;
                            }
                            Ok(Next::Closed) => return Ok(()),
                            Err(fault) => return Err(fault),
                        }
                    }
                    Ok(_) => {}
                    Err(fault) => return fail(&turn, fault).await,
                }
            }
        }

        let reason = if calls.is_empty() {
            StepEnd::Answer
        } else {
            StepEnd::Tools
        };

        match turn.end_step(reason).await {
            Ok(Next::Continue(next)) => through = next,
            Ok(Next::Closed) => return Ok(()),
            Err(fault) => return Err(fault),
        }
    }
}

async fn attempt(
    turn: &Arc<dyn ActiveTurn>,
    model: &Arc<dyn Model>,
    request: Arc<Request>,
) -> ResultOf<Reply> {
    let mut retried = false;

    loop {
        turn.check_active().await?;

        let progress_turn = Arc::clone(turn);
        let emit: Arc<dyn Fn(Preview) + Send + Sync> =
            Arc::new(move |preview| progress_turn.progress(preview));

        match model.attempt(Arc::clone(&request), emit).await {
            Ok(reply) => return Ok(reply),
            Err(Stop::Transient) if !retried => {
                retried = true;
                turn.retrying();
            }
            Err(stop) => return Err(Fault::Model(stop)),
        }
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
    use std::collections::VecDeque;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::contracts::{Call, Definition, HistoryView, Outcome, Pending, Record, Status};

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
        entries: Mutex<Vec<(Pos, Entry)>>,
        progress: Mutex<Vec<Preview>>,
        retrying: AtomicUsize,
        step_ends: Mutex<Vec<StepEnd>>,
        views: Mutex<Vec<Pos>>,
    }

    impl FakeTurn {
        fn new(through: Pos) -> Self {
            Self {
                next_pos: Mutex::new(through + 1),
                check_active_calls: AtomicUsize::new(0),
                check_active_plan: Mutex::new(VecDeque::new()),
                record_plan: Mutex::new(VecDeque::new()),
                entries: Mutex::new(Vec::new()),
                progress: Mutex::new(Vec::new()),
                retrying: AtomicUsize::new(0),
                step_ends: Mutex::new(Vec::new()),
                views: Mutex::new(Vec::new()),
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

        fn record(&self, entry: Entry) -> Pending<'_, ResultOf<Pos>> {
            let failure = self.record_plan.lock().unwrap().pop_front();
            let result = if let Some(fault) = failure {
                Err(fault)
            } else {
                let mut next = self.next_pos.lock().unwrap();
                let pos = *next;
                *next += 1;
                self.entries.lock().unwrap().push((pos, entry));
                Ok(pos)
            };
            Box::pin(async move { result })
        }

        fn end_step(&self, reason: StepEnd) -> Pending<'_, ResultOf<Next>> {
            self.step_ends.lock().unwrap().push(reason.clone());
            let next = match reason {
                StepEnd::Tools => Ok(Next::Continue(self.last_pos())),
                StepEnd::Answer => Ok(Next::Closed),
                StepEnd::Failed(_) => Ok(Next::Closed),
                StepEnd::Workflow(_) => Ok(Next::Continue(self.last_pos())),
            };
            Box::pin(async move { next })
        }

        fn progress(&self, preview: Preview) {
            self.progress.lock().unwrap().push(preview);
        }

        fn retrying(&self) {
            self.retrying.fetch_add(1, Ordering::SeqCst);
        }

        fn check_active(&self) -> Pending<'_, ResultOf<()>> {
            self.check_active_calls.fetch_add(1, Ordering::SeqCst);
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
            emit: Arc<dyn Fn(Preview) + Send + Sync>,
        ) -> Pending<'_, Result<Reply, Stop>> {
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
                    Err(stop)
                }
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
                        name: "read".to_owned(),
                        schema: "{}".to_owned(),
                    },
                    Definition {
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
            text: text.to_owned(),
            calls,
        }
    }

    fn outcome(id: &str, status: Status, content: &str) -> Outcome {
        Outcome {
            id: id.to_owned(),
            status,
            content: content.to_owned(),
        }
    }

    #[tokio::test]
    async fn retries_after_dropped_preview_with_same_request() {
        let read_call = call("r1", "read");
        let edit_call = call("e1", "edit");
        let model = Arc::new(FakeModel::new(vec![
            ModelStep::Reply {
                previews: vec![Preview::Tool("read preview".to_owned())],
                reply: reply("reading", vec![read_call.clone()]),
            },
            ModelStep::Stop {
                previews: vec![Preview::Tool("edit preview".to_owned())],
                stop: Stop::Transient,
            },
            ModelStep::Reply {
                previews: vec![Preview::Tool("edit preview 2".to_owned())],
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
        assert_eq!(turn.retrying.load(Ordering::SeqCst), 1);
        assert_eq!(
            *turn.progress.lock().unwrap(),
            vec![
                Preview::Tool("read preview".to_owned()),
                Preview::Tool("edit preview".to_owned()),
                Preview::Tool("edit preview 2".to_owned()),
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

            assert_eq!(result, Err(Fault::Model(stop.clone())));
            assert_eq!(model.requests.lock().unwrap().len(), 1);
            assert_eq!(turn.retrying.load(Ordering::SeqCst), 0);
            assert!(tools.calls.lock().unwrap().is_empty());
            assert!(turn.entries.lock().unwrap().is_empty());
            assert_eq!(
                *turn.step_ends.lock().unwrap(),
                vec![StepEnd::Failed(Fault::Model(stop))]
            );
            assert_eq!(
                *turn.progress.lock().unwrap(),
                vec![Preview::Text("partial".to_owned())]
            );
        }
    }

    #[tokio::test]
    async fn exhausted_transient_retry_ends_step_and_propagates() {
        let model = Arc::new(FakeModel::new(vec![
            ModelStep::Stop {
                previews: vec![Preview::Text("first".to_owned())],
                stop: Stop::Transient,
            },
            ModelStep::Stop {
                previews: vec![Preview::Text("second".to_owned())],
                stop: Stop::Transient,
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

        assert_eq!(result, Err(Fault::Model(Stop::Transient)));
        assert_eq!(model.requests.lock().unwrap().len(), 2);
        {
            let requests = model.requests.lock().unwrap();
            assert!(Arc::ptr_eq(&requests[0], &requests[1]));
        }
        assert_eq!(prepare.calls.lock().unwrap().len(), 1);
        assert_eq!(turn.retrying.load(Ordering::SeqCst), 1);
        assert_eq!(turn.check_active_calls.load(Ordering::SeqCst), 2);
        assert!(tools.calls.lock().unwrap().is_empty());
        assert!(turn.entries.lock().unwrap().is_empty());
        assert_eq!(
            *turn.step_ends.lock().unwrap(),
            vec![StepEnd::Failed(Fault::Model(Stop::Transient))]
        );
        assert_eq!(
            *turn.progress.lock().unwrap(),
            vec![
                Preview::Text("first".to_owned()),
                Preview::Text("second".to_owned()),
            ]
        );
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
}
