use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::contracts::{
    Call, Definition, Entry, Fault, HistoryView, Item, Limits, Message, Outcome, Pending, Pos,
    Prepare, Reply, Request, ResultOf, Status,
};

const FIXED_GUIDANCE: &str = "Report file changes.";

pub struct StepBuilder {
    model: String,
    connection: String,
    limits: Limits,
    preparations: AtomicUsize,
}

impl StepBuilder {
    pub fn new(model: String, connection: String, limits: Limits) -> StepBuilder {
        StepBuilder {
            model,
            connection,
            limits,
            preparations: AtomicUsize::new(0),
        }
    }

    pub fn preparations(&self) -> usize {
        self.preparations.load(Ordering::Relaxed)
    }

    fn remaining_budget(&self, tools: &[Definition], estimator: &Estimator) -> ResultOf<usize> {
        let fixed = self
            .limits
            .reserve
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
    ) -> ResultOf<Request> {
        self.preparations.fetch_add(1, Ordering::Relaxed);
        let estimator = Estimator;
        let budget = self.remaining_budget(&tools, &estimator)?;
        let items = manager.select(budget, FIXED_GUIDANCE, &estimator, through)?;
        let input = resolve_items(items, view.as_ref(), budget, &estimator).await?;
        Ok(Request {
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
            let mut manager = LocalManager;
            self.prepare_with(&mut manager, view, through, tools).await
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
                    let message = Message::Conversation(record.entry);
                    push_within_budget(&mut input, message, &mut used, budget, estimator)?;
                }
            }
        }
    }
    Ok(input)
}

fn push_within_budget(
    input: &mut Vec<Message>,
    message: Message,
    used: &mut usize,
    budget: usize,
    estimator: &Estimator,
) -> ResultOf<()> {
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
                name: "read".into(),
                schema: padded(r#"{"path":"string"}"#, 160),
            },
            Definition {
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
            .prepare_with(&mut probe, view.clone(), 1, tools.clone())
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
            name: "write".into(),
            schema: padded(r#"{"path":"string"}"#, 100),
        });
        assert_eq!(Estimator.definitions(&tools), 107);
        let builder = StepBuilder::new("scripted".into(), "scripted".into(), limits(1000, 200, 20));
        let view = StaticView::with(vec![record(1, Entry::User("Fix README".into()))]);
        let mut probe = ProbeManager::default();

        builder
            .prepare_with(&mut probe, view.clone(), 1, tools)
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
            .prepare_with(&mut probe, view(), 1, Vec::new())
            .await
            .unwrap_err();

        assert_eq!(fault, Fault::Budget);
        assert_eq!(probe.budgets, vec![6]);

        let exact = StepBuilder::new("scripted".into(), "scripted".into(), limits(7, 0, 0));
        let mut probe = ProbeManager::default();
        let request = exact
            .prepare_with(&mut probe, view(), 1, Vec::new())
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
    async fn manager_rejects_budget_below_instruction() {
        let builder = StepBuilder::new("scripted".into(), "scripted".into(), limits(4, 0, 0));
        let view = StaticView::with(vec![record(1, Entry::User("hello".into()))]);
        let mut probe = ProbeManager::default();

        let fault = builder
            .prepare_with(&mut probe, view.clone(), 1, Vec::new())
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
                    text: String::new(),
                    calls: vec![call.clone()],
                }),
            ),
            record(
                3,
                Entry::Tool(Outcome {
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
            .prepare_with(&mut probe, view.clone(), 1, fixture_definitions())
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
            .prepare_with(&mut probe, view.clone(), 1, Vec::new())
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
                .prepare_with(&mut ProbeManager::default(), view, 1, fixture_definitions())
                .await
                .unwrap();
            assert_eq!(builder.preparations(), expected);
        }

        let view = StaticView::failing(Fault::Read("boom".into()));
        let _ = builder
            .prepare_with(&mut ProbeManager::default(), view, 1, fixture_definitions())
            .await;
        assert_eq!(builder.preparations(), 3);
    }
}
