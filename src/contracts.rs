use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, mpsc};

pub type Pos = u64;
pub type TurnId = u64;
pub type SessionId = String;
pub type Generation = u64;
pub type Pending<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
pub type ResultOf<T> = Result<T, Fault>;
pub type JsonValue = serde_json::Value;

/// Entry kind recorded for completion-check workflow feedback.
pub const FEEDBACK_KIND: &str = "workflow.feedback";
/// Entry kind recorded for a context-manager summary (owner is the manager).
pub const SUMMARY_KIND: &str = "summary";

#[derive(Clone, Debug, PartialEq)]
pub enum Fault {
    Busy,
    StaleTurn,
    Cancelled,
    Invalid(String),
    Extension { owner: String, message: String },
    Read(String),
    Save(String),
    Model(ModelError),
    Budget,
}

impl Fault {
    pub fn extension(owner: impl Into<String>, message: impl Into<String>) -> Fault {
        Fault::Extension {
            owner: owner.into(),
            message: message.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Stop {
    Transient,
    Failed,
    Truncated,
    ContextOverflow,
    Cancelled,
    /// Provider usage/plan limit (`usage_limit`, quota, ...). Never
    /// retried and never silently rerouted to another connection.
    Limit,
    /// Provider rejected the credential. Never retried.
    AuthDenied,
}

/// Typed model failure: a [`Stop`] classification plus the provider's
/// raw error code and diagnostic detail when one was supplied.
/// Codes/messages are sanitized at construction (safe charset, bounded
/// length, no control characters) so a provider payload can never smuggle
/// secrets or terminal escapes into faults, DTOs, or logs. Equality is
/// structural over every field.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelError {
    pub stop: Stop,
    pub code: Option<String>,
    pub message: Option<String>,
    pub http_status: Option<u16>,
    pub provider: Option<String>,
    pub connection: Option<String>,
}

impl ModelError {
    pub fn new(stop: Stop) -> ModelError {
        ModelError {
            stop,
            code: None,
            message: None,
            http_status: None,
            provider: None,
            connection: None,
        }
    }

    /// Failure with a provider raw code and human message. Both are
    /// sanitized: an unsafe code is dropped, a message has control
    /// characters removed and is truncated.
    pub fn with_code(
        stop: Stop,
        code: impl Into<String>,
        message: impl Into<String>,
    ) -> ModelError {
        ModelError::new(stop)
            .with_raw_code(code)
            .with_message(message)
    }

    pub fn with_raw_code(mut self, code: impl Into<String>) -> ModelError {
        self.code = sanitize_code(&code.into());
        self
    }

    pub fn with_message(mut self, message: impl Into<String>) -> ModelError {
        self.message = sanitize_message(&message.into());
        self
    }

    pub fn with_http_status(mut self, status: u16) -> ModelError {
        self.http_status = Some(status);
        self
    }

    pub fn with_provider(mut self, provider: impl Into<String>) -> ModelError {
        self.provider = sanitize_message(&provider.into());
        self
    }

    pub fn with_connection(mut self, connection: impl Into<String>) -> ModelError {
        self.connection = sanitize_message(&connection.into());
        self
    }

    /// Only [`Stop::Transient`] is retried by the agent loop, exactly once,
    /// with the same immutable request.
    pub fn is_transient(&self) -> bool {
        self.stop == Stop::Transient
    }

    pub fn is_cancelled(&self) -> bool {
        self.stop == Stop::Cancelled
    }
}

impl From<Stop> for ModelError {
    fn from(stop: Stop) -> ModelError {
        ModelError::new(stop)
    }
}

/// Preserve a provider code only when it is short and made of safe
/// characters; anything else is dropped rather than propagated.
fn sanitize_code(code: &str) -> Option<String> {
    let code = code.trim();
    if code.is_empty() || code.len() > 64 {
        return None;
    }
    if code
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        Some(code.to_string())
    } else {
        None
    }
}

fn sanitize_message(message: &str) -> Option<String> {
    let cleaned: String = message.chars().filter(|c| !c.is_control()).collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned.chars().take(200).collect())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Definition {
    pub name: String,
    pub schema: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Call {
    pub id: String,
    pub name: String,
    pub args: String,
}

/// Token accounting reported by the serving provider. Every field is
/// optional: not every provider (or completion) reports every counter.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_tokens: Option<u64>,
}

/// Provider-tagged provenance of a reply: which provider, model and
/// connection actually served it, plus the provider's response id when
/// one was supplied. Never carries credentials.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProviderMetadata {
    pub provider: String,
    pub model: String,
    pub connection: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    pub text: String,
    pub calls: Vec<Call>,
    /// Absent in rows recorded before provider accounting existed;
    /// `#[serde(default)]` keeps old JSONL readable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<ProviderMetadata>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Succeeded,
    Rejected,
    Failed,
    Cancelled,
    Unresolved,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Outcome {
    pub id: String,
    pub status: Status,
    pub content: String,
}

/// An immutable, namespaced entry appended by a named owner (a plugin, the
/// context manager, workflow feedback, ...). Recording it does not imply it
/// is sent to the model; the context manager decides that per request.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExtensionEntry {
    pub owner: String,
    pub kind: String,
    pub payload: JsonValue,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Entry {
    User(String),
    Assistant(Reply),
    Tool(Outcome),
    Extension(ExtensionEntry),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub pos: Pos,
    pub entry: Entry,
}

/// One page of a lazy read: at most `records`, plus the next unread position.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Page {
    pub records: Vec<Record>,
    pub next: Option<Pos>,
}

