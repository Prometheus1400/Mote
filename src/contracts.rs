use std::{future::Future, pin::Pin, sync::Arc};

pub type Pos = u64;
pub type TurnId = u64;
pub type Pending<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
pub type ResultOf<T> = Result<T, Fault>;

#[derive(Clone, Debug, PartialEq)]
pub enum Fault {
    Busy,
    StaleTurn,
    Read(String),
    Save(String),
    Model(Stop),
    Budget,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Stop {
    Transient,
    Failed,
    Truncated,
    ContextOverflow,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Definition {
    pub name: String,
    pub schema: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    pub id: String,
    pub name: String,
    pub args: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reply {
    pub text: String,
    pub calls: Vec<Call>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Succeeded,
    Rejected,
    Failed,
    Cancelled,
    Unresolved,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    pub id: String,
    pub status: Status,
    pub content: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    User(String),
    Assistant(Reply),
    Tool(Outcome),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub pos: Pos,
    pub entry: Entry,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    History(Pos, Pos),
    New(Message),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    Instruction(String),
    Conversation(Entry),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub model: String,
    pub connection: String,
    pub input: Vec<Message>,
    pub tools: Vec<Definition>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Limits {
    pub window: usize,
    pub reserve: usize,
    pub framing: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Preview {
    Text(String),
    Tool(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum StepEnd {
    Tools,
    Answer,
    Failed(Fault),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Next {
    Continue(Pos),
    Closed,
}

pub trait Model: Send + Sync {
    fn attempt(
        &self,
        req: Arc<Request>,
        emit: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, Stop>>;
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
    fn build<'a>(
        &'a self,
        view: Arc<dyn HistoryView>,
        through: Pos,
        tools: Vec<Definition>,
    ) -> Pending<'a, ResultOf<Request>>;
}

pub struct Services {
    pub model: Arc<dyn Model>,
    pub store: Arc<dyn Store>,
    pub tools: Arc<dyn Tools>,
    pub prepare: Arc<dyn Prepare>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Accepted(Pos),
    Confirmed(Pos),
    Preview(Preview),
    Retrying,
    Completed(Pos),
    Failed(Fault),
}

pub type Observe = Arc<dyn Fn(TurnId, Event) + Send + Sync>;
