# Phase 1 · Shared Rust interfaces

**Proposed implementation · 2026-12-21** · [Worker assignments](first-turn.md) · [Session example](../design/session-runtime-and-agent-loop.md#one-prompt-three-steps)

Astra 6.3 gives DeepSeek V4.1 Flash 1214 high worker 1A these types to implement in `src/contracts.rs`. This is the minimum surface for the first offline turn. Keep provider-specific types, Luau handles and terminal state in their adapters as they arrive. The orchestrator reviews any changes to these signatures before parallel work starts.

## Data that crosses modules

Use one-based history positions and retain the model’s original call IDs. The string fields for schema and arguments hold JSON. Parse and validate them in the tool dispatcher. Derive `Clone`, `Debug` and `PartialEq` on the data types for fixture comparisons. Exclude `Services` and callback handles from these derives.

```rust
use std::{future::Future, pin::Pin, sync::Arc};

pub type Pos = u64;
pub type TurnId = u64;
pub type Pending<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
pub type ResultOf<T> = Result<T, Fault>;

pub enum Fault { Busy, StaleTurn, Read(String), Save(String), Model(Stop), Budget }
pub enum Stop { Transient, Failed, Truncated, ContextOverflow, Cancelled }
pub struct Definition { pub name: String, pub schema: String }
pub struct Call { pub id: String, pub name: String, pub args: String }
pub struct Reply { pub text: String, pub calls: Vec<Call> }
pub enum Status { Succeeded, Rejected, Failed, Cancelled, Unresolved }
pub struct Outcome { pub id: String, pub status: Status, pub content: String }
pub enum Entry { User(String), Assistant(Reply), Tool(Outcome) }
pub struct Record { pub pos: Pos, pub entry: Entry }
pub enum Item { History(Pos, Pos), New(Message) }
pub enum Message { Instruction(String), Conversation(Entry) }
pub struct Request {
    pub model: String, pub connection: String,
    pub input: Vec<Message>, pub tools: Vec<Definition>,
}
pub struct Limits { pub window: usize, pub reserve: usize, pub framing: usize }
pub enum Preview { Text(String), Tool(String) }
pub enum StepEnd { Tools, Answer, Failed(Fault) }
pub enum Next { Continue(Pos), Closed }
```

`Item::History(first, last)` is inclusive. A single entry uses equal positions. The manager can use `New` for constructed content without persisting it. Supply guidance as `Message::Instruction`. The first test uses one fixed instruction and counts builder invocations.

## Operations

`Pending` lets workers inject trait objects and pause a test at an exact point. The turn handle is bound to one ID. Its implementation sends commands to the session task. The store instance is bound to the same session.

```rust
pub trait Model: Send + Sync {
    fn attempt(&self, req: Arc<Request>, emit: Arc<dyn Fn(Preview) + Send + Sync>)
        -> Pending<'_, Result<Reply, Stop>>;
}
pub trait Store: Send + Sync {
    fn append(&self, record: Record) -> Pending<'_, ResultOf<Pos>>;
}
pub trait HistoryView: Send + Sync {
    fn read(&self, first: Pos, last: Pos) -> Pending<'_, ResultOf<Vec<Record>>>;
}
pub trait ActiveTurn: Send + Sync {
    fn view(&self, through: Pos) -> Arc<dyn HistoryView>;
    fn record(&self, entry: Entry) -> Pending<'_, ResultOf<Pos>>;
    fn end_step(&self, reason: StepEnd) -> Pending<'_, ResultOf<Next>>;
    fn progress(&self, preview: Preview);
    fn retrying(&self);
    fn check_active(&self) -> Pending<'_, ResultOf<()>>;
}
pub trait Tools: Send + Sync {
    fn definitions(&self) -> Vec<Definition>;
    fn run(&self, call: Call) -> Pending<'_, Outcome>;
}
pub trait Prepare: Send + Sync {
    fn build<'a>(&'a self, view: Arc<dyn HistoryView>, through: Pos, tools: Vec<Definition>)
        -> Pending<'a, ResultOf<Request>>;
}
```

For phase 1 the session retains accepted records for reads. Only the store worker awaits `append`. Phase 2 adds persistent range reads and merges pending records under the same bound. The session exposes a read-only view restricted to `through` to the manager. Never hand a manager the active turn’s mutation methods.

## Module entry points

The setup worker publishes these declarations and shared fields. Each module owner supplies its body. Use `Arc<dyn Trait>` for the injected services. Keep the observer channel out of model input.

```rust
pub struct Services {
    pub model: Arc<dyn Model>, pub store: Arc<dyn Store>,
    pub tools: Arc<dyn Tools>, pub prepare: Arc<dyn Prepare>,
}
pub enum Event {
    Accepted(Pos), Confirmed(Pos), Preview(Preview), Retrying,
    Completed(Pos), Failed(Fault),
}
pub type Observe = Arc<dyn Fn(TurnId, Event) + Send + Sync>;
```

| Module | Entry point and result |
| --- | --- |
| `session` | `start(store: Arc<dyn Store>, observe: Observe) -> Session` starts the inbox and writer. `Session::submit(&self, text: String)` asynchronously returns `ResultOf<(TurnId, Pos, Arc<dyn ActiveTurn>)>`. `Session::shutdown(self)` awaits both tasks and returns `ResultOf<()>`. |
| `tools` | `NativeTools::new(root: PathBuf) -> NativeTools` implements `Tools` using the supplied directory. |
| `prepare` | `StepBuilder::new(model: String, connection: String, limits: Limits) -> StepBuilder` implements `Prepare`. |
| `agent_loop` | `run(turn: Arc<dyn ActiveTurn>, through: Pos, model: Arc<dyn Model>, tools: Arc<dyn Tools>, prepare: Arc<dyn Prepare>)` asynchronously returns `ResultOf<()>`. |
| `headless` | `run_once(text: String, services: Services, observe: Observe)` asynchronously returns `ResultOf<()>`. Start the session, submit once, run the loop, await closure and join the writer and inbox. |

The session owns terminal events. The observer forwards events into the test’s collector. Keep a one-shot channel for each pending inbox reply. Use `retrying()` to emit `Event::Retrying`. Close the writer queue and drop turn handles before joining tasks. Ensure both success and error paths unblock pending replies.

## How the six records move

1. **Accept.** Inside the inbox, assign the next position and put the record in the readable prefix. Queue it for the single ordered writer. Emit `Accepted` and return the position without waiting on disk.
2. **Prepare.** For the first step `through = 1`. For later steps take the position returned by `Continue`. Call `prepare.build(turn.view(through), through, tools.definitions())` once. Use that tool list to calculate the budget, assemble guidance and build the request. Resolve only the selected ranges through that position. Creating the fixture request needs no provider lookup.
3. **Attempt.** Wrap the prepared request in `Arc`. Deliver previews through `progress`. Retry a transient stop once in the fixture, with the same request and a `Retrying` event. Record a successful assistant reply before dispatching any calls. If acceptance fails, stop. For each call, record exactly one outcome before starting the next.
4. **Continue or close.** Check `check_active()` before each model attempt and tool dispatch. After tools, `end_step(Tools)` returns the newest accepted position. After an answer, hold the reply until confirmation reaches that position. Continue receiving writer acknowledgements while the reply is held. Emit `Completed` exactly once, then return `Closed`.
5. **Fail.** A terminal model stop ends the step with `StepEnd::Failed(Fault::Model(stop))`. For a read or budget error, pass the corresponding fault without calling the model. A rejected or failed tool is an ordinary outcome. On save failure signal the running loop to stop, resolve pending requests with `Fault::Save`, publish failure once and return an error to the headless caller. No later dispatch or successful completion is allowed.