/// Completion-check feedback contributed for one proposed answer. `source`
/// names the individual check within `owner`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Feedback {
    pub owner: String,
    pub source: String,
    pub text: String,
}

/// A failed plugin callback, attributed to its owner.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CallbackFailure {
    pub owner: String,
    pub source: String,
    pub message: String,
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
    /// Accepted workflow feedback: the session records one extension entry
    /// per feedback item and continues the turn.
    Workflow(Vec<Feedback>),
    Answer,
    Failed(Fault),
    /// The turn was cancelled before its final step began saving.
    /// The session confirms the last accepted position before
    /// publishing the interruption.
    Interrupted,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Next {
    Continue(Pos),
    Closed,
}

// ---------------------------------------------------------------------------
// Luau wire DTOs. These are the exact shapes exchanged across the Rust/Luau
// boundary (via mlua `serde`): tagged by `kind`, snake_case, owned values.
// Core types keep these shapes; adapters convert through these DTOs.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CallData {
    pub id: String,
    pub name: String,
    pub args: String,
}

impl From<&Call> for CallData {
    fn from(call: &Call) -> CallData {
        CallData {
            id: call.id.clone(),
            name: call.name.clone(),
            args: call.args.clone(),
        }
    }
}

impl From<CallData> for Call {
    fn from(data: CallData) -> Call {
        Call {
            id: data.id,
            name: data.name,
            args: data.args,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReplyData {
    pub text: String,
    #[serde(default)]
    pub calls: Vec<CallData>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<ProviderMetadata>,
}

impl From<&Reply> for ReplyData {
    fn from(reply: &Reply) -> ReplyData {
        ReplyData {
            text: reply.text.clone(),
            calls: reply.calls.iter().map(CallData::from).collect(),
            usage: reply.usage.clone(),
            metadata: reply.metadata.clone(),
        }
    }
}

impl From<ReplyData> for Reply {
    fn from(data: ReplyData) -> Reply {
        Reply {
            text: data.text,
            calls: data.calls.into_iter().map(Call::from).collect(),
            usage: data.usage,
            metadata: data.metadata,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OutcomeData {
    pub id: String,
    pub status: Status,
    pub content: String,
}

impl From<&Outcome> for OutcomeData {
    fn from(outcome: &Outcome) -> OutcomeData {
        OutcomeData {
            id: outcome.id.clone(),
            status: outcome.status.clone(),
            content: outcome.content.clone(),
        }
    }
}

impl From<OutcomeData> for Outcome {
    fn from(data: OutcomeData) -> Outcome {
        Outcome {
            id: data.id,
            status: data.status,
            content: data.content,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EntryData {
    User {
        text: String,
    },
    Assistant {
        reply: ReplyData,
    },
    Tool {
        outcome: OutcomeData,
    },
    Extension {
        owner: String,
        #[serde(rename = "entry_kind")]
        kind: String,
        payload: JsonValue,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RecordData {
    pub pos: Pos,
    pub entry: EntryData,
}

impl From<&Record> for RecordData {
    fn from(record: &Record) -> RecordData {
        RecordData {
            pos: record.pos,
            entry: entry_data(&record.entry),
        }
    }
}

impl From<RecordData> for Record {
    fn from(data: RecordData) -> Record {
        Record {
            pos: data.pos,
            entry: entry_from_data(&data.entry),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PageData {
    pub records: Vec<RecordData>,
    #[serde(default)]
    pub next: Option<Pos>,
}

impl From<&Page> for PageData {
    fn from(page: &Page) -> PageData {
        PageData {
            records: page.records.iter().map(RecordData::from).collect(),
            next: page.next,
        }
    }
}

impl From<PageData> for Page {
    fn from(data: PageData) -> Page {
        Page {
            records: data.records.into_iter().map(Record::from).collect(),
            next: data.next,
        }
    }
}

pub fn entry_data(entry: &Entry) -> EntryData {
    match entry {
        Entry::User(text) => EntryData::User { text: text.clone() },
        Entry::Assistant(reply) => EntryData::Assistant {
            reply: ReplyData::from(reply),
        },
        Entry::Tool(outcome) => EntryData::Tool {
            outcome: OutcomeData::from(outcome),
        },
        Entry::Extension(ext) => EntryData::Extension {
            owner: ext.owner.clone(),
            kind: ext.kind.clone(),
            payload: ext.payload.clone(),
        },
    }
}

pub fn entry_from_data(data: &EntryData) -> Entry {
    match data {
        EntryData::User { text } => Entry::User(text.clone()),
        EntryData::Assistant { reply } => Entry::Assistant(reply.clone().into()),
        EntryData::Tool { outcome } => Entry::Tool(outcome.clone().into()),
        EntryData::Extension {
            owner,
            kind,
            payload,
        } => Entry::Extension(ExtensionEntry {
            owner: owner.clone(),
            kind: kind.clone(),
            payload: payload.clone(),
        }),
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MessageData {
    Instruction { text: String },
    Conversation { entry: EntryData },
}

impl From<&Message> for MessageData {
    fn from(message: &Message) -> MessageData {
        match message {
            Message::Instruction(text) => MessageData::Instruction { text: text.clone() },
            Message::Conversation(entry) => MessageData::Conversation {
                entry: entry_data(entry),
            },
        }
    }
}

impl From<MessageData> for Message {
    fn from(data: MessageData) -> Message {
        match data {
            MessageData::Instruction { text } => Message::Instruction(text),
            MessageData::Conversation { entry } => Message::Conversation(entry_from_data(&entry)),
        }
    }
}

/// A context manager's selection: a history reference resolved by Rust
/// against the same boundary (preserving call IDs), or a new message that
/// exists only in the outgoing request.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ItemData {
    History { first: Pos, last: Pos },
    New { message: MessageData },
}

impl From<&Item> for ItemData {
    fn from(item: &Item) -> ItemData {
        match item {
            Item::History(first, last) => ItemData::History {
                first: *first,
                last: *last,
            },
            Item::New(message) => ItemData::New {
                message: MessageData::from(message),
            },
        }
    }
}

impl From<ItemData> for Item {
    fn from(data: ItemData) -> Item {
        match data {
            ItemData::History { first, last } => Item::History(first, last),
            ItemData::New { message } => Item::New(message.into()),
        }
    }
}

// ---------------------------------------------------------------------------
// Cancellation. Rust owns it: cancelling stops new dispatch and resumes any
// suspended Luau callback with `Fault::Cancelled`. A token is checked at the
// boundary, never held across a lock.
// ---------------------------------------------------------------------------

struct CancelInner {
    flag: AtomicBool,
    notify: Arc<Notify>,
    parents: Vec<CancelToken>,
}

#[derive(Clone)]
pub struct CancelToken(Arc<CancelInner>);

impl CancelToken {
    pub fn new() -> CancelToken {
        CancelToken(Arc::new(CancelInner {
            flag: AtomicBool::new(false),
            notify: Arc::new(Notify::new()),
            parents: Vec::new(),
        }))
    }

    /// A token cancelled when this token is cancelled or when any
    /// parent is cancelled. The agent loop links the turn token with
    /// the host retirement token so one cancellation signal reaches
    /// pending native and Luau operations without abandoning them.
    pub fn linked(parents: impl IntoIterator<Item = CancelToken>) -> CancelToken {
        CancelToken(Arc::new(CancelInner {
            flag: AtomicBool::new(false),
            notify: Arc::new(Notify::new()),
            parents: parents.into_iter().collect(),
        }))
    }

    pub fn cancel(&self) {
        self.0.flag.store(true, Ordering::SeqCst);
        self.0.notify.notify_waiters();
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.flag.load(Ordering::SeqCst) || self.0.parents.iter().any(CancelToken::is_cancelled)
    }

    pub fn check(&self) -> ResultOf<()> {
        if self.is_cancelled() {
            Err(Fault::Cancelled)
        } else {
            Ok(())
        }
    }

    pub async fn cancelled(&self) {
        // One `Notified` future per token in the ancestry, created
        // before polling and kept alive across every poll: dropping
        // a `Notified` future after a poll unregisters its waker and
        // loses the wakeup.
        let mut sources = Vec::new();
        self.collect_notifies(&mut sources);
        let mut notified: Vec<std::pin::Pin<Box<dyn Future<Output = ()> + Send>>> = sources
            .into_iter()
            .map(|notify| {
                Box::pin(async move {
                    notify.notified().await;
                }) as std::pin::Pin<Box<dyn Future<Output = ()> + Send>>
            })
            .collect();
        std::future::poll_fn(|cx| {
            if self.is_cancelled() {
                return std::task::Poll::Ready(());
            }
            let mut pending = std::task::Poll::Pending;
            for future in &mut notified {
                if future.as_mut().poll(cx) == std::task::Poll::Ready(()) {
                    pending = std::task::Poll::Ready(());
                }
            }
            // Registering above makes any later cancel wake this
            // task; re-checking the flag after registering closes
            // the race where cancel landed before registration.
            if self.is_cancelled() {
                return std::task::Poll::Ready(());
            }
            pending
        })
        .await;
    }

    fn collect_notifies(&self, sources: &mut Vec<Arc<Notify>>) {
        sources.push(Arc::clone(&self.0.notify));
        for parent in &self.0.parents {
            parent.collect_notifies(sources);
        }
    }
}

impl Default for CancelToken {
    fn default() -> CancelToken {
        CancelToken::new()
    }
}

// ---------------------------------------------------------------------------
// Core services, extended with defaulted methods.
// ---------------------------------------------------------------------------

pub trait Model: Send + Sync {
    /// One attempt of an immutable step request. `cancel` is the active
    /// turn's token: implementations must stop promptly when it fires
    /// (the loop also races the returned future against it). Transient
    /// classification rides on [`ModelError::is_transient`].
    fn attempt(
        &self,
        req: Arc<Request>,
        cancel: CancelToken,
        emit: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>>;
}

pub trait Store: Send + Sync {
    fn append(&self, record: Record) -> Pending<'_, ResultOf<Pos>>;
}

/// Append-only access used by the context manager (summaries) and by idle
/// session appends. Separate from the read-only [`HistoryView`].
pub trait Appender: Send + Sync {
    fn append(&self, entry: Entry) -> Pending<'_, ResultOf<Pos>>;
}

pub trait HistoryView: Send + Sync {
    fn read(&self, first: Pos, last: Pos) -> Pending<'_, ResultOf<Vec<Record>>>;

    /// Inclusive bound of this fixed view. Views captured for a step never
    /// move, even if more entries are accepted afterwards.
    fn bound(&self) -> Pos {
        0
    }

    /// Highest contiguous confirmed position visible through this view
    /// (<= [`HistoryView::bound`]). Defaults to the whole bound.
    fn confirmed_through(&self) -> Pos {
        self.bound()
    }

    /// Lazily read at most `limit` records; `next` resumes the scan.
    fn read_page(&self, first: Pos, last: Pos, limit: usize) -> Pending<'_, ResultOf<Page>> {
        Box::pin(async move {
            if limit == 0 {
                return Err(Fault::Invalid(
                    "read_page limit must be positive".to_string(),
                ));
            }
            if first == 0 || last == 0 || first > last {
                return Err(Fault::Read(format!(
                    "invalid history range {first}..={last}"
                )));
            }
            let end = last.min(first.saturating_add(limit as u64 - 1));
            let records = self.read(first, end).await?;
            let next = if end < last { Some(end + 1) } else { None };
            Ok(Page { records, next })
        })
    }

    /// Latest extension entry by `owner` whose payload is an object
    /// containing `key`. A missing entry is `None`, never an error.
    fn latest(&self, owner: &str, key: &str) -> Pending<'_, ResultOf<Option<Record>>> {
        let owner = owner.to_string();
        let key = key.to_string();
        Box::pin(async move {
            let bound = self.bound();
            if bound == 0 {
                return Ok(None);
            }
            let records = self.read(1, bound).await?;
            Ok(records
                .into_iter()
                .rev()
                .find(|record| match &record.entry {
                    Entry::Extension(ext) => ext.owner == owner && ext.payload.get(&key).is_some(),
                    _ => false,
                }))
        })
    }
}

#[derive(Clone)]
pub struct ToolContext {
    pub call_id: String,
    pub generation: Generation,
    pub cancel: CancelToken,
    pub parent: Option<String>,
}

pub trait Tools: Send + Sync {
    fn definitions(&self) -> Vec<Definition>;
    fn run(&self, call: Call) -> Pending<'_, Outcome>;

    /// Routed run used by the agent loop and by nested extension tool
    /// calls. Default preserves the direct-run behaviour.
    fn run_ctx(&self, call: Call, _ctx: ToolContext) -> Pending<'_, Outcome> {
        self.run(call)
    }

    /// Build the routed context for a call dispatched by the agent
    /// loop: the caller's cancellation token (linked by routed
    /// implementations with any host retirement token) and no parent.
    /// Direct callers building a context by hand bypass retirement
    /// linkage, so the loop must use this.
    fn context_for(&self, call_id: &str, cancel: CancelToken) -> ToolContext {
        ToolContext {
            call_id: call_id.to_string(),
            generation: 0,
            cancel,
            parent: None,
        }
    }

    /// Install (or clear, with `None`) the sink for provisional and
    /// settled tool-activity reports, including nested calls dispatched
    /// through this router. The agent loop installs the active turn's
    /// report channel around a run. Native tools emit streamed
    /// progress as provisional reports through this sink; the
    /// dispatching `run_ctx` captures the call's id/name/parent, so
    /// each report stays attributed to its own call even when calls
    /// overlap. Default: reports are dropped.
    fn set_report_sink(&self, _sink: Option<Arc<dyn Fn(CallReport) + Send + Sync>>) {}
}

pub trait ActiveTurn: Send + Sync {
    fn view(&self, through: Pos) -> Arc<dyn HistoryView>;
    fn record(&self, entry: Entry) -> Pending<'_, ResultOf<Pos>>;
    fn end_step(&self, reason: StepEnd) -> Pending<'_, ResultOf<Next>>;
    fn progress(&self, preview: Preview);
    fn retrying(&self);
    fn check_active(&self) -> Pending<'_, ResultOf<()>>;

    /// Token cancelled when this turn is cancelled. Implementations
    /// must return the same token for the life of the turn; the agent
    /// loop captures it once and links it into dispatched tool
    /// contexts so pending operations are signalled directly. Default
    /// is a fresh, never-cancelled token.
    fn cancel_token(&self) -> CancelToken {
        CancelToken::new()
    }

    /// Report the loop's current sub-phase (`Preparing`, `Executing`,
    /// `Cancelling`) for snapshots. Default: ignored.
    fn set_phase(&self, _phase: Phase) {}

    /// Report provisional or settled tool activity for the current step,
    /// including nested (child) calls whose parent is the call currently
    /// being dispatched. A settled child outcome is retained in the
    /// attach snapshot until its parent outcome is recorded, even
    /// though no history entry exists for it yet. Default: no-op.
    fn report_call(&self, _report: CallReport) {}

    /// Append a namespaced extension entry inside this turn.
    fn append_extension(
        &self,
        owner: String,
        kind: String,
        payload: JsonValue,
    ) -> Pending<'_, ResultOf<Pos>> {
        let entry = Entry::Extension(ExtensionEntry {
            owner,
            kind,
            payload,
        });
        self.record(entry)
    }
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
    /// Cancellation was confirmed through this position; published
    /// only after the save barrier, never before.
    Interrupted(Pos),
}

pub type Observe = Arc<dyn Fn(TurnId, Event) + Send + Sync>;

// ---------------------------------------------------------------------------
// Frontend attach contract (Phase 3A). `Session::attach` captures the
// snapshot and registers the live receiver while handling one inbox
// command, before any history read is awaited, so an accepted record is
// delivered exactly once: either it is at or below the snapshot bound
// (read back through `Session::page`) or it arrives on the receiver.
// Reliable events travel on a bounded channel; disposable previews are
// coalesced into a single latest-value slot per receiver. If reliable
// events overflow the channel the receiver is signalled with
// `LiveEvent::Overflow` and must re-acquire snapshot and receiver
// together, resuming paging after its last printed position.
// ---------------------------------------------------------------------------

/// Capacity of each receiver's reliable-event channel.
pub const LIVE_CAPACITY: usize = 64;
/// Maximum entries returned by one `Session::page` call; larger limits
/// are clamped to this bound.
pub const MAX_PAGE_ENTRIES: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    Idle,
    /// Context preparation and model streaming for a step.
    Preparing,
    /// Tool calls are being dispatched.
    Executing,
    /// Cancellation was requested; dispatch has stopped and pending
    /// operations were signalled. The interruption is published only
    /// after the save barrier.
    Cancelling,
    Running,
    /// The turn's final step is accepted and awaiting confirmation
    /// before completion is published.
    Closing,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CallState {
    /// Reported provisionally before an accepted assistant entry (or a
    /// provisional preview) names this call.
    Provisional,
    /// Named by an accepted assistant entry; outcome not yet recorded.
    Accepted,
    /// An outcome exists, either accepted as a tool entry or settled
    /// for a child call whose parent outcome is not yet recorded.
    Settled,
}

/// One tool call in the active step, including nested calls. `parent`
/// is the enclosing call ID for a child call, `None` for a top-level
/// call from an accepted assistant entry.
#[derive(Clone, Debug, PartialEq)]
pub struct CallActivity {
    pub id: String,
    pub name: String,
    pub parent: Option<String>,
    pub state: CallState,
    pub preview: Option<String>,
    pub outcome: Option<Outcome>,
}

/// Tool activity reported during dispatch via
/// [`ActiveTurn::report_call`].
#[derive(Clone, Debug, PartialEq)]
pub enum CallReport {
    Provisional {
        id: String,
        name: String,
        parent: Option<String>,
        preview: String,
    },
    Settled {
        outcome: Outcome,
        parent: Option<String>,
    },
}

/// Atomic attach snapshot. `through` is the accepted maximum at capture;
/// paging is bounded by it even as live events advance past it. Steps are
/// 1-based within a turn and attempts are 1-based within a step; both are
/// 0 when idle. `partial_reply` and `provisional_tool` hold the latest
/// preview of the current attempt (previews are cumulative per attempt:
/// a retry discards the failed attempt's preview).
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub session: Option<SessionId>,
    pub turn: Option<TurnId>,
    pub phase: Phase,
    pub step: u64,
    pub attempt: u64,
    pub through: Pos,
    pub confirmed_through: Pos,
    pub pending_input: Vec<String>,
    pub partial_reply: String,
    pub provisional_tool: Option<String>,
    pub calls: Vec<CallActivity>,
}

/// Live subscription events, delivered in session order. Reliable
/// variants are never dropped silently: on overflow the receiver gets
/// exactly one [`LiveEvent::Overflow`] and then closes. Preview
/// variants are disposable and coalesced to the latest value.
#[derive(Clone, Debug, PartialEq)]
pub enum LiveEvent {
    Accepted {
        turn: TurnId,
        record: Record,
    },
    Confirmed {
        turn: TurnId,
        through: Pos,
    },
    Preview {
        turn: TurnId,
        step: u64,
        attempt: u64,
        preview: Preview,
    },
    /// A fresh attempt follows within the same step; the failed
    /// attempt's preview has been discarded. `attempt` is the new
    /// attempt number.
    Retrying {
        turn: TurnId,
        step: u64,
        attempt: u64,
    },
    Call {
        turn: TurnId,
        step: u64,
        attempt: u64,
        call: CallActivity,
    },
    Completed {
        turn: TurnId,
        through: Pos,
    },
    Failed {
        turn: TurnId,
        fault: Fault,
    },
    /// Queued steering/follow-up input changed. `pending_input` is the
    /// full queue: steering for the active turn first, then follow-ups
    /// waiting for a later turn.
    PendingInput {
        pending_input: Vec<String>,
    },
    /// The turn was interrupted by cancellation, confirmed through
    /// `through`.
    Interrupted {
        turn: TurnId,
        through: Pos,
    },
    /// The bounded channel overflowed; re-acquire snapshot and receiver.
    Overflow,
}

/// Latest-value slot for disposable preview events, shared between the
/// session inbox (producer) and one [`LiveReceiver`] (consumer).
pub(crate) struct PreviewSlot {
    value: Mutex<Option<LiveEvent>>,
    notify: Notify,
}

impl PreviewSlot {
    pub(crate) fn new() -> PreviewSlot {
        PreviewSlot {
            value: Mutex::new(None),
            notify: Notify::new(),
        }
    }

    pub(crate) fn offer(&self, event: Option<LiveEvent>) {
        *self.value.lock().expect("preview slot lock poisoned") = event;
        self.notify.notify_waiters();
    }

    fn take(&self) -> Option<LiveEvent> {
        self.value
            .lock()
            .expect("preview slot lock poisoned")
            .take()
    }
}

/// Bounded live subscription registered by `Session::attach`.
pub struct LiveReceiver {
    reliable: mpsc::Receiver<LiveEvent>,
    slot: Arc<PreviewSlot>,
    overflow: Arc<AtomicBool>,
    done: bool,
}

impl LiveReceiver {
    pub(crate) fn new(
        reliable: mpsc::Receiver<LiveEvent>,
        slot: Arc<PreviewSlot>,
        overflow: Arc<AtomicBool>,
    ) -> LiveReceiver {
        LiveReceiver {
            reliable,
            slot,
            overflow,
            done: false,
        }
    }

    /// Next live event, or `None` once the session has closed (or an
    /// overflow has already been reported). Queued reliable events are
    /// discarded once overflow is signalled, because the re-acquired
    /// snapshot covers them.
    pub async fn recv(&mut self) -> Option<LiveEvent> {
        if self.done {
            return None;
        }
        loop {
            if self.overflow.load(Ordering::SeqCst) {
                self.done = true;
                return Some(LiveEvent::Overflow);
            }
            match self.reliable.try_recv() {
                Ok(event) => return Some(event),
                Err(mpsc::error::TryRecvError::Empty) => {}
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    return match self.slot.take() {
                        Some(event) => Some(event),
                        None => {
                            self.done = true;
                            None
                        }
                    };
                }
            }
            if let Some(event) = self.slot.take() {
                return Some(event);
            }
            let notified = self.slot.notify.notified();
            tokio::pin!(notified);
            let _ = notified.as_mut().enable();
            if self.overflow.load(Ordering::SeqCst) || !self.reliable.is_empty() {
                continue;
            }
            if let Some(event) = self.slot.take() {
                return Some(event);
            }
            if self.reliable.is_closed() {
                self.done = true;
                return self.slot.take();
            }
            tokio::select! {
                biased;
                event = self.reliable.recv() => match event {
                    Some(event) => return Some(event),
                    None => match self.slot.take() {
                        Some(event) => return Some(event),
                        None => {
                            self.done = true;
                            return None;
                        }
                    },
                },
                _ = &mut notified => {}
            }
        }
    }
}

/// The result of `Session::attach`: the atomic snapshot plus the live
/// receiver registered in the same inbox operation.
pub struct Attachment {
    pub snapshot: Snapshot,
    pub receiver: LiveReceiver,
}

impl std::fmt::Debug for LiveReceiver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveReceiver")
            .field("done", &self.done)
            .finish_non_exhaustive()
    }
}

/// Result of a named command invocation against the shared registry.
/// Invocation creates no chat entry and starts no turn by itself.
#[derive(Clone, Debug, PartialEq)]
pub enum InvokeOutcome {
    Handled,
    /// The command exists but needs arguments the caller did not supply;
    /// an interactive frontend collects them and retries.
    MissingArgs,
    /// No enabled registration for the name, or no registry wired.
    Unavailable,
}

/// Reply to a turn-control request (shared vocabulary for the clients;
/// the semantics are implemented with the turn controls in Phase 3B).
#[derive(Clone, Debug, PartialEq)]
pub enum ControlReply {
    Started(TurnId),
    Queued(TurnId),
    QueuedForLater,
    Stopping(TurnId),
}

/// A follow-up turn the session has accepted into history and is
/// handing to the driving loop. Acceptance (the user entry) happens
/// before handoff, so the loop must run this turn promptly.
pub struct PendingTurn {
    pub turn: TurnId,
    pub through: Pos,
    pub handle: Arc<dyn ActiveTurn>,
}

impl std::fmt::Debug for PendingTurn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingTurn")
            .field("turn", &self.turn)
            .field("through", &self.through)
            .finish_non_exhaustive()
    }
}

/// Handler installed on a session to dispatch named command invocations
/// to the shared registry. Until one is installed, every invocation
/// reports [`InvokeOutcome::Unavailable`].
pub trait CommandHandler: Send + Sync {
    fn invoke(&self, name: &str, arguments: &[String]) -> Pending<'_, ResultOf<InvokeOutcome>>;
}

// ---------------------------------------------------------------------------
// Token estimation (shared with Luau via the host bindings).
// ---------------------------------------------------------------------------

pub trait TokenEstimator: Send + Sync {
    fn text(&self, text: &str) -> usize;
    fn message(&self, message: &Message) -> usize;
    fn entry(&self, entry: &Entry) -> usize;
    fn definition(&self, definition: &Definition) -> usize;
    fn definitions(&self, definitions: &[Definition]) -> usize;
}

/// Deterministic fixture estimator: one token per started four-byte chunk.
pub struct CharEstimator;

impl TokenEstimator for CharEstimator {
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
            Entry::Assistant(reply) => {
                self.text(&reply.text)
                    + reply
                        .calls
                        .iter()
                        .map(|call| {
                            self.text(&call.id) + self.text(&call.name) + self.text(&call.args)
                        })
                        .sum::<usize>()
            }
            Entry::Tool(outcome) => {
                self.text(&outcome.id)
                    + self.text(&outcome.content)
                    + self.text(match outcome.status {
                        Status::Succeeded => "succeeded",
                        Status::Rejected => "rejected",
                        Status::Failed => "failed",
                        Status::Cancelled => "cancelled",
                        Status::Unresolved => "unresolved",
                    })
            }
            Entry::Extension(ext) => {
                self.text(&ext.owner) + self.text(&ext.kind) + self.text(&ext.payload.to_string())
            }
        }
    }

    fn definition(&self, definition: &Definition) -> usize {
        self.text(&definition.name) + self.text(&definition.schema)
    }

    fn definitions(&self, definitions: &[Definition]) -> usize {
        definitions.iter().map(|d| self.definition(d)).sum()
    }
}

// ---------------------------------------------------------------------------
// Direct model requests from Luau. The caller supplies instructions/input
// (and may name a model alias); no history, project prompt, tools, dispatch
// or completion checks are added implicitly. Only the injected model runs.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelAddress {
    pub model: String,
    pub connection: String,
}

pub trait ModelResolver: Send + Sync {
    /// `None` resolves the session default; an unknown alias is an error the
    /// caller (Luau) may handle — billing is never silently switched.
    fn resolve(&self, alias: Option<&str>) -> ResultOf<ModelAddress>;
}

#[derive(Clone, Debug)]
pub struct DirectRequest {
    pub model: Option<String>,
    pub input: Vec<Message>,
    pub tools: Vec<Definition>,
}

pub trait DirectModel: Send + Sync {
    fn request(&self, req: DirectRequest, cancel: CancelToken) -> Pending<'_, ResultOf<Reply>>;
}

// ---------------------------------------------------------------------------
// Context preparation.
// ---------------------------------------------------------------------------

/// Everything a context manager selection needs for one step. `view` is
/// read-only and fixed at `through`; `append` is the only way the manager's
/// Rust side records a summary. Request-only items are never appended.
pub struct PrepareContext {
    pub session_id: SessionId,
    pub generation: Generation,
    pub cancel: CancelToken,
    pub view: Arc<dyn HistoryView>,
    pub append: Arc<dyn Appender>,
    pub through: Pos,
    pub guidance: String,
    pub remaining_tokens: usize,
    pub estimator: Arc<dyn TokenEstimator>,
    pub tools: Vec<Definition>,
    pub direct_model: Arc<dyn DirectModel>,
}

pub struct CompactContext {
    pub session_id: SessionId,
    pub generation: Generation,
    pub cancel: CancelToken,
    pub view: Arc<dyn HistoryView>,
    pub through: Pos,
    pub remaining_tokens: usize,
    pub estimator: Arc<dyn TokenEstimator>,
    pub direct_model: Arc<dyn DirectModel>,
}

/// A summary produced by a manager but not yet recorded. The caller appends
/// it as `Entry::Extension { owner, kind: SUMMARY_KIND, payload }`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SummaryDraft {
    pub owner: String,
    pub covered_through: Pos,
    pub payload: JsonValue,
}

pub trait ContextManager: Send + Sync {
    fn owner(&self) -> &str;
    fn select(&self, ctx: PrepareContext) -> Pending<'_, ResultOf<Vec<Item>>>;
    /// Default: no automatic summarization.
    fn compact(&self, _ctx: CompactContext) -> Pending<'_, ResultOf<Option<SummaryDraft>>> {
        Box::pin(async move { Ok(None) })
    }
}

// ---------------------------------------------------------------------------
// Session backends (implemented by src/store.rs / the selected backend).
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Lineage {
    #[serde(default)]
    pub parent: Option<SessionId>,
    #[serde(default)]
    pub forked_through: Option<Pos>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionDescriptor {
    pub id: SessionId,
    pub directory: PathBuf,
    pub lineage: Lineage,
    pub confirmed: Pos,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OpenedSession {
    pub descriptor: SessionDescriptor,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ForkRequest {
    pub parent: SessionId,
    /// Must be a confirmed turn / complete call-group boundary.
    pub through: Pos,
    pub directory_override: Option<PathBuf>,
}

pub trait SessionBackend: Send + Sync {
    fn list(&self) -> Pending<'_, ResultOf<Vec<SessionDescriptor>>>;
    /// Create a fresh, empty session under `directory`; fails if the id
    /// already exists. Returns the new session's descriptor.
    fn create(
        &self,
        id: &str,
        directory: &std::path::Path,
    ) -> Pending<'_, ResultOf<SessionDescriptor>>;
    fn open(&self, id: &str) -> Pending<'_, ResultOf<OpenedSession>>;
    fn read(&self, id: &str, first: Pos, last: Pos) -> Pending<'_, ResultOf<Page>>;
    fn fork(&self, req: ForkRequest) -> Pending<'_, ResultOf<SessionDescriptor>>;
    /// Append one record; returns its confirmed position.
    fn append(&self, record: Record) -> Pending<'_, ResultOf<Pos>>;
}

/// Opaque handle for the buffered byte store exposed to the bundled store
/// policy in Luau. Rust provides mechanism (reads, seeks via offsets,
/// appends, sync/confirmation count); Luau policy decides the layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreHandle(pub u64);

/// One file visible through [`ByteStore::list`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreFile {
    pub name: String,
    pub len: u64,
}

pub trait ByteStore: Send + Sync {
    /// List files directly inside `directory` (names only, no recursion).
    /// This is the only directory enumeration the store policy may use.
    fn list(&self, directory: &std::path::Path) -> Pending<'_, ResultOf<Vec<StoreFile>>>;
    /// Create a new empty file exclusively; fails if the path exists.
    fn create_exclusive(&self, path: &std::path::Path) -> Pending<'_, ResultOf<StoreHandle>>;
    fn open(&self, path: PathBuf) -> Pending<'_, ResultOf<StoreHandle>>;
    fn read_at(
        &self,
        handle: StoreHandle,
        offset: u64,
        len: usize,
    ) -> Pending<'_, ResultOf<Vec<u8>>>;
    fn append(&self, handle: StoreHandle, bytes: Vec<u8>) -> Pending<'_, ResultOf<()>>;
    /// Flush and return the confirmed (contiguous) byte length.
    fn sync(&self, handle: StoreHandle) -> Pending<'_, ResultOf<u64>>;
    fn len(&self, handle: StoreHandle) -> Pending<'_, ResultOf<u64>>;
    fn close(&self, handle: StoreHandle) -> Pending<'_, ResultOf<()>>;
}

#[cfg(test)]
mod tests {
    use super::*;

    struct StaticView {
        records: Vec<Record>,
        bound: Pos,
    }

    impl HistoryView for StaticView {
        fn read(&self, first: Pos, last: Pos) -> Pending<'_, ResultOf<Vec<Record>>> {
            let records = self
                .records
                .iter()
                .filter(|r| r.pos >= first && r.pos <= last)
                .cloned()
                .collect();
            Box::pin(async move { Ok(records) })
        }

        fn bound(&self) -> Pos {
            self.bound
        }
    }

    fn ext(pos: Pos, owner: &str, payload: JsonValue) -> Record {
        Record {
            pos,
            entry: Entry::Extension(ExtensionEntry {
                owner: owner.into(),
                kind: "summary".into(),
                payload,
            }),
        }
    }

    #[test]
    fn dto_round_trip_preserves_extension_and_calls() {
        let record = Record {
            pos: 3,
            entry: Entry::Assistant(Reply {
                usage: None,
                metadata: None,
                text: "hi".into(),
                calls: vec![Call {
                    id: "r1".into(),
                    name: "read".into(),
                    args: "{}".into(),
                }],
            }),
        };
        let data: RecordData = (&record).into();
        let json = serde_json::to_value(&data).unwrap();
        assert_eq!(json["entry"]["kind"], "assistant");
        let back: RecordData = serde_json::from_value(json).unwrap();
        assert_eq!(Record::from(back), record);

        let ext_record = ext(4, "bundled.context", serde_json::json!({"covered": 3}));
        let data: RecordData = (&ext_record).into();
        let back: RecordData =
            serde_json::from_value(serde_json::to_value(&data).unwrap()).unwrap();
        assert_eq!(Record::from(back), ext_record);
    }

    #[test]
    fn reply_without_usage_or_metadata_still_deserializes() {
        // Rows recorded before provider accounting existed.
        let reply: Reply = serde_json::from_str(r#"{"text":"hi","calls":[]}"#).unwrap();
        assert_eq!(reply.usage, None);
        assert_eq!(reply.metadata, None);
        // And a reply with no accounting serializes without the fields,
        // keeping stored rows byte-compatible with the old shape.
        let json = serde_json::to_value(&reply).unwrap();
        assert_eq!(json, serde_json::json!({"text": "hi", "calls": []}));
    }

    #[test]
    fn reply_usage_and_metadata_round_trip_through_dto() {
        let reply = Reply {
            text: "hi".into(),
            calls: vec![],
            usage: Some(Usage {
                input_tokens: Some(11),
                output_tokens: Some(7),
                total_tokens: Some(18),
                reasoning_tokens: None,
                cached_tokens: Some(3),
            }),
            metadata: Some(ProviderMetadata {
                provider: "openai".into(),
                model: "gpt-x".into(),
                connection: "conn-1".into(),
                response_id: Some("resp_1".into()),
            }),
        };
        let data: ReplyData = (&reply).into();
        let back: ReplyData = serde_json::from_value(serde_json::to_value(&data).unwrap()).unwrap();
        assert_eq!(Reply::from(back), reply);
        // The entry wire form (JSONL via the Luau store policy) also
        // carries the fields when present.
        let entry: Entry =
            serde_json::from_value(serde_json::to_value(Entry::Assistant(reply.clone())).unwrap())
                .unwrap();
        assert_eq!(entry, Entry::Assistant(reply));
    }

    #[test]
    fn model_error_sanitizes_codes_and_classifies_retries() {
        let error = ModelError::with_code(Stop::Limit, "usage_limit", "quota\u{1b}[31m exhausted");
        assert_eq!(error.code.as_deref(), Some("usage_limit"));
        assert_eq!(error.message.as_deref(), Some("quota[31m exhausted"));
        assert!(!error.is_transient());
        assert!(ModelError::from(Stop::Transient).is_transient());
        assert!(ModelError::from(Stop::Cancelled).is_cancelled());
        // Unsafe codes are dropped, never propagated.
        let unsafe_code = ModelError::with_code(Stop::Failed, "bad code/with\nnewline", "x");
        assert_eq!(unsafe_code.code, None);
    }

    #[test]
    fn item_data_round_trip() {
        let items = vec![
            ItemData::History { first: 1, last: 2 },
            ItemData::New {
                message: MessageData::Instruction {
                    text: "be brief".into(),
                },
            },
        ];
        for data in &items {
            let item: Item = data.clone().into();
            assert_eq!(ItemData::from(&item), *data);
        }
    }

    #[test]
    fn cancel_token_reports_and_waits() {
        let token = CancelToken::new();
        assert_eq!(token.check(), Ok(()));
        token.cancel();
        assert_eq!(token.check(), Err(Fault::Cancelled));
        let waited = token.clone();
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async move { waited.cancelled().await });
    }

    #[tokio::test]
    async fn read_page_and_latest_defaults() {
        let records = vec![
            Record {
                pos: 1,
                entry: Entry::User("a".into()),
            },
            ext(2, "bundled.context", serde_json::json!({"v": 1})),
            ext(3, "bundled.context", serde_json::json!({"v": 2})),
            ext(4, "other", serde_json::json!({"v": 3})),
        ];
        let view = StaticView { records, bound: 4 };
        let page = view.read_page(1, 4, 2).await.unwrap();
        assert_eq!(page.records.len(), 2);
        assert_eq!(page.next, Some(3));
        let page = view.read_page(3, 4, 2).await.unwrap();
        assert_eq!(page.records.len(), 2);
        assert_eq!(page.next, None);
        assert!(matches!(
            view.read_page(1, 4, 0).await,
            Err(Fault::Invalid(_))
        ));

        let latest = view.latest("bundled.context", "v").await.unwrap().unwrap();
        assert_eq!(latest.pos, 3);
        assert_eq!(
            view.latest("bundled.context", "missing").await.unwrap(),
            None
        );
        assert_eq!(view.latest("nobody", "v").await.unwrap(), None);
    }

    #[test]
    fn estimator_counts_extension_payload() {
        let est = CharEstimator;
        let entry = Entry::Extension(ExtensionEntry {
            owner: "ab".into(),
            kind: "cd".into(),
            payload: serde_json::json!({"k": "v"}),
        });
        // owner 1 + kind 1 + payload `{"k":"v"}` (9 bytes -> 3)
        assert_eq!(est.entry(&entry), 5);
    }
}
