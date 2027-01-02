use anyhow::Context as _;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::ser::SerializeStruct;
use serde::{Deserialize, Serialize};

use crate::effort::{EffortChoice, ResolvedEffort};
use tokio::sync::{Notify, mpsc};

pub type Pos = u64;
pub type TurnId = u64;

/// One image a tool returned. History keeps this description, and the bytes
/// are a file named by `sha256` beside the session store.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Image {
    pub sha256: String,
    pub media_type: String,
    pub width: u32,
    pub height: u32,
    /// Size of the encoded file.
    pub bytes: u64,
    /// The encoded file, on a request about to be sent. It is never
    /// serialized, so stores and Lua see only the description.
    #[serde(skip)]
    pub data: Option<Arc<[u8]>>,
}

/// `sha256` identifies the content, so whether it is loaded makes no
/// difference.
impl PartialEq for Image {
    fn eq(&self, other: &Image) -> bool {
        self.sha256 == other.sha256 && self.media_type == other.media_type
    }
}

impl Eq for Image {}

impl Image {
    /// A rough input allowance: one token for each 28 by 28 patch. The
    /// provider's own count corrects it.
    pub fn estimated_tokens(&self) -> usize {
        (self.width.div_ceil(28) as usize).saturating_mul(self.height.div_ceil(28) as usize)
    }
}

/// Steering that one ended turn never delivered, in send order. `id` is
/// unique in this process, so two batches that end the same turn number
/// (a reopened session counts turns from 1 again) are told apart by
/// frontends that restore each one once.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Undelivered {
    pub id: u64,
    pub texts: Vec<String>,
}

impl Undelivered {
    pub fn new(texts: Vec<String>) -> Undelivered {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Undelivered {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            texts,
        }
    }
}
pub type SessionId = String;
pub type Generation = u64;
pub type Pending<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
pub type ResultOf<T> = Result<T, Fault>;
pub type JsonValue = serde_json::Value;

/// Severity of a notice. This spelling is shared by Lua and saved history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeLevel {
    Info,
    Warning,
    Error,
}

impl NoticeLevel {
    pub const ALL: [NoticeLevel; 3] = [NoticeLevel::Info, NoticeLevel::Warning, NoticeLevel::Error];

    /// Parse one of the public notice level names.
    pub fn parse(name: &str) -> Option<NoticeLevel> {
        Self::ALL.into_iter().find(|level| level.as_str() == name)
    }

    /// The canonical name used by Lua and saved history.
    pub const fn as_str(self) -> &'static str {
        match self {
            NoticeLevel::Info => "info",
            NoticeLevel::Warning => "warning",
            NoticeLevel::Error => "error",
        }
    }
}

/// Entry kind recorded for completion-check workflow feedback.
pub const FEEDBACK_KIND: &str = "workflow.feedback";
/// Entry kind recorded for a context-manager summary (owner is the manager).
pub const SUMMARY_KIND: &str = "summary";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "code", content = "detail", rename_all = "snake_case")]
pub enum Fault {
    Busy,
    StaleTurn,
    Cancelled,
    Invalid(String),
    Extension {
        owner: String,
        message: String,
    },
    Read(String),
    Save(String),
    Model(ModelError),
    Budget,
    /// No model is connected, so a request has nowhere to go. The text says
    /// why. A prompt is refused with this before anything is saved.
    NoModel(String),
}

impl Fault {
    pub fn extension(owner: impl Into<String>, message: impl std::fmt::Display) -> Fault {
        Fault::Extension {
            owner: owner.into(),
            message: format!("{message:#}"),
        }
    }

    /// Stable metadata category for tracing, never the fault's text.
    pub fn category(&self) -> &'static str {
        match self {
            Fault::Busy => "busy",
            Fault::StaleTurn => "stale_turn",
            Fault::Cancelled => "cancelled",
            Fault::Invalid(_) => "invalid",
            Fault::Extension { .. } => "extension",
            Fault::Read(_) => "read",
            Fault::Save(_) => "save",
            Fault::Model(_) => "model",
            Fault::Budget => "budget",
            Fault::NoModel(_) => "no_model",
        }
    }

    /// Short human label for a fault, used in status and markers.
    pub fn short_label(&self) -> String {
        match self {
            Fault::Busy => "busy".to_string(),
            Fault::StaleTurn => "stale turn".to_string(),
            Fault::Cancelled => "interrupted".to_string(),
            Fault::Invalid(message) => format!("invalid: {message}"),
            Fault::Extension { owner, message } => format!("extension {owner}: {message}"),
            Fault::Read(message) => format!("read failed: {message}"),
            Fault::Save(message) => format!("save failed: {message}"),
            Fault::Model(error) => {
                let label = match error.stop {
                    Stop::Transient => "model: transient failure".to_string(),
                    Stop::Failed => "model: failed".to_string(),
                    Stop::Truncated => "model: truncated response".to_string(),
                    Stop::ContextOverflow => "model: context overflow".to_string(),
                    Stop::Cancelled => "interrupted".to_string(),
                    Stop::Limit => "model: usage limit reached".to_string(),
                    Stop::AuthDenied => "model: credential denied".to_string(),
                };
                match &error.code {
                    Some(code) => format!("{label} ({code})"),
                    None => label,
                }
            }
            Fault::Budget => "budget exhausted".to_string(),
            Fault::NoModel(reason) => reason.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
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

impl Stop {
    /// Stable metadata category for tracing, never an error message.
    pub fn category(&self) -> &'static str {
        match self {
            Stop::Transient => "transient",
            Stop::Failed => "failed",
            Stop::Truncated => "truncated",
            Stop::ContextOverflow => "context_overflow",
            Stop::Cancelled => "cancelled",
            Stop::Limit => "limit",
            Stop::AuthDenied => "auth_denied",
        }
    }
}

/// [`ModelError::code`] of a request that ended because the server sent nothing
/// until the read timeout. Connecting that times out is not one.
pub const READ_TIMEOUT_CODE: &str = "read_timeout";

/// Typed model failure: a [`Stop`] classification plus the provider's
/// raw error code and diagnostic detail when one was supplied.
/// Codes/messages are sanitized at construction (safe charset, bounded
/// length, no control characters) so a provider payload can never smuggle
/// secrets or terminal escapes into faults, DTOs, or logs. Equality is
/// structural over every field. It is part of [`Fault`], so its size is that
/// of the error in most results.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, thiserror::Error)]
#[error("{}", .message.as_deref().or(.code.as_deref()).unwrap_or("the model request failed"))]
pub struct ModelError {
    pub stop: Stop,
    pub code: Option<String>,
    pub message: Option<String>,
    pub http_status: Option<u16>,
    pub provider: Option<Box<str>>,
    pub connection: Option<Box<str>>,
    /// How long the provider asked to wait before the next request.
    pub retry_after: Option<Duration>,
    /// Requests sent before the failure was reported.
    pub attempts: u64,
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
            retry_after: None,
            attempts: 1,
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
        self.provider = sanitize_message(&provider.into()).map(Into::into);
        self
    }

    pub fn with_connection(mut self, connection: impl Into<String>) -> ModelError {
        self.connection = sanitize_message(&connection.into()).map(Into::into);
        self
    }

    /// Only [`Stop::Transient`] is retried by the agent loop, with the same
    /// immutable request, as [`crate::retry::RetryPolicy`] allows.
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

/// A request is about to be sent again after `error`, once `delay` passes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RetryWait {
    /// The request about to be sent, counting the first as 1.
    pub attempt: u64,
    pub max_attempts: u64,
    pub delay: Duration,
    pub error: ModelError,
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

/// Where a tool may be advertised and dispatched (Decision 0012).
/// Absent means unavailable: definitions omit it and dispatch still
/// fails if it is named directly.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Availability {
    #[default]
    Everywhere,
    CodeModeOnly,
    OutsideCodeModeOnly,
}

/// The Code Mode restriction carried explicitly by every dispatch
/// context. Ordinary nesting outside Code Mode keeps
/// `OutsideCodeMode`; every descendant of a Code Mode call — direct
/// or indirect through Lua — inherits `InsideCodeMode` (Decision
/// 0039). A child context never widens its parent's scope.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolScope {
    #[default]
    OutsideCodeMode,
    InsideCodeMode,
}

impl ToolScope {
    /// Stable public spelling used by tool reporting boundaries.
    pub fn as_str(&self) -> &'static str {
        match self {
            ToolScope::OutsideCodeMode => "outside_code_mode",
            ToolScope::InsideCodeMode => "inside_code_mode",
        }
    }

    pub fn inside_code_mode(&self) -> bool {
        matches!(self, ToolScope::InsideCodeMode)
    }
}

impl Availability {
    pub fn allows(&self, scope: ToolScope) -> bool {
        match self {
            Availability::Everywhere => true,
            Availability::CodeModeOnly => scope.inside_code_mode(),
            Availability::OutsideCodeModeOnly => !scope.inside_code_mode(),
        }
    }

    fn is_everywhere(&self) -> bool {
        matches!(self, Availability::Everywhere)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Definition {
    pub name: String,
    /// What the tool does and when to use it, for the model. Empty when the
    /// tool gave none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub schema: String,
    /// Absent in rows recorded before availability existed;
    /// `#[serde(default)]` keeps old JSONL readable and omitted on
    /// the wire when `Everywhere` so existing shapes are unchanged.
    #[serde(default, skip_serializing_if = "Availability::is_everywhere")]
    pub availability: Availability,
}

impl Definition {
    pub fn new(name: impl Into<String>, schema: impl Into<String>) -> Definition {
        Definition::with_availability(name, schema, Availability::Everywhere)
    }

    pub fn with_availability(
        name: impl Into<String>,
        schema: impl Into<String>,
        availability: Availability,
    ) -> Definition {
        Definition {
            name: name.into(),
            description: String::new(),
            schema: schema.into(),
            availability,
        }
    }

    pub fn described(mut self, description: impl Into<String>) -> Definition {
        self.description = description.into();
        self
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Call {
    pub id: String,
    pub name: String,
    pub args: String,
}

/// Token accounting reported by the serving provider. Every field is
/// optional: not every provider (or completion) reports every counter.
///
/// Adapters give every counter the same meaning: `input_tokens` is the whole
/// prompt, including what was read from or written to a cache, and
/// `output_tokens` is the whole reply, including reasoning. `cached_tokens`
/// (read from a cache) and `reasoning_tokens` are parts of those two.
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

impl Usage {
    /// Tokens the request and its reply took up together. `None` when either
    /// is missing. No prompt is empty, so an input of 0 means it was not
    /// reported.
    pub fn context_tokens(&self) -> Option<u64> {
        let input = self.input_tokens.filter(|tokens| *tokens > 0)?;
        input.checked_add(self.output_tokens?)
    }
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

/// Opaque provider continuation material. Only adapters may interpret payload items.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProviderReplay {
    pub version: u32,
    pub provider: String,
    pub connection: String,
    pub model: String,
    pub payload: Vec<JsonValue>,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ReplayValidationError {
    #[error("replay version {0} is not supported")]
    UnsupportedVersion(u32),
    #[error("the replay is empty")]
    EmptyPayload,
    #[error("the replay is from another model")]
    OriginMismatch,
}

impl ProviderReplay {
    /// Validate generic envelope invariants before an adapter examines opaque payload.
    pub fn validate_for(
        &self,
        provider: &str,
        connection: &str,
        model: &str,
    ) -> Result<(), ReplayValidationError> {
        if self.version != 1 {
            return Err(ReplayValidationError::UnsupportedVersion(self.version));
        }
        if self.payload.is_empty() {
            return Err(ReplayValidationError::EmptyPayload);
        }
        if self.provider != provider || self.connection != connection || self.model != model {
            return Err(ReplayValidationError::OriginMismatch);
        }
        Ok(())
    }
}

/// A web page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    pub url: String,
    #[serde(default)]
    pub title: String,
}

impl Source {
    /// Add the page of a citation, once.
    pub fn collect(sources: &mut Vec<Source>, citation: &JsonValue) {
        let field = |name: &str| citation.get(name).and_then(JsonValue::as_str);
        let Some(url) = field("url").filter(|url| !url.is_empty()) else {
            return;
        };
        if sources.iter().all(|source| source.url != url) {
            sources.push(Source {
                url: url.to_string(),
                title: field("title").unwrap_or_default().to_string(),
            });
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    pub text: String,
    /// Provider-supplied readable thinking, separate from answer text and replay.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub thinking: String,
    /// The web pages the text cites, when the provider searched the web.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<Source>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<Box<ResolvedEffort>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay: Option<Box<ProviderReplay>>,
    pub calls: Vec<Call>,
    /// Absent in rows recorded before provider accounting existed;
    /// `#[serde(default)]` keeps old JSONL readable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Box<ProviderMetadata>>,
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

impl Status {
    /// Stable public spelling used by tool reporting boundaries.
    pub fn as_str(&self) -> &'static str {
        match self {
            Status::Succeeded => "succeeded",
            Status::Rejected => "rejected",
            Status::Failed => "failed",
            Status::Cancelled => "cancelled",
            Status::Unresolved => "unresolved",
        }
    }
}

/// Compact record of one nested (child) call, attached to its
/// persisted parent outcome. Carries ids, tool name and status only
/// — never the child's args or output — so persisted history stays
/// small. The records are not sent to the model, which sees the
/// single parent result (see Decision 0011/0038). A parent that did
/// not succeed names them there
/// ([`Outcome::account_for_children`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChildCallRecord {
    pub id: String,
    pub name: String,
    pub parent: String,
    pub status: Status,
}

impl ChildCallRecord {
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        parent: impl Into<String>,
        status: Status,
    ) -> ChildCallRecord {
        ChildCallRecord {
            id: id.into(),
            name: name.into(),
            parent: parent.into(),
            status,
        }
    }
}

/// How many entries [`Outcome::account_for_children`] lists.
const CHILD_LIST_LIMIT: usize = 20;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Outcome {
    pub id: String,
    pub status: Status,
    pub content: String,
    /// Images the model sees with `content`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<Image>,
    /// Compact child records for nested calls made while producing
    /// this outcome. Absent/empty for top-level and pre-existing
    /// rows (`#[serde(default)]`); skipped when empty so existing
    /// persisted shapes are unchanged.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<ChildCallRecord>,
}

impl Outcome {
    pub fn new(id: impl Into<String>, status: Status, content: impl Into<String>) -> Outcome {
        Outcome {
            id: id.into(),
            status,
            content: content.into(),
            images: Vec::new(),
            children: Vec::new(),
        }
    }

    /// Say in a call that did not succeed which of its nested calls ran,
    /// because the model is sent only this outcome. A cancelled call with a
    /// nested call of unknown result is unresolved itself. It adds to
    /// `content`, so call it once, when the children have been attached.
    pub fn account_for_children(&mut self) {
        if !matches!(
            self.status,
            Status::Cancelled | Status::Failed | Status::Unresolved
        ) {
            return;
        }
        // Each name and status once, with how many calls had them.
        let mut ran: Vec<(&str, &Status, usize)> = Vec::new();
        for child in &self.children {
            // These never took effect.
            match child.status {
                Status::Rejected | Status::Cancelled => continue,
                Status::Succeeded | Status::Failed | Status::Unresolved => {}
            }
            let same = ran
                .iter_mut()
                .find(|(name, status, _)| *name == child.name && **status == child.status);
            match same {
                Some((.., count)) => *count += 1,
                None => ran.push((&child.name, &child.status, 1)),
            }
        }
        if ran.is_empty() {
            return;
        }
        // Unresolved calls first, so that a cut list keeps them.
        ran.sort_by_key(|(_, status, _)| **status != Status::Unresolved);
        let unknown = *ran[0].1 == Status::Unresolved;
        let mut listed: Vec<String> = ran
            .iter()
            .take(CHILD_LIST_LIMIT)
            .map(|&(name, status, count)| {
                let status = status.as_str();
                match count {
                    1 => format!("{name} {status}"),
                    _ => format!("{name} x{count} {status}"),
                }
            })
            .collect();
        let more: usize = ran.iter().skip(CHILD_LIST_LIMIT).map(|kind| kind.2).sum();
        if more > 0 {
            let calls = if more == 1 { "call" } else { "calls" };
            listed.push(format!("and {more} more {calls}"));
        }
        let mut note = format!("Nested calls that ran: {}.", listed.join(", "));
        if unknown {
            note.push_str(
                " The outcome of an unresolved call is unknown: it may have taken effect.",
            );
            if self.status == Status::Cancelled {
                self.status = Status::Unresolved;
            }
        }
        if !self.content.is_empty() {
            self.content.push_str("\n\n");
        }
        self.content.push_str(&note);
    }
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

/// Input for the agent that a plugin wrote, not the user. Lua sees it as a
/// `user` entry with `from` set.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentMessage {
    /// Owner of the plugin that sent it.
    pub from: String,
    pub text: String,
    /// How the transcript shows it. The model never sees this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<MessageDisplay>,
}

/// What a plugin's message says to the user, in parts that a look can draw.
/// A part that is missing comes from the message's text.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MessageDisplay {
    /// One row that says what happened. The first line of the text by default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub status: MessageStatus,
    /// What goes under it, shortened until the transcript is expanded. The
    /// other lines of the text by default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// The end of the body matters most, so shortening keeps that.
    #[serde(default)]
    pub tail: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageStatus {
    #[default]
    Info,
    Success,
    Failed,
}

/// The parts of a message as they are drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MessageParts<'a> {
    pub title: &'a str,
    pub status: MessageStatus,
    pub body: &'a str,
    pub tail: bool,
}

impl AgentMessage {
    pub fn parts(&self) -> MessageParts<'_> {
        let text = self.text.trim();
        let (first, rest) = text.split_once('\n').unwrap_or((text, ""));
        let display = self.display.as_ref();
        MessageParts {
            title: display.and_then(|d| d.title.as_deref()).unwrap_or(first),
            status: display.map(|d| d.status).unwrap_or_default(),
            body: display
                .and_then(|d| d.body.as_deref())
                .unwrap_or(rest)
                .trim_matches('\n'),
            tail: display.is_some_and(|d| d.tail),
        }
    }

    /// What the model reads. It names the sender, so that text a program
    /// printed is never taken for the user's own words.
    pub fn for_model(&self) -> String {
        format!(
            "[Automatic message from the {} extension, not from the user]\n{}",
            self.from, self.text
        )
    }
}

/// A part of a [`UserText`] that stays a chip where the message is shown.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chip {
    /// The first byte of the part, counted from 0.
    pub at: usize,
    /// Its length in bytes.
    pub len: usize,
    /// What is shown in its place, such as `[Image #1]`.
    pub label: String,
}

/// What the user wrote. The model reads `text`; the chips say which parts of
/// it the transcript and the queue show as they stood in the composer.
///
/// It is not serialized by itself, so that no request to a model takes the
/// whole of it for the text.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct UserText {
    pub text: String,
    pub chips: Vec<Chip>,
}

/// Printed as its text, unless it has chips.
impl std::fmt::Debug for UserText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.chips.as_slice() {
            [] => self.text.fmt(f),
            chips => write!(f, "{:?} with {chips:?}", self.text),
        }
    }
}

/// How [`Entry::User`] is written.
mod saved_user_text {
    use super::{Chip, UserText};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize)]
    struct Written<'a> {
        text: &'a str,
        #[serde(skip_serializing_if = "<[Chip]>::is_empty")]
        chips: &'a [Chip],
    }

    #[derive(Deserialize)]
    struct Saved {
        text: String,
        #[serde(default)]
        chips: Vec<Chip>,
    }

    pub fn serialize<S: Serializer>(value: &UserText, to: S) -> Result<S::Ok, S::Error> {
        let UserText { text, chips } = value;
        Written { text, chips }.serialize(to)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<UserText, D::Error> {
        let Saved { text, chips } = Saved::deserialize(from)?;
        Ok(UserText { text, chips })
    }
}

impl UserText {
    pub fn new(text: String, chips: Vec<Chip>) -> UserText {
        UserText { text, chips }
    }

    /// The text in pieces, in order: what is written, and whether it is a
    /// chip. A chip that does not fit the text, as a saved one might not, is
    /// left out.
    pub fn pieces(&self) -> Vec<(&str, bool)> {
        pieces(&self.text, &self.chips)
    }

    /// The text as it is shown, with each chip in place of its part.
    pub fn shown(&self) -> String {
        self.pieces().iter().map(|(piece, _)| *piece).collect()
    }

    /// `part` of this text, the last place it stands, with its chips.
    pub fn part(&self, part: &str) -> UserText {
        let Some(start) = self.text.rfind(part) else {
            return part.into();
        };
        let end = start + part.len();
        let chips = self
            .chips
            .iter()
            .filter(|chip| chip.at >= start && chip.at.saturating_add(chip.len) <= end)
            .map(|chip| Chip {
                at: chip.at - start,
                ..chip.clone()
            })
            .collect();
        UserText::new(part.to_string(), chips)
    }

    /// Several messages as one, with a blank line between them.
    pub fn join<'a>(parts: impl IntoIterator<Item = &'a UserText>) -> UserText {
        let mut joined = UserText::default();
        for (index, part) in parts.into_iter().enumerate() {
            if index > 0 {
                joined.text.push_str("\n\n");
            }
            let start = joined.text.len();
            joined.chips.extend(part.chips.iter().map(|chip| Chip {
                at: chip.at + start,
                ..chip.clone()
            }));
            joined.text.push_str(&part.text);
        }
        joined
    }
}

fn pieces<'a>(text: &'a str, chips: &'a [Chip]) -> Vec<(&'a str, bool)> {
    let mut out = Vec::new();
    let mut done = 0;
    for chip in chips {
        let end = chip.at.saturating_add(chip.len);
        if chip.at < done || text.get(chip.at..end).is_none() {
            continue;
        }
        if chip.at > done {
            out.push((&text[done..chip.at], false));
        }
        out.push((chip.label.as_str(), true));
        done = end;
    }
    if done < text.len() {
        out.push((&text[done..], false));
    }
    out
}

impl std::ops::Deref for UserText {
    type Target = str;

    fn deref(&self) -> &str {
        &self.text
    }
}

impl std::fmt::Display for UserText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

impl From<String> for UserText {
    fn from(text: String) -> UserText {
        UserText::new(text, Vec::new())
    }
}

impl From<&str> for UserText {
    fn from(text: &str) -> UserText {
        text.to_string().into()
    }
}

impl PartialEq<str> for UserText {
    fn eq(&self, other: &str) -> bool {
        self.text == other
    }
}

impl PartialEq<&str> for UserText {
    fn eq(&self, other: &&str) -> bool {
        self.text == *other
    }
}

impl PartialEq<String> for UserText {
    fn eq(&self, other: &String) -> bool {
        self.text == *other
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Entry {
    User(#[serde(with = "saved_user_text")] UserText),
    Message(AgentMessage),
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
    /// One accepted entry with request-only text placed before its own
    /// text. The host never interprets the prefix, and history keeps the
    /// original entry.
    Prefixed(Pos, String),
    New(Message),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    Instruction(String),
    Conversation(Entry),
}

impl Message {
    /// The copy a model is sent. Readable thinking and compact child-call
    /// records are history and presentation only: what a model needs of the
    /// records is in their parent's content
    /// ([`Outcome::account_for_children`]). Provider replay is unchanged.
    /// A saved shell command becomes the user message that reports it.
    pub fn for_model(mut self) -> Message {
        if let Message::Conversation(entry) = &mut self {
            match entry {
                Entry::Assistant(reply) => reply.thinking = String::new(),
                Entry::Tool(outcome) => outcome.children.clear(),
                _ => {
                    if let Some(run) = crate::user_shell::ShellRecord::from_entry(entry) {
                        *entry = Entry::User(run.model_text().into());
                    }
                }
            }
        }
        self
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub model: String,
    pub connection: String,
    pub effort: ResolvedEffort,
    pub input: Vec<Message>,
    pub tools: Vec<Definition>,
    /// Let the provider search the web while it answers. An adapter that
    /// cannot offer this fails the request.
    pub web_search: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Limits {
    pub window: usize,
    pub reserve: usize,
    pub framing: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Preview {
    Text(String),
    Thinking(String),
    Tool(ToolPreview),
}

/// The whole disposable preview for one attempt. Every published value
/// supersedes the previous one, even when a different field changed.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PreviewState {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub thinking: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<ToolPreview>,
}

impl PreviewState {
    pub(crate) fn update(&mut self, preview: &Preview) {
        match preview {
            Preview::Text(text) => self.text.clone_from(text),
            Preview::Thinking(thinking) => self.thinking.clone_from(thinking),
            Preview::Tool(tool) => self.tool = Some(tool.clone()),
        }
    }
}

impl From<Preview> for PreviewState {
    fn from(preview: Preview) -> Self {
        match preview {
            Preview::Text(text) => Self {
                text,
                ..Self::default()
            },
            Preview::Thinking(thinking) => Self {
                thinking,
                ..Self::default()
            },
            Preview::Tool(tool) => Self {
                tool: Some(tool),
                ..Self::default()
            },
        }
    }
}

/// A call the model is still writing. `args` is the raw text so far, usually
/// incomplete JSON that can end inside a value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolPreview {
    pub name: String,
    pub args: String,
}

impl ToolPreview {
    pub fn new(name: impl Into<String>, args: impl Into<String>) -> ToolPreview {
        ToolPreview {
            name: name.into(),
            args: args.into(),
        }
    }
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
// Lua wire DTOs. These are the exact shapes exchanged across the Rust/Lua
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
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub thinking: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<Source>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<Box<ResolvedEffort>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay: Option<Box<ProviderReplay>>,
    #[serde(default)]
    pub calls: Vec<CallData>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Box<ProviderMetadata>>,
}

impl From<&Reply> for ReplyData {
    fn from(reply: &Reply) -> ReplyData {
        project_reply(reply, Audience::Store)
    }
}

impl From<ReplyData> for Reply {
    fn from(data: ReplyData) -> Reply {
        Reply {
            text: data.text,
            thinking: data.thinking,
            sources: data.sources,
            effort: data.effort,
            replay: data.replay,
            calls: data.calls.into_iter().map(Call::from).collect(),
            usage: data.usage,
            metadata: data.metadata,
        }
    }
}

/// Compile a JSON Schema document (as supplied by an MCP server
/// or a Lua-registered tool). `jsonschema` is depended on with
/// `default-features = false`, so compilation never resolves
/// `$ref`s over the network — offline by construction.
pub fn compile_schema(schema: &str) -> anyhow::Result<jsonschema::Validator> {
    let value: JsonValue = serde_json::from_str(schema).context("schema is not JSON")?;
    jsonschema::validator_for(&value).context("invalid schema")
}

/// True when `schema` is a compilable JSON Schema — e.g. an MCP
/// server-supplied input schema at discovery time.
pub fn schema_is_valid(schema: &str) -> bool {
    compile_schema(schema).is_ok()
}

/// Validate an arguments JSON text against a compiled schema.
/// This is the general validator for MCP/Lua tool arguments;
/// the hand-rolled `validate_args` in the native file/shell
/// tools remains only for their known fixed shapes.
pub fn validate_against_schema(schema: &str, args: &str) -> anyhow::Result<()> {
    let validator = compile_schema(schema)?;
    let instance: JsonValue = serde_json::from_str(args).context("invalid arguments")?;
    validator
        .validate(&instance)
        .map_err(|error| anyhow::anyhow!("invalid arguments: {error}"))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OutcomeData {
    pub id: String,
    pub status: Status,
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<Image>,
}

impl From<&Outcome> for OutcomeData {
    fn from(outcome: &Outcome) -> OutcomeData {
        // Deliberately drops `children`: the Lua wire DTO (and, by
        // the same path, anything derived from it) must not leak
        // compact child records into model-visible data.
        OutcomeData {
            id: outcome.id.clone(),
            status: outcome.status.clone(),
            content: outcome.content.clone(),
            images: outcome.images.clone(),
        }
    }
}

impl From<OutcomeData> for Outcome {
    fn from(data: OutcomeData) -> Outcome {
        Outcome {
            id: data.id,
            status: data.status,
            content: data.content,
            images: data.images,
            children: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EntryData {
    User {
        text: String,
        /// Parts of the user's text that are shown as chips.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        chips: Vec<Chip>,
        /// The plugin that wrote it. Absent for the user's own input.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display: Option<MessageDisplay>,
    },
    Assistant {
        reply: ReplyData,
    },
    Tool {
        outcome: OutcomeData,
        /// Compact child records for a persisted tool outcome.
        /// Kept as a sibling of `outcome` rather than inside
        /// `OutcomeData` so the Lua/model DTO never carries them;
        /// serde-defaulted and omitted when empty, so legacy
        /// persisted rows deserialize unchanged.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        children: Vec<ChildCallRecord>,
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
            entry: entry_from_data(data.entry),
        }
    }
}

/// A record as another program sees it: the Lua shape.
mod shown_record {
    use super::{Audience, Record, RecordData, project};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(record: &Record, to: S) -> Result<S::Ok, S::Error> {
        let shown = RecordData {
            pos: record.pos,
            entry: project(&record.entry, Audience::Client),
        };
        shown.serialize(to)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Record, D::Error> {
        RecordData::deserialize(from).map(Record::from)
    }
}

/// Drop what only the model's provider can read. It is often much larger than
/// the reply, and no client shows it.
pub fn without_replay(record: &mut Record) {
    if let Entry::Assistant(reply) = &mut record.entry {
        reply.replay = None;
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

/// Who a projection of an entry is for, which decides what it leaves out.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Audience {
    /// The session store: everything.
    Store,
    /// A model, or a plugin that writes a request: what
    /// [`Message::for_model`] sends.
    Model,
    /// Another program that shows the session: no provider replay.
    Client,
}

/// The entry as `audience` gets it. What is left out is never copied.
fn project(entry: &Entry, audience: Audience) -> EntryData {
    let model = audience == Audience::Model;
    match entry {
        Entry::User(text) => EntryData::User {
            text: text.text.clone(),
            chips: text.chips.clone(),
            from: None,
            display: None,
        },
        Entry::Message(message) => EntryData::User {
            text: message.text.clone(),
            chips: Vec::new(),
            from: Some(message.from.clone()),
            display: message.display.clone(),
        },
        Entry::Assistant(reply) => EntryData::Assistant {
            reply: project_reply(reply, audience),
        },
        Entry::Tool(outcome) => EntryData::Tool {
            outcome: OutcomeData::from(outcome),
            children: if model {
                Vec::new()
            } else {
                outcome.children.clone()
            },
        },
        Entry::Extension(ext) => {
            if model && let Some(run) = crate::user_shell::ShellRecord::from_entry(entry) {
                return EntryData::User {
                    text: run.model_text(),
                    chips: Vec::new(),
                    from: None,
                    display: None,
                };
            }
            EntryData::Extension {
                owner: ext.owner.clone(),
                kind: ext.kind.clone(),
                payload: ext.payload.clone(),
            }
        }
    }
}

fn project_reply(reply: &Reply, audience: Audience) -> ReplyData {
    ReplyData {
        text: reply.text.clone(),
        thinking: match audience {
            Audience::Model => String::new(),
            Audience::Store | Audience::Client => reply.thinking.clone(),
        },
        sources: reply.sources.clone(),
        effort: reply.effort.clone(),
        replay: match audience {
            Audience::Client => None,
            Audience::Store | Audience::Model => reply.replay.clone(),
        },
        calls: reply.calls.iter().map(CallData::from).collect(),
        usage: reply.usage.clone(),
        metadata: reply.metadata.clone(),
    }
}

/// The entry as it is saved, with nothing left out.
pub fn entry_data(entry: &Entry) -> EntryData {
    project(entry, Audience::Store)
}

pub fn entry_from_data(data: EntryData) -> Entry {
    match data {
        EntryData::User {
            text,
            chips,
            from: None,
            ..
        } => Entry::User(UserText::new(text, chips)),
        EntryData::User {
            text,
            from: Some(from),
            display,
            ..
        } => Entry::Message(AgentMessage {
            from,
            text,
            display,
        }),
        EntryData::Assistant { reply } => Entry::Assistant(reply.into()),
        EntryData::Tool { outcome, children } => {
            let mut restored: Outcome = outcome.into();
            restored.children = children;
            Entry::Tool(restored)
        }
        EntryData::Extension {
            owner,
            kind,
            payload,
        } => Entry::Extension(ExtensionEntry {
            owner,
            kind,
            payload,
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
                entry: project(entry, Audience::Model),
            },
        }
    }
}

impl From<MessageData> for Message {
    fn from(data: MessageData) -> Message {
        // Lua direct-model input arrives as MessageData whose
        // tool entries may carry sibling child records (restored
        // by `entry_from_data` for history fidelity); a model
        // must never receive them.
        let message = match data {
            MessageData::Instruction { text } => Message::Instruction(text),
            MessageData::Conversation { entry } => Message::Conversation(entry_from_data(entry)),
        };
        message.for_model()
    }
}

/// A context manager's selection: a history reference resolved by Rust
/// against the same boundary (preserving call IDs), or a new message that
/// exists only in the outgoing request.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ItemData {
    History {
        first: Pos,
        last: Pos,
        /// Request-only text for a single-entry reference.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prefix: Option<String>,
    },
    New {
        message: MessageData,
    },
}

impl From<&Item> for ItemData {
    fn from(item: &Item) -> ItemData {
        match item {
            Item::History(first, last) => ItemData::History {
                first: *first,
                last: *last,
                prefix: None,
            },
            Item::Prefixed(pos, prefix) => ItemData::History {
                first: *pos,
                last: *pos,
                prefix: Some(prefix.clone()),
            },
            Item::New(message) => ItemData::New {
                message: MessageData::from(message),
            },
        }
    }
}

impl TryFrom<ItemData> for Item {
    type Error = Fault;

    fn try_from(data: ItemData) -> ResultOf<Item> {
        match data {
            ItemData::History {
                first,
                last,
                prefix: None,
            } => Ok(Item::History(first, last)),
            ItemData::History {
                first,
                last,
                prefix: Some(prefix),
            } if first == last => Ok(Item::Prefixed(first, prefix)),
            ItemData::History { first, last, .. } => Err(Fault::Invalid(format!(
                "a history prefix needs a single entry, not {first}..={last}"
            ))),
            ItemData::New { message } => Ok(Item::New(message.into())),
        }
    }
}

// ---------------------------------------------------------------------------
// Cancellation. Rust owns it: cancelling stops new dispatch and resumes any
// suspended Lua callback with `Fault::Cancelled`. A token is checked at the
// boundary, never held across a lock.
// ---------------------------------------------------------------------------

struct CancelInner {
    flag: AtomicBool,
    notify: Arc<Notify>,
    parents: Vec<CancelToken>,
    /// How many waiters [`CancelToken::cancelled`] has built on this token.
    #[cfg(test)]
    waits: std::sync::atomic::AtomicUsize,
}

#[derive(Clone)]
pub struct CancelToken(Arc<CancelInner>);

impl CancelToken {
    pub fn new() -> CancelToken {
        CancelToken(Arc::new(CancelInner {
            flag: AtomicBool::new(false),
            notify: Arc::new(Notify::new()),
            parents: Vec::new(),
            #[cfg(test)]
            waits: Default::default(),
        }))
    }

    /// A token cancelled when this token is cancelled or when any
    /// parent is cancelled. The agent loop links the turn token with
    /// the host retirement token so one cancellation signal reaches
    /// pending native and Lua operations without abandoning them.
    pub fn linked(parents: impl IntoIterator<Item = CancelToken>) -> CancelToken {
        CancelToken(Arc::new(CancelInner {
            flag: AtomicBool::new(false),
            notify: Arc::new(Notify::new()),
            parents: parents.into_iter().collect(),
            #[cfg(test)]
            waits: Default::default(),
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

    #[cfg(test)]
    pub(crate) fn waits(&self) -> usize {
        self.0.waits.load(Ordering::SeqCst)
    }

    pub async fn cancelled(&self) {
        #[cfg(test)]
        self.0.waits.fetch_add(1, Ordering::SeqCst);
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

/// Where the activity of dispatched calls goes: the provisional and settled
/// reports of nested calls, and streamed progress.
pub type CallReporter = Arc<dyn Fn(CallReport) + Send + Sync>;

/// The reporter of the calls that `turn` dispatches.
pub fn turn_reporter(turn: Arc<dyn ActiveTurn>) -> CallReporter {
    Arc::new(move |report| turn.report_call(report))
}

#[derive(Clone)]
pub struct ToolContext {
    pub call_id: String,
    pub generation: Generation,
    pub cancel: CancelToken,
    pub parent: Option<String>,
    /// Inherited Code Mode restriction for this call subtree.
    /// `OutsideCodeMode` for top-level and ordinary nested calls;
    /// `InsideCodeMode` for every descendant of a Code Mode call.
    pub scope: ToolScope,
    /// Where this call, and every call made on its behalf, reports. It stays
    /// with the dispatch, so a call that outlives its turn still reports to
    /// that turn and never to a later one. `None` reports nowhere.
    pub report: Option<CallReporter>,
}

impl ToolContext {
    pub fn new(
        call_id: impl Into<String>,
        generation: Generation,
        cancel: CancelToken,
        parent: Option<String>,
        scope: ToolScope,
    ) -> ToolContext {
        ToolContext {
            call_id: call_id.into(),
            generation,
            cancel,
            parent,
            scope,
            report: None,
        }
    }

    /// Context for a Rust-assigned child of this call: same
    /// generation, same (linked) cancellation token, this call as
    /// parent, and this call's scope and reporter inherited unchanged.
    pub fn child_context(&self, call_id: String) -> ToolContext {
        ToolContext {
            call_id,
            generation: self.generation,
            cancel: self.cancel.clone(),
            parent: Some(self.call_id.clone()),
            scope: self.scope,
            report: self.report.clone(),
        }
    }
}

/// Rust-assigned child call id: `<parent>:<seq>`. The caller (a
/// router or the default trait implementation) owns the sequence;
/// script/Lua/JS never supplies a child id.
pub fn child_call_id(parent: &str, seq: u64) -> String {
    format!("{parent}:{seq}")
}

/// A group of tools from one source, such as an MCP server, named
/// `NAME__…`. What the model can be told of it without its tools.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Namespace {
    pub name: String,
    /// The user's words for what it is for.
    pub description: Option<String>,
    /// The server's own.
    pub instructions: Option<String>,
}

pub trait Tools: Send + Sync {
    fn definitions(&self) -> Vec<Definition>;

    /// The namespaces the tools are grouped in.
    fn namespaces(&self) -> Vec<Namespace> {
        Vec::new()
    }
    fn run(&self, call: Call) -> Pending<'_, Outcome>;

    /// Wait for sources of tools that are still starting. The agent loop
    /// does before it lists the tools of a step.
    fn ready(&self) -> Pending<'_, ()> {
        Box::pin(async {})
    }

    /// Scoped, async definition listing for `ctx`'s call context.
    /// The default filters the synchronous definitions by
    /// [`Availability`] for `ctx.scope`. Listing is a pure read
    /// with respect to tools: it must never invoke ordinary
    /// action checks (they may prompt, edit, or validate
    /// arguments), so dispatch checks are not consulted here.
    /// Dynamic tool-exposure filters are the separate read-only
    /// mechanism evaluated in overrides of this method instead:
    /// each runs fail-closed per definition with no
    /// tool-invocation authority, and a denied or failed verdict
    /// omits the definition. Listing is fail-closed on
    /// cancellation/retirement (the registry returns no defs).
    fn definitions_scoped<'a>(&'a self, ctx: &'a ToolContext) -> Pending<'a, Vec<Definition>> {
        let scope = ctx.scope;
        Box::pin(async move {
            self.definitions()
                .into_iter()
                .filter(|def| def.availability.allows(scope))
                .collect()
        })
    }

    /// Invoke a child tool on behalf of `parent`: Rust assigns the
    /// child id (`<parent>:<seq>`), inherits generation, the linked
    /// cancellation token and `parent.scope` unchanged, and sets
    /// this call as parent. Dispatch goes through `run_ctx`, so the
    /// existing provisional/settled `CallReport` path and all
    /// pre-dispatch checks apply exactly as for a hand-built nested
    /// call. The default sequence is process-wide; `CheckedTools`
    /// overrides with its own counter.
    fn invoke_child(
        &self,
        parent: ToolContext,
        name: String,
        args: String,
    ) -> Pending<'_, Outcome> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static CHILD_SEQ: AtomicU64 = AtomicU64::new(1);
        let seq = CHILD_SEQ.fetch_add(1, Ordering::SeqCst);
        let call_id = child_call_id(&parent.call_id, seq);
        let ctx = parent.child_context(call_id.clone());
        self.run_ctx(
            Call {
                id: call_id,
                name,
                args,
            },
            ctx,
        )
    }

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
            scope: ToolScope::OutsideCodeMode,
            report: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct EffortSelectionBoundary {
    pub through: Pos,
    pub requested: EffortChoice,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EffortBoundary {
    pub through: Pos,
    pub requested: EffortChoice,
    pub resolved: ResolvedEffort,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct EffortState {
    pub selected: EffortChoice,
    pub pending: Option<EffortChoice>,
    pub active: Option<ResolvedEffort>,
}

pub trait ActiveTurn: Send + Sync {
    fn view(&self, through: Pos) -> Arc<dyn HistoryView>;

    /// Capture the current confirmed-or-accepted selection and its history
    /// bound in session order. Implementations without session effort support
    /// retain provider defaults and the supplied turn bound.
    fn effort_boundary(&self, through: Pos) -> Pending<'_, ResultOf<EffortSelectionBoundary>> {
        Box::pin(async move {
            Ok(EffortSelectionBoundary {
                through,
                requested: EffortChoice::ProviderDefault,
            })
        })
    }

    /// Publish the resolved effort currently being prepared for this turn.
    fn set_active_effort(&self, _resolved: Option<ResolvedEffort>) {}

    /// Accept `entry` into the history and queue it for the store. It may
    /// not be saved yet when this returns. The record is as the history has
    /// it: the session adds to the outcome of a call what its nested calls did.
    fn record(&self, entry: Entry) -> Pending<'_, ResultOf<Record>>;
    /// Wait until the store has confirmed everything up to `pos`, or return
    /// the save fault. The loop does this before the first call of a reply,
    /// so no call runs before it is saved, and stops waiting when the turn
    /// is cancelled.
    fn wait_confirmed(&self, pos: Pos) -> Pending<'_, ResultOf<()>>;
    fn end_step(&self, reason: StepEnd) -> Pending<'_, ResultOf<Next>>;
    fn progress(&self, preview: Preview);
    /// The current attempt is being abandoned for another in the same step.
    /// `wait` says why and when; `None` means at once, with a smaller request.
    fn retrying(&self, wait: Option<RetryWait>);
    fn check_active(&self) -> Pending<'_, ResultOf<()>>;

    /// Token cancelled when this turn is cancelled. Implementations
    /// must return the same token for the life of the turn; the agent
    /// loop captures it once and links it into dispatched tool
    /// contexts so pending operations are signalled directly. Default
    /// is a fresh, never-cancelled token.
    fn cancel_token(&self) -> CancelToken {
        CancelToken::new()
    }

    /// Parent span for runtime tracing (the session-owned turn span,
    /// carrying session/turn identity). Default: no span (standalone
    /// loop tests and embedders).
    fn trace_span(&self) -> tracing::Span {
        tracing::Span::none()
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
        Box::pin(async move { Ok(self.record(entry).await?.pos) })
    }
}

pub trait Prepare: Send + Sync {
    fn build<'a>(
        &'a self,
        view: Arc<dyn HistoryView>,
        through: Pos,
        tools: Vec<Definition>,
    ) -> Pending<'a, ResultOf<Request>>;

    /// Resolve a frozen selection against this immutable request route.
    /// Existing injected preparations default to provider-default behavior.
    fn resolve_effort(&self, _choice: EffortChoice) -> ResolvedEffort {
        ResolvedEffort::default()
    }

    /// Preparation entry point with the already-frozen effort settings.
    /// The default preserves legacy implementations and stamps the result.
    fn build_at_boundary<'a>(
        &'a self,
        view: Arc<dyn HistoryView>,
        boundary: EffortBoundary,
        tools: Vec<Definition>,
    ) -> Pending<'a, ResultOf<Request>> {
        Box::pin(async move {
            let mut request = self.build(view, boundary.through, tools).await?;
            request.effort = boundary.resolved;
            Ok(request)
        })
    }

    /// Prepare a smaller replacement after the provider rejected `rejected`
    /// as longer than its context. `None` means this preparation cannot
    /// produce one, and the original failure stands.
    fn build_after_overflow<'a>(
        &'a self,
        _view: Arc<dyn HistoryView>,
        _boundary: EffortBoundary,
        _tools: Vec<Definition>,
        _rejected: Arc<Request>,
    ) -> Pending<'a, ResultOf<Option<Request>>> {
        Box::pin(async { Ok(None) })
    }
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
    Retrying(Option<RetryWait>),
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

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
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
    /// The call has its outcome, either accepted as a tool entry or settled
    /// for a child call whose parent outcome is not yet recorded.
    Settled(Outcome),
}

/// One tool call in the active step, including nested calls. `parent`
/// is the enclosing call ID for a child call, `None` for a top-level
/// call from an accepted assistant entry.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(try_from = "CallLine")]
pub struct CallActivity {
    pub id: String,
    pub name: String,
    pub parent: Option<String>,
    pub state: CallState,
    pub preview: Option<String>,
}

impl CallActivity {
    /// What the call did, once it has settled.
    pub fn outcome(&self) -> Option<&Outcome> {
        match &self.state {
            CallState::Settled(outcome) => Some(outcome),
            CallState::Provisional | CallState::Accepted => None,
        }
    }
}

/// A [`CallActivity`] as clients read it, with the name of its state beside
/// the outcome.
#[derive(Deserialize)]
struct CallLine {
    id: String,
    name: String,
    parent: Option<String>,
    state: StateName,
    preview: Option<String>,
    outcome: Option<Outcome>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum StateName {
    Provisional,
    Accepted,
    Settled,
}

impl TryFrom<CallLine> for CallActivity {
    type Error = &'static str;

    fn try_from(line: CallLine) -> Result<CallActivity, Self::Error> {
        let state = match (line.state, line.outcome) {
            (StateName::Provisional, None) => CallState::Provisional,
            (StateName::Accepted, None) => CallState::Accepted,
            (StateName::Settled, Some(outcome)) => CallState::Settled(outcome),
            (StateName::Settled, None) => return Err("a settled call has no outcome"),
            (StateName::Provisional | StateName::Accepted, Some(_)) => {
                return Err("a call that has not settled has an outcome");
            }
        };
        Ok(CallActivity {
            id: line.id,
            name: line.name,
            parent: line.parent,
            state,
            preview: line.preview,
        })
    }
}

impl Serialize for CallActivity {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let state = match self.state {
            CallState::Provisional => StateName::Provisional,
            CallState::Accepted => StateName::Accepted,
            CallState::Settled(_) => StateName::Settled,
        };
        let mut line = serializer.serialize_struct("CallActivity", 6)?;
        line.serialize_field("id", &self.id)?;
        line.serialize_field("name", &self.name)?;
        line.serialize_field("parent", &self.parent)?;
        line.serialize_field("state", &state)?;
        line.serialize_field("preview", &self.preview)?;
        line.serialize_field("outcome", &self.outcome())?;
        line.end()
    }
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

/// Where a queued message waits. Steering is delivered at the active
/// turn's next step boundary; a follow-up waits for a later turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PendingKind {
    Steering,
    /// `held` is true for a follow-up paused by an interrupted or failed turn.
    FollowUp {
        held: bool,
    },
}

/// One queued message as the frontend shows it. Follow-ups are numbered
/// from 1 in queue order (`/remove-followup N`); steering is not numbered.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(try_from = "PendingLine")]
pub struct PendingInput {
    /// Names this message until it is sent or taken back. Never used again
    /// in the same session run.
    pub id: QueueId,
    pub kind: PendingKind,
    pub text: String,
    pub chips: Vec<Chip>,
}

impl PendingInput {
    /// The text as it is shown, with each chip in place of its part.
    pub fn shown(&self) -> String {
        let pieces = pieces(&self.text, &self.chips);
        pieces.iter().map(|(piece, _)| *piece).collect()
    }

    /// True for a follow-up that an interrupted or failed turn paused.
    pub fn is_held(&self) -> bool {
        matches!(self.kind, PendingKind::FollowUp { held: true })
    }

    /// True for a follow-up that waits to start a turn of its own.
    pub fn starts_a_turn(&self) -> bool {
        matches!(self.kind, PendingKind::FollowUp { held: false })
    }
}

/// A [`PendingInput`] as clients read it: the kind is a name and `held` is
/// a separate flag. Only the combinations [`PendingKind`] can hold are read.
#[derive(Deserialize)]
struct PendingLine {
    id: QueueId,
    kind: KindName,
    text: String,
    #[serde(default)]
    chips: Vec<Chip>,
    held: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum KindName {
    Steering,
    FollowUp,
}

impl TryFrom<PendingLine> for PendingInput {
    type Error = &'static str;

    fn try_from(line: PendingLine) -> Result<PendingInput, Self::Error> {
        let kind = match (line.kind, line.held) {
            (KindName::Steering, false) => PendingKind::Steering,
            (KindName::Steering, true) => return Err("steering is never held"),
            (KindName::FollowUp, held) => PendingKind::FollowUp { held },
        };
        Ok(PendingInput {
            id: line.id,
            kind,
            text: line.text,
            chips: line.chips,
        })
    }
}

impl Serialize for PendingInput {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let (kind, held) = match self.kind {
            PendingKind::Steering => (KindName::Steering, false),
            PendingKind::FollowUp { held } => (KindName::FollowUp, held),
        };
        let fields = 4 + usize::from(!self.chips.is_empty());
        let mut line = serializer.serialize_struct("PendingInput", fields)?;
        line.serialize_field("id", &self.id)?;
        line.serialize_field("kind", &kind)?;
        line.serialize_field("text", &self.text)?;
        if !self.chips.is_empty() {
            line.serialize_field("chips", &self.chips)?;
        }
        line.serialize_field("held", &held)?;
        line.end()
    }
}

pub type QueueId = u64;

/// What can be done to messages that wait. A change names each message by its
/// id. If one of them is no longer waiting, nothing is changed at all.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum QueueChange {
    /// Take them out of the queue and return their texts.
    Take { ids: Vec<QueueId> },
    /// Give them to the running turn at its next step.
    Steer { ids: Vec<QueueId> },
    /// Put a follow-up at `to`, counted from 0 among the follow-ups.
    Move { id: QueueId, to: usize },
    /// Send them as one message now, before anything else that waits. A
    /// running turn is stopped first. The queue then goes on by itself.
    Send { ids: Vec<QueueId> },
}

/// Atomic attach snapshot. `through` is the accepted maximum at capture;
/// paging is bounded by it even as live events advance past it. Steps are
/// 1-based within a turn and attempts are 1-based within a step; both are
/// 0 when idle. The partial reply, thinking and provisional tool belong
/// to the current attempt. A retry discards the failed attempt's preview.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub session: Option<SessionId>,
    pub turn: Option<TurnId>,
    pub phase: Phase,
    pub step: u64,
    pub attempt: u64,
    pub through: Pos,
    pub confirmed_through: Pos,
    pub pending_input: Vec<PendingInput>,
    /// Steering the last ended turn never delivered. It is kept until the next
    /// turn starts, so a frontend that missed the terminal live event can still
    /// restore it.
    pub ended_undelivered: Option<Undelivered>,
    pub partial_reply: String,
    pub partial_thinking: String,
    pub provisional_tool: Option<ToolPreview>,
    pub calls: Vec<CallActivity>,
    pub effort: EffortState,
}

/// What started a turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnCause {
    /// A message of the user's, typed or queued.
    Prompt,
    /// A plugin's message.
    Message,
    /// `/retry`, on the saved history, with no new record.
    Retry,
}

/// Live subscription events, delivered in session order. Reliable
/// variants are never dropped silently: on overflow the receiver gets
/// exactly one [`LiveEvent::Overflow`] and then closes. Preview
/// variants are disposable and coalesced to the latest value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LiveEvent {
    /// A turn has started. It comes before any record of the turn.
    Started {
        turn: TurnId,
        cause: TurnCause,
    },
    Accepted {
        turn: TurnId,
        #[serde(with = "shown_record")]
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
        preview: PreviewState,
    },
    /// A fresh attempt follows within the same step; the failed
    /// attempt's preview has been discarded. `attempt` is the new
    /// attempt number. With a `wait`, the request is not sent before its
    /// delay passes.
    Retrying {
        turn: TurnId,
        step: u64,
        attempt: u64,
        wait: Option<RetryWait>,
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
    /// The turn failed. `undelivered` is the steering it never delivered,
    /// in send order; it is not delivered later and the queue no longer
    /// holds it.
    Failed {
        turn: TurnId,
        fault: Fault,
        undelivered: Option<Undelivered>,
    },
    /// Queued steering/follow-up input changed. `pending_input` is the
    /// full queue: steering for the active turn first, then follow-ups
    /// waiting for a later turn.
    PendingInput {
        pending_input: Vec<PendingInput>,
    },
    Effort(EffortState),
    /// The turn was interrupted by cancellation, confirmed through
    /// `through`. `undelivered` is the steering it never delivered, in
    /// send order (see `Failed`).
    Interrupted {
        turn: TurnId,
        through: Pos,
        undelivered: Option<Undelivered>,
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

/// What a wait for the user is about, as `mote.ui.blocked` declares it. The
/// named ones are the `kind` values of the terminal protocol, OSC 7501, whose
/// list is closed. A wait need not be one of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitKind {
    Question,
    Permission,
    Auth,
    /// Anything else, which the terminal is told without a kind.
    Other,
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
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", content = "turn", rename_all = "snake_case")]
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
// Token estimation (shared with Lua via the host bindings).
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
            Entry::Message(message) => self.text(&message.for_model()),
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
                    + self.text(outcome.status.as_str())
                    + outcome
                        .images
                        .iter()
                        .map(Image::estimated_tokens)
                        .sum::<usize>()
            }
            Entry::Extension(ext) => {
                self.text(&ext.owner) + self.text(&ext.kind) + self.text(&ext.payload.to_string())
            }
        }
    }

    fn definition(&self, definition: &Definition) -> usize {
        self.text(&definition.name)
            + self.text(&definition.description)
            + self.text(&definition.schema)
    }

    fn definitions(&self, definitions: &[Definition]) -> usize {
        definitions.iter().map(|d| self.definition(d)).sum()
    }
}

// ---------------------------------------------------------------------------
// Direct model requests from Lua. The caller supplies instructions/input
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
    /// caller (Lua) may handle — billing is never silently switched.
    fn resolve(&self, alias: Option<&str>) -> ResultOf<ModelAddress>;
}

#[derive(Clone, Debug)]
pub struct DirectRequest {
    pub model: Option<String>,
    /// Optional explicit override; `None` inherits the admission-time default.
    pub effort: Option<EffortChoice>,
    pub input: Vec<Message>,
    pub tools: Vec<Definition>,
    /// See [`Request::web_search`].
    pub web_search: bool,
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
    /// The provider rejected this step's previous request as too long.
    /// `remaining_tokens` is already lowered below that request's size.
    pub overflow: bool,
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

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Lineage {
    #[serde(default)]
    pub parent: Option<SessionId>,
    #[serde(default)]
    pub forked_through: Option<Pos>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionDescriptor {
    pub id: SessionId,
    pub directory: PathBuf,
    pub lineage: Lineage,
    pub confirmed: Pos,
    /// The newest name given with `/name`. A store that lists sessions
    /// without reading them may leave this and `preview` out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The start of the first prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
    /// Unix milliseconds. Absent when the store does not record times.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<i64>,
    /// Unix milliseconds of the last saved record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OpenedSession {
    pub descriptor: SessionDescriptor,
}

pub const MODEL_OWNER: &str = "mote.model";

/// Host-owned reserved owner for confirmed effort selections. Records
/// under this owner are control state: they are never sent as model input.
pub const EFFORT_OWNER: &str = "mote.effort";
/// Kind of an [`EFFORT_OWNER`] selection record.
pub const EFFORT_KIND: &str = "selected";
/// Payload key holding the requested [`EffortChoice`] of a selection record.
pub const EFFORT_REQUESTED_KEY: &str = "requested";

/// Owner of the records that save a `persist = true` notice. Kind
/// [`NOTICE_KIND`], payload `{text, level, owner, above_group}`. The last is
/// true when the notice was printed above a group of calls still open.
pub const NOTICE_OWNER: &str = "mote.notice";
/// Kind of a saved notice record.
pub const NOTICE_KIND: &str = "notice";

/// Owner of the records that name a session. Kind [`SESSION_TITLE_KIND`],
/// payload `{title}`; the newest one counts.
pub const SESSION_OWNER: &str = "mote.session";
/// Kind of a session name record.
pub const SESSION_TITLE_KIND: &str = "title";
/// Payload key holding the name.
pub const SESSION_TITLE_KEY: &str = "title";

/// Owner of the records of commands the user ran with `!`. Kind
/// [`SHELL_KIND`], payload `{command, status, output}`. A request carries one
/// as a user message; a `!!` command is never recorded.
pub const SHELL_OWNER: &str = "mote.shell";
/// Kind of a saved shell command.
pub const SHELL_KIND: &str = "command";

/// True for host control records that must never reach a model as text.
/// Effort selections, saved notices and session names are display or
/// session state.
pub fn is_host_control(entry: &Entry) -> bool {
    matches!(
        entry,
        Entry::Extension(ext)
            if [EFFORT_OWNER, NOTICE_OWNER, SESSION_OWNER].contains(&ext.owner.as_str())
    )
}

/// Outcome of a session effort mutation. `Unchanged` appends nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EffortChange {
    Recorded(Pos),
    Unchanged,
}

/// Effort view for host surfaces: confirmed, pending and active state, the
/// capability of the current route, and what the selected choice resolves to.
#[derive(Clone, Debug, PartialEq)]
pub struct EffortStatus {
    pub state: EffortState,
    pub support: crate::effort::EffortSupport,
    pub next: ResolvedEffort,
}

/// Session- and generation-scoped effort controls shared by headless, slash,
/// Lua and key-binding surfaces. Every call re-checks its scope: a retired
/// generation or a different session fails with `Fault::StaleTurn`.
/// Controls never start a model request.
pub trait EffortControl: Send + Sync {
    fn status(&self) -> Pending<'_, ResultOf<EffortStatus>>;
    /// Strict explicit selection; unsupported levels fail before any record.
    fn set(&self, choice: EffortChoice) -> Pending<'_, ResultOf<EffortChange>>;
    /// Next supported level for the current route (session-only).
    fn cycle(&self) -> Pending<'_, ResultOf<EffortChange>>;
}

#[derive(Clone, Debug, PartialEq)]
pub struct ForkRequest {
    pub parent: SessionId,
    /// Must be a confirmed turn / complete call-group boundary.
    pub through: Pos,
    pub directory_override: Option<PathBuf>,
    /// The child's id, when the host chose it before saving the fork. A store
    /// picks one itself when this is `None`.
    pub id: Option<SessionId>,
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
    /// Newest extension record containing this payload key at or before `through`.
    fn latest(
        &self,
        id: &str,
        through: Pos,
        owner: &str,
        key: &str,
    ) -> Pending<'_, ResultOf<Option<Record>>> {
        scan_latest(self, id, through, owner, key)
    }
    fn fork(&self, req: ForkRequest) -> Pending<'_, ResultOf<SessionDescriptor>>;
    /// Append one record; returns its confirmed position.
    fn append(&self, record: Record) -> Pending<'_, ResultOf<Pos>>;
}

pub(crate) fn scan_latest<'a>(
    store: &'a (impl SessionBackend + ?Sized),
    id: &str,
    through: Pos,
    owner: &str,
    key: &str,
) -> Pending<'a, ResultOf<Option<Record>>> {
    let (id, owner, key) = (id.to_owned(), owner.to_owned(), key.to_owned());
    Box::pin(async move {
        let mut end = through;
        while end > 0 {
            let start = end.saturating_sub(63).max(1);
            let page = store.read(&id, start, end).await?;
            if page.records.len() as u64 != end - start + 1
                || page
                    .records
                    .iter()
                    .zip(start..)
                    .any(|(r, pos)| r.pos != pos)
            {
                return Err(Fault::Read(format!(
                    "incomplete history range {start}..={end}"
                )));
            }
            if let Some(record) = page.records.into_iter().rev().find(|r| matches!(&r.entry, Entry::Extension(ext) if ext.owner == owner && ext.payload.get(&key).is_some())) {
                return Ok(Some(record));
            }
            end = start - 1;
        }
        Ok(None)
    })
}

/// Opaque handle for the buffered byte store exposed to the bundled store
/// policy in Lua. Rust provides mechanism (reads, seeks via offsets,
/// appends, sync/confirmation count); Lua policy decides the layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreHandle(pub u64);

/// One file visible through [`ByteStore::list`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreFile {
    pub name: String,
    pub len: u64,
}

pub trait ByteStore: Send + Sync {
    fn root(&self) -> Option<&std::path::Path> {
        None
    }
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
    /// Append `bytes` only if the file is exactly `expected_len` bytes long,
    /// then flush durably. The length check, write and flush happen under
    /// an exclusive lock on the file, so no other writer can land between
    /// them. Returns the confirmed (contiguous) length, or `None` without
    /// writing when the file has a different length.
    fn append(
        &self,
        handle: StoreHandle,
        expected_len: u64,
        bytes: Vec<u8>,
    ) -> Pending<'_, ResultOf<Option<u64>>>;
    fn len(&self, handle: StoreHandle) -> Pending<'_, ResultOf<u64>>;
    fn close(&self, handle: StoreHandle) -> Pending<'_, ResultOf<()>>;
}

// ---------------------------------------------------------------------------
// Extension views, actions, editor and autocomplete (Phase 6A).
//
// These DTOs are the host<->frontend contract 6B consumes. Rust owns
// registration metadata, layout, focus, the composer draft/cursor/
// selection/undo and the autocomplete menu; Lua owns widget state
// and returns one declarative description per refresh (decisions
// 0026, 0048, 0049). A view snapshot's `tree` is opaque JSON to Rust:
// the frontend interprets built-in components and styled lines.
// ---------------------------------------------------------------------------

/// Scope of a named action: local to its view/component (default) or
/// global (decision 0022). Rust routes local actions only to the
/// focused component; global actions are explicit opt-ins.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionScope {
    #[default]
    Local,
    Global,
}

/// One committed `mote.ui.register_view` registration. `export` is the
/// internal render export (`view.<view_id>.render`) the host invokes
/// with kind `ViewRender`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ViewRegistration {
    pub owner: String,
    pub view_id: String,
    pub area: String,
    pub focusable: bool,
    pub when: ViewWhen,
    /// What it is told about in `ctx.data`. It is drawn again when that changes.
    pub data: Vec<ViewData>,
    pub export: String,
}

/// With which session on screen a view is drawn. Plugins hear of the open one,
/// so what they draw is about that, unless they say otherwise.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewWhen {
    /// The open session.
    #[default]
    Main,
    /// Another one in its place.
    Shown,
    Always,
}

impl ViewWhen {
    pub const NAMES: [(&str, ViewWhen); 3] = [
        ("main", ViewWhen::Main),
        ("shown", ViewWhen::Shown),
        ("always", ViewWhen::Always),
    ];

    /// `another`: a session other than the open one is on screen.
    pub fn holds(self, another: bool) -> bool {
        match self {
            ViewWhen::Main => !another,
            ViewWhen::Shown => another,
            ViewWhen::Always => true,
        }
    }
}

/// Facts about the session on screen that a view can ask for by name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewData {
    /// Whether a turn runs, since when, and the wait before a retry.
    Turn,
    /// The messages that wait.
    Queue,
    /// Whether anything is typed.
    Composer,
}

impl ViewData {
    pub const NAMES: [(&str, ViewData); 3] = [
        ("turn", ViewData::Turn),
        ("queue", ViewData::Queue),
        ("composer", ViewData::Composer),
    ];

    pub fn name(self) -> &'static str {
        let named = ViewData::NAMES.iter().find(|(_, data)| *data == self);
        named.expect("every kind has a name").0
    }
}

/// The owner of the views that Mote draws itself. No plugin can have this name.
pub const NATIVE_OWNER: &str = "mote";

/// A state of the terminal that an action's shortcut can depend on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionCondition {
    TurnActive,
    Idle,
    DraftEmpty,
    DraftPresent,
    QueuePresent,
    QueueEmpty,
    /// The transcript is the open session's.
    Main,
    /// Another session is shown in its place.
    Shown,
    /// The view the action names has rows on screen.
    ViewVisible,
}

impl ActionCondition {
    pub const NAMES: [(&str, ActionCondition); 9] = [
        ("turn_active", ActionCondition::TurnActive),
        ("idle", ActionCondition::Idle),
        ("draft_empty", ActionCondition::DraftEmpty),
        ("draft_present", ActionCondition::DraftPresent),
        ("queue_present", ActionCondition::QueuePresent),
        ("queue_empty", ActionCondition::QueueEmpty),
        ("main", ActionCondition::Main),
        ("shown", ActionCondition::Shown),
        ("view_visible", ActionCondition::ViewVisible),
    ];
}

/// What [`ActionCondition`]s are checked against when a key is pressed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ActionState {
    pub turn_active: bool,
    pub draft_present: bool,
    pub queue_present: bool,
    pub shown: bool,
    /// Owner and id of each view that has rows on screen.
    pub visible_views: Vec<(String, String)>,
}

impl ActionState {
    pub fn allows(&self, action: &ViewActionRegistration) -> bool {
        action.when.iter().all(|condition| match condition {
            ActionCondition::TurnActive => self.turn_active,
            ActionCondition::Idle => !self.turn_active,
            ActionCondition::DraftEmpty => !self.draft_present,
            ActionCondition::DraftPresent => self.draft_present,
            ActionCondition::QueuePresent => self.queue_present,
            ActionCondition::QueueEmpty => !self.queue_present,
            ActionCondition::Main => !self.shown,
            ActionCondition::Shown => self.shown,
            ActionCondition::ViewVisible => self.visible_views.iter().any(|(owner, view)| {
                *owner == action.owner && Some(view) == action.view_id.as_ref()
            }),
        })
    }
}

/// One committed `mote.ui.register_action` registration. `shortcut` is
/// the declared key binding text (frontend-owned parsing in 6B);
/// `priority` participates in shortcut-tie rules (decision 0023).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ViewActionRegistration {
    /// All must hold for its shortcut to match. Otherwise the key goes on to
    /// other actions and Mote's defaults.
    #[serde(default)]
    pub when: Vec<ActionCondition>,
    pub owner: String,
    pub action_name: String,
    pub view_id: Option<String>,
    pub scope: ActionScope,
    pub shortcut: Option<String>,
    pub priority: i64,
    pub export: String,
}

/// One rendered view returned by Lua for a refresh. `generation`
/// stamps the VM generation that produced it; `revision` increases
/// per (owner, view) so the frontend can reuse unchanged output
/// (decision 0048) and discard stale snapshots.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ViewSnapshot {
    pub owner: String,
    pub view_id: String,
    pub generation: Generation,
    pub revision: u64,
    pub tree: JsonValue,
}

/// A coalesced refresh request drained by the frontend
/// ([`RefreshRequest`]s are deduplicated per owner+view per frame).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefreshRequest {
    pub owner: String,
    pub view_id: String,
    pub generation: Generation,
}

/// The selected composer editor (role `composer.editor`): at most one
/// owner wins exclusive resolution. The frontend offers it keys
/// before global shortcuts (decision 0052); it handles or defers,
/// never edits the draft directly (decision 0026).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EditorRef {
    pub owner: String,
    pub export: String,
    /// The `presentation` table it registered to start from, if any.
    pub presentation: Option<JsonValue>,
}

/// One independent autocomplete contributor. Contributors are not
/// exclusive: several may coexist (decision 0031).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AutocompleteContributorRef {
    pub owner: String,
    pub source: String,
    pub export: String,
    /// Called only while the cursor's line holds this text before the cursor.
    pub trigger: Option<String>,
}

/// One `mote.ui.register_paste` handler. They are asked about each paste into
/// the composer until one answers: higher priority first, then in load order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PasteHandlerRef {
    pub owner: String,
    pub export: String,
    pub priority: i64,
}

/// One `mote.ui.register_tool_images` callback: rows under a call whose result
/// has images.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolImagesRef {
    pub owner: String,
    pub export: String,
}

/// One independent autocomplete filter/annotation step applied to
/// candidate suggestions before the selected ranker (decision 0031).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AutocompleteFilterRef {
    pub owner: String,
    pub export: String,
}

/// The selected autocomplete ranker (role `autocomplete.ranker`):
/// exactly one owner wins exclusive resolution and orders the
/// remaining suggestions without changing their edits (decision 0031).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AutocompleteRankerRef {
    pub owner: String,
    pub export: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_status_and_scope_labels_match_serde() {
        for status in [
            Status::Succeeded,
            Status::Rejected,
            Status::Failed,
            Status::Cancelled,
            Status::Unresolved,
        ] {
            assert_eq!(serde_json::to_value(&status).unwrap(), status.as_str());
        }

        for scope in [ToolScope::OutsideCodeMode, ToolScope::InsideCodeMode] {
            assert_eq!(serde_json::to_value(scope).unwrap(), scope.as_str());
        }
    }

    /// Clients of the remote and JSON protocols read these lines.
    #[test]
    fn a_call_is_written_with_its_state_and_outcome_side_by_side() {
        let call = |state| CallActivity {
            id: "c1".into(),
            name: "read".into(),
            parent: None,
            state,
            preview: Some("a".into()),
        };
        let open = r#"{"id":"c1","name":"read","parent":null,"state":"provisional","preview":"a","outcome":null}"#;
        let accepted = open.replace("provisional", "accepted");
        let settled = r#"{"id":"c1","name":"read","parent":null,"state":"settled","preview":"a","outcome":{"id":"c1","status":"failed","content":"no"}}"#;
        for (call, wire) in [
            (call(CallState::Provisional), open),
            (call(CallState::Accepted), accepted.as_str()),
            (
                call(CallState::Settled(Outcome::new("c1", Status::Failed, "no"))),
                settled,
            ),
        ] {
            assert_eq!(serde_json::to_string(&call).unwrap(), wire);
            assert_eq!(serde_json::from_str::<CallActivity>(wire).unwrap(), call);
        }

        let lost = open.replace("provisional", "settled");
        let early = settled.replace("settled", "accepted");
        for wire in [lost, early] {
            assert!(
                serde_json::from_str::<CallActivity>(&wire).is_err(),
                "{wire}"
            );
        }
    }

    /// Clients of the remote and JSON protocols read these lines.
    #[test]
    fn a_queued_message_is_written_with_its_kind_and_held_flag() {
        let steering = PendingInput {
            id: 1,
            kind: PendingKind::Steering,
            text: "a".into(),
            chips: vec![],
        };
        let held = PendingInput {
            id: 2,
            kind: PendingKind::FollowUp { held: true },
            text: "b".into(),
            chips: vec![],
        };
        let unheld = PendingInput {
            id: 3,
            kind: PendingKind::FollowUp { held: false },
            text: "c".into(),
            chips: vec![Chip {
                at: 0,
                len: 1,
                label: "[Image #1]".into(),
            }],
        };
        let steering_wire = r#"{"id":1,"kind":"steering","text":"a","held":false}"#;
        let held_wire = r#"{"id":2,"kind":"follow_up","text":"b","held":true}"#;
        let unheld_wire = r#"{"id":3,"kind":"follow_up","text":"c","chips":[{"at":0,"len":1,"label":"[Image #1]"}],"held":false}"#;
        for (input, wire) in [
            (steering, steering_wire),
            (held, held_wire),
            (unheld, unheld_wire),
        ] {
            assert_eq!(serde_json::to_string(&input).unwrap(), wire);
            assert_eq!(serde_json::from_str::<PendingInput>(wire).unwrap(), input);
        }
        let held_steering = steering_wire.replace("false", "true");
        assert!(serde_json::from_str::<PendingInput>(&held_steering).is_err());
    }

    #[test]
    fn only_a_follow_up_is_held_or_starts_a_turn() {
        for (kind, held, starts) in [
            (PendingKind::Steering, false, false),
            (PendingKind::FollowUp { held: true }, true, false),
            (PendingKind::FollowUp { held: false }, false, true),
        ] {
            let input = PendingInput {
                id: 1,
                kind,
                text: "a".into(),
                chips: vec![],
            };
            assert_eq!((input.is_held(), input.starts_a_turn()), (held, starts));
        }
    }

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
                thinking: String::new(),
                sources: Vec::new(),
                effort: None,
                replay: None,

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
            thinking: "provider summary".into(),
            sources: Vec::new(),
            effort: None,
            replay: None,
            text: "hi".into(),
            calls: vec![],
            usage: Some(Usage {
                input_tokens: Some(11),
                output_tokens: Some(7),
                total_tokens: Some(18),
                reasoning_tokens: None,
                cached_tokens: Some(3),
            }),
            metadata: Some(Box::new(ProviderMetadata {
                provider: "openai".into(),
                model: "gpt-x".into(),
                connection: "conn-1".into(),
                response_id: Some("resp_1".into()),
            })),
        };
        let data: ReplyData = (&reply).into();
        let back: ReplyData = serde_json::from_value(serde_json::to_value(&data).unwrap()).unwrap();
        assert_eq!(Reply::from(back), reply);
        let input = Message::Conversation(Entry::Assistant(reply.clone()));
        let wire = serde_json::to_string(&MessageData::from(&input)).unwrap();
        assert!(!wire.contains("provider summary"));
        assert!(wire.contains("hi"));
        // The entry wire form (JSONL via the Lua store policy) also
        // carries the fields when present.
        let entry: Entry =
            serde_json::from_value(serde_json::to_value(Entry::Assistant(reply.clone())).unwrap())
                .unwrap();
        assert_eq!(entry, Entry::Assistant(reply));
    }

    #[test]
    fn fault_categories_and_short_labels_cover_every_variant() {
        let faults = [
            (Fault::Busy, "busy", "busy"),
            (Fault::StaleTurn, "stale_turn", "stale turn"),
            (Fault::Cancelled, "cancelled", "interrupted"),
            (
                Fault::Invalid("bad input".into()),
                "invalid",
                "invalid: bad input",
            ),
            (
                Fault::Extension {
                    owner: "plugin".into(),
                    message: "failed".into(),
                },
                "extension",
                "extension plugin: failed",
            ),
            (
                Fault::Read("missing".into()),
                "read",
                "read failed: missing",
            ),
            (Fault::Save("disk".into()), "save", "save failed: disk"),
            (
                Fault::Model(ModelError::new(Stop::Transient)),
                "model",
                "model: transient failure",
            ),
            (Fault::Budget, "budget", "budget exhausted"),
            (
                Fault::NoModel("connect a model".into()),
                "no_model",
                "connect a model",
            ),
        ];
        for (fault, category, label) in faults {
            assert_eq!(fault.category(), category);
            assert_eq!(fault.short_label(), label);
        }
    }

    #[test]
    fn model_short_labels_cover_stop_reasons_and_sanitized_codes() {
        for (stop, label) in [
            (Stop::Transient, "model: transient failure"),
            (Stop::Failed, "model: failed"),
            (Stop::Truncated, "model: truncated response"),
            (Stop::ContextOverflow, "model: context overflow"),
            (Stop::Cancelled, "interrupted"),
            (Stop::Limit, "model: usage limit reached"),
            (Stop::AuthDenied, "model: credential denied"),
        ] {
            assert_eq!(Fault::Model(ModelError::new(stop)).short_label(), label);
        }

        let model = Fault::Model(ModelError::with_code(
            Stop::Limit,
            "usage_limit",
            "quota\u{1b}[31m exhausted",
        ));
        assert_eq!(
            model.short_label(),
            "model: usage limit reached (usage_limit)"
        );
        assert!(!model.short_label().contains('\u{1b}'));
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
            ItemData::History {
                first: 1,
                last: 2,
                prefix: None,
            },
            ItemData::History {
                first: 3,
                last: 3,
                prefix: Some("[3] ".into()),
            },
            ItemData::New {
                message: MessageData::Instruction {
                    text: "be brief".into(),
                },
            },
        ];
        for data in &items {
            let item = Item::try_from(data.clone()).unwrap();
            assert_eq!(ItemData::from(&item), *data);
        }
    }

    #[test]
    fn history_prefix_needs_a_single_entry() {
        let data = ItemData::History {
            first: 1,
            last: 2,
            prefix: Some("[1] ".into()),
        };
        assert!(matches!(Item::try_from(data), Err(Fault::Invalid(_))));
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

    #[tokio::test]
    async fn linked_token_wakes_for_any_ancestor_and_never_cancels_upwards() {
        let root = CancelToken::new();
        let turn = CancelToken::linked([root.clone()]);
        let call = CancelToken::linked([CancelToken::new(), turn.clone()]);
        // Spawned, so that only a real wakeup can finish it.
        let waiting = tokio::spawn({
            let call = call.clone();
            async move { call.cancelled().await }
        });
        tokio::task::yield_now().await;

        let sibling = CancelToken::linked([turn.clone()]);
        sibling.cancel();
        sibling.cancelled().await;
        assert_eq!(sibling.check(), Err(Fault::Cancelled));
        assert_eq!(turn.check(), Ok(()));
        tokio::task::yield_now().await;
        assert!(!waiting.is_finished());

        root.cancel();
        tokio::time::timeout(std::time::Duration::from_secs(5), waiting)
            .await
            .expect("an ancestor two levels up wakes the waiter")
            .unwrap();
        assert_eq!(call.check(), Err(Fault::Cancelled));
    }

    #[test]
    fn record_data_roundtrip_preserves_tool_children_without_leaking_them() {
        // Actual persistence path: Record -> RecordData (what
        // store.rs serializes) -> JSON -> RecordData -> Record.
        let mut parent = Outcome::new("p1", Status::Succeeded, "done");
        parent.children.push(ChildCallRecord::new(
            "p1:1",
            "read",
            "p1",
            Status::Succeeded,
        ));
        parent.children.push(ChildCallRecord::new(
            "p1:2",
            "github__edit",
            "p1",
            Status::Rejected,
        ));
        let record = Record {
            pos: 7,
            entry: Entry::Tool(parent.clone()),
        };
        let wire = serde_json::to_string(&RecordData::from(&record)).unwrap();
        assert!(
            wire.contains("\"children\""),
            "children must persist: {wire}"
        );
        assert!(
            wire.contains("p1:1") && wire.contains("github__edit"),
            "{wire}"
        );
        // Child records carry no content/args text — nothing beyond
        // id/name/parent/status can leak through this path.
        assert!(!wire.contains("\"args\""), "{wire}");
        let restored: Record = serde_json::from_str::<RecordData>(&wire).unwrap().into();
        assert_eq!(restored, record);
        // ...while the model/Lua-facing DTO still drops them.
        let dto = serde_json::to_string(&OutcomeData::from(&parent)).unwrap();
        assert!(!dto.contains("children") && !dto.contains("p1:1"), "{dto}");
        // Legacy rows without the sibling field deserialize empty.
        let legacy = r#"{"pos":7,"entry":{"kind":"tool","outcome":{"id":"p1","status":"succeeded","content":"done"}}}"#;
        let restored: Record = serde_json::from_str::<RecordData>(legacy).unwrap().into();
        match &restored.entry {
            Entry::Tool(outcome) => assert!(outcome.children.is_empty()),
            other => panic!("expected tool entry, got {other:?}"),
        }
        // ...and a call without children is written without the field.
        let wire = serde_json::to_string(&RecordData::from(&restored)).unwrap();
        assert!(!wire.contains("children"), "{wire}");
    }

    /// One entry of each kind, with every field a consumer might drop.
    fn projected_entries() -> Vec<Entry> {
        let reply = Reply {
            text: "t".into(),
            thinking: "hmm".into(),
            sources: vec![Source {
                url: "u".into(),
                title: "s".into(),
            }],
            effort: None,
            replay: Some(Box::new(ProviderReplay {
                version: 1,
                provider: "p".into(),
                connection: "c".into(),
                model: "m".into(),
                payload: vec![serde_json::json!({"a": 1})],
            })),
            calls: vec![Call {
                id: "c1".into(),
                name: "read".into(),
                args: "{}".into(),
            }],
            usage: None,
            metadata: None,
        };
        let mut outcome = Outcome::new("c1", Status::Succeeded, "done");
        outcome.children = vec![ChildCallRecord::new("c1:1", "read", "c1", Status::Failed)];
        vec![
            Entry::User(UserText::new(
                "a b".into(),
                vec![Chip {
                    at: 0,
                    len: 1,
                    label: "[x]".into(),
                }],
            )),
            Entry::Message(AgentMessage {
                from: "f".into(),
                text: "t".into(),
                display: Some(MessageDisplay::default()),
            }),
            Entry::Assistant(reply),
            Entry::Tool(outcome),
            Entry::Extension(ExtensionEntry {
                owner: "o".into(),
                kind: "k".into(),
                payload: serde_json::json!({"n": 1}),
            }),
            crate::user_shell::ShellRecord {
                command: "ls".into(),
                status: Status::Succeeded,
                output: "x".into(),
            }
            .entry(),
        ]
    }

    /// What each consumer is given: the store, the model, another program,
    /// and an entry written by itself.
    fn projections(entry: &Entry) -> [String; 4] {
        let record = Record {
            pos: 7,
            entry: entry.clone(),
        };
        let write = |value: &dyn Fn() -> serde_json::Result<String>| value().unwrap();
        [
            write(&|| serde_json::to_string(&RecordData::from(&record))),
            write(&|| {
                serde_json::to_string(&MessageData::from(&Message::Conversation(entry.clone())))
            }),
            write(&|| {
                serde_json::to_string(&LiveEvent::Accepted {
                    turn: 1,
                    record: record.clone(),
                })
            }),
            write(&|| serde_json::to_string(entry)),
        ]
    }

    /// The exact lines each consumer reads, in the order of [`projections`].
    #[test]
    fn each_consumer_reads_its_own_projection_of_an_entry() {
        let expected = [
            [
                r#"{"pos":7,"entry":{"kind":"user","text":"a b","chips":[{"at":0,"len":1,"label":"[x]"}]}}"#,
                r#"{"kind":"conversation","entry":{"kind":"user","text":"a b","chips":[{"at":0,"len":1,"label":"[x]"}]}}"#,
                r#"{"type":"accepted","turn":1,"record":{"pos":7,"entry":{"kind":"user","text":"a b","chips":[{"at":0,"len":1,"label":"[x]"}]}}}"#,
                r#"{"User":{"text":"a b","chips":[{"at":0,"len":1,"label":"[x]"}]}}"#,
            ],
            [
                r#"{"pos":7,"entry":{"kind":"user","text":"t","from":"f","display":{"status":"info","tail":false}}}"#,
                r#"{"kind":"conversation","entry":{"kind":"user","text":"t","from":"f","display":{"status":"info","tail":false}}}"#,
                r#"{"type":"accepted","turn":1,"record":{"pos":7,"entry":{"kind":"user","text":"t","from":"f","display":{"status":"info","tail":false}}}}"#,
                r#"{"Message":{"from":"f","text":"t","display":{"status":"info","tail":false}}}"#,
            ],
            [
                r#"{"pos":7,"entry":{"kind":"assistant","reply":{"text":"t","thinking":"hmm","sources":[{"url":"u","title":"s"}],"replay":{"version":1,"provider":"p","connection":"c","model":"m","payload":[{"a":1}]},"calls":[{"id":"c1","name":"read","args":"{}"}]}}}"#,
                r#"{"kind":"conversation","entry":{"kind":"assistant","reply":{"text":"t","sources":[{"url":"u","title":"s"}],"replay":{"version":1,"provider":"p","connection":"c","model":"m","payload":[{"a":1}]},"calls":[{"id":"c1","name":"read","args":"{}"}]}}}"#,
                r#"{"type":"accepted","turn":1,"record":{"pos":7,"entry":{"kind":"assistant","reply":{"text":"t","thinking":"hmm","sources":[{"url":"u","title":"s"}],"calls":[{"id":"c1","name":"read","args":"{}"}]}}}}"#,
                r#"{"Assistant":{"text":"t","thinking":"hmm","sources":[{"url":"u","title":"s"}],"replay":{"version":1,"provider":"p","connection":"c","model":"m","payload":[{"a":1}]},"calls":[{"id":"c1","name":"read","args":"{}"}]}}"#,
            ],
            [
                r#"{"pos":7,"entry":{"kind":"tool","outcome":{"id":"c1","status":"succeeded","content":"done"},"children":[{"id":"c1:1","name":"read","parent":"c1","status":"failed"}]}}"#,
                r#"{"kind":"conversation","entry":{"kind":"tool","outcome":{"id":"c1","status":"succeeded","content":"done"}}}"#,
                r#"{"type":"accepted","turn":1,"record":{"pos":7,"entry":{"kind":"tool","outcome":{"id":"c1","status":"succeeded","content":"done"},"children":[{"id":"c1:1","name":"read","parent":"c1","status":"failed"}]}}}"#,
                r#"{"Tool":{"id":"c1","status":"succeeded","content":"done","children":[{"id":"c1:1","name":"read","parent":"c1","status":"failed"}]}}"#,
            ],
            [
                r#"{"pos":7,"entry":{"kind":"extension","owner":"o","entry_kind":"k","payload":{"n":1}}}"#,
                r#"{"kind":"conversation","entry":{"kind":"extension","owner":"o","entry_kind":"k","payload":{"n":1}}}"#,
                r#"{"type":"accepted","turn":1,"record":{"pos":7,"entry":{"kind":"extension","owner":"o","entry_kind":"k","payload":{"n":1}}}}"#,
                r#"{"Extension":{"owner":"o","kind":"k","payload":{"n":1}}}"#,
            ],
            [
                r#"{"pos":7,"entry":{"kind":"extension","owner":"mote.shell","entry_kind":"command","payload":{"command":"ls","status":"succeeded","output":"x"}}}"#,
                r#"{"kind":"conversation","entry":{"kind":"user","text":"<user_shell_command>\n$ ls\nx\n</user_shell_command>"}}"#,
                r#"{"type":"accepted","turn":1,"record":{"pos":7,"entry":{"kind":"extension","owner":"mote.shell","entry_kind":"command","payload":{"command":"ls","status":"succeeded","output":"x"}}}}"#,
                r#"{"Extension":{"owner":"mote.shell","kind":"command","payload":{"command":"ls","status":"succeeded","output":"x"}}}"#,
            ],
        ];
        let entries = projected_entries();
        assert_eq!(entries.len(), expected.len());
        for (entry, expected) in entries.iter().zip(expected) {
            assert_eq!(projections(entry), expected);
        }
    }

    /// The model projection is written apart from [`Message::for_model`], so
    /// the two must agree. What is read back is what was saved.
    #[test]
    fn projections_agree_with_the_owned_conversions() {
        // With every optional field filled, and a shell run that cannot be
        // read, so that a rule added to one side alone is seen.
        let mut entries = projected_entries();
        for entry in &mut entries {
            match entry {
                Entry::Assistant(reply) => {
                    reply.effort = Some(Box::default());
                    reply.usage = Some(Usage {
                        input_tokens: Some(1),
                        ..Usage::default()
                    });
                    reply.metadata = Some(Box::new(ProviderMetadata {
                        provider: "p".into(),
                        model: "m".into(),
                        connection: "c".into(),
                        response_id: Some("r".into()),
                    }));
                }
                Entry::Tool(outcome) => {
                    outcome.images = vec![Image {
                        sha256: "h".into(),
                        media_type: "image/png".into(),
                        width: 1,
                        height: 1,
                        bytes: 1,
                        data: None,
                    }];
                }
                _ => {}
            }
        }
        entries.push(Entry::Extension(ExtensionEntry {
            owner: "mote.shell".into(),
            kind: "command".into(),
            payload: serde_json::json!({"command": 1}),
        }));
        for entry in entries {
            let message = Message::Conversation(entry.clone());
            let MessageData::Conversation { entry: sent } = MessageData::from(&message) else {
                panic!("a conversation entry stays one");
            };
            let Message::Conversation(owned) = message.for_model() else {
                panic!("a conversation entry stays one");
            };
            assert_eq!(sent, entry_data(&owned));

            let record = Record { pos: 7, entry };
            assert_eq!(Record::from(RecordData::from(&record)), record);
        }
    }

    #[test]
    fn message_data_conversion_strips_tool_children_for_models() {
        let mut parent = Outcome::new("p1", Status::Succeeded, "done");
        parent.children.push(ChildCallRecord::new(
            "p1:1",
            "read",
            "p1",
            Status::Succeeded,
        ));
        let message = Message::Conversation(Entry::Tool(parent.clone()));
        // Model/Lua DTO direction: no child records on the wire.
        let wire = serde_json::to_string(&MessageData::from(&message)).unwrap();
        assert!(
            !wire.contains("children") && !wire.contains("p1:1"),
            "{wire}"
        );
        // Lua direct-input direction: sibling children in an
        // incoming tool entry are stripped before a model sees it,
        // while the parent outcome itself is preserved.
        let incoming: MessageData = serde_json::from_str(
            r#"{"kind":"conversation","entry":{"kind":"tool","outcome":{"id":"p1","status":"succeeded","content":"done"},"children":[{"id":"p1:1","name":"read","parent":"p1","status":"succeeded"}]}}"#,
        )
        .unwrap();
        match Message::from(incoming) {
            Message::Conversation(Entry::Tool(outcome)) => {
                assert!(outcome.children.is_empty());
                assert_eq!(outcome.id, "p1");
                assert_eq!(outcome.content, "done");
                assert_eq!(outcome.status, Status::Succeeded);
            }
            other => panic!("expected tool message, got {other:?}"),
        }
        // History fidelity is untouched: the data conversion still
        // restores child records for records/frontends.
        match entry_from_data(entry_data(&Entry::Tool(parent))) {
            Entry::Tool(outcome) => assert_eq!(outcome.children.len(), 1),
            other => panic!("expected tool entry, got {other:?}"),
        }
    }

    #[test]
    fn schema_validation_accepts_rejects_and_detects_bad_schemas() {
        let schema = r#"{"type":"object","properties":{"path":{"type":"string"}},"required":["path"],"additionalProperties":false}"#;
        assert!(schema_is_valid(schema));
        assert!(validate_against_schema(schema, r#"{"path":"a.rs"}"#).is_ok());
        // Wrong type, missing required, and unexpected property
        // are all rejected by the general validator.
        assert!(validate_against_schema(schema, r#"{"path":1}"#).is_err());
        assert!(validate_against_schema(schema, "{}").is_err());
        assert!(validate_against_schema(schema, r#"{"path":"a","extra":1}"#).is_err());
        // Malformed/schema-invalid documents and args fail closed.
        assert!(!schema_is_valid("not json"));
        assert!(!schema_is_valid(r#"{"type":"nonsense"}"#));
        assert!(validate_against_schema(schema, "not json").is_err());
    }

    #[test]
    fn definition_availability_serde_default_and_skip_when_everywhere() {
        let legacy: Definition = serde_json::from_str(r#"{"name":"read","schema":"{}"}"#).unwrap();
        assert_eq!(legacy.availability, Availability::Everywhere);
        assert!(
            !serde_json::to_string(&legacy)
                .unwrap()
                .contains("availability")
        );
        let scoped =
            Definition::with_availability("codemode", "{}", Availability::OutsideCodeModeOnly);
        let wire = serde_json::to_string(&scoped).unwrap();
        assert!(wire.contains("outside_code_mode_only"), "{wire}");
        let round_trip: Definition = serde_json::from_str(&wire).unwrap();
        assert_eq!(round_trip, scoped);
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

#[cfg(test)]
mod child_account_tests {
    use super::*;

    const UNKNOWN: &str = "The outcome of an unresolved call is unknown: it may have taken effect.";

    fn parent(status: Status, children: &[(&str, Status)]) -> Outcome {
        let mut outcome = Outcome::new("p", status, "cancelled");
        for (index, (name, status)) in children.iter().enumerate() {
            outcome.children.push(ChildCallRecord::new(
                format!("p:{index}"),
                *name,
                "p",
                status.clone(),
            ));
        }
        outcome
    }

    fn accounted(status: Status, children: &[(&str, Status)]) -> (Status, String) {
        let mut outcome = parent(status, children);
        outcome.account_for_children();
        (outcome.status, outcome.content)
    }

    #[test]
    fn a_call_that_succeeded_or_never_ran_is_left_alone() {
        for status in [Status::Succeeded, Status::Rejected] {
            let ran = [("edit", Status::Unresolved), ("read", Status::Succeeded)];
            assert_eq!(
                accounted(status.clone(), &ran),
                (status, "cancelled".to_string())
            );
        }
    }

    #[test]
    fn a_call_whose_nested_calls_did_not_run_is_left_alone() {
        let skipped = [("edit", Status::Cancelled), ("shell", Status::Rejected)];
        for status in [Status::Cancelled, Status::Failed] {
            for children in [&skipped[..], &[]] {
                assert_eq!(
                    accounted(status.clone(), children),
                    (status.clone(), "cancelled".to_string())
                );
            }
        }
    }

    #[test]
    fn a_cancelled_call_names_the_nested_calls_that_ran() {
        let children = [
            ("read", Status::Succeeded),
            ("write", Status::Cancelled),
            ("shell", Status::Failed),
            ("edit", Status::Rejected),
        ];
        assert_eq!(
            accounted(Status::Cancelled, &children),
            (
                Status::Cancelled,
                "cancelled\n\nNested calls that ran: read succeeded, shell failed.".to_string()
            )
        );
    }

    #[test]
    fn a_nested_call_with_no_known_result_makes_a_cancelled_call_unresolved() {
        let children = [("read", Status::Succeeded), ("shell", Status::Unresolved)];
        let note = format!(
            "cancelled\n\nNested calls that ran: shell unresolved, read succeeded. {UNKNOWN}"
        );
        assert_eq!(
            accounted(Status::Cancelled, &children),
            (Status::Unresolved, note.clone())
        );
        // A failed call stays failed, and one that was unresolved already
        // still learns what ran.
        for status in [Status::Failed, Status::Unresolved] {
            assert_eq!(accounted(status.clone(), &children), (status, note.clone()));
        }
    }

    #[test]
    fn equal_nested_calls_are_counted_together() {
        let mut children = vec![("edit", Status::Succeeded); 300];
        children.insert(1, ("edit", Status::Failed));
        assert_eq!(
            accounted(Status::Failed, &children).1,
            "cancelled\n\nNested calls that ran: edit x300 succeeded, edit failed."
        );
    }

    #[test]
    fn a_long_list_is_cut_after_the_unresolved_calls() {
        let names: Vec<String> = (0..30).map(|n| format!("tool{n}")).collect();
        let mut children: Vec<(&str, Status)> = names
            .iter()
            .map(|name| (name.as_str(), Status::Succeeded))
            .collect();
        children.push(("shell", Status::Unresolved));
        let listed: Vec<String> = (0..19).map(|n| format!("tool{n} succeeded")).collect();
        assert_eq!(
            accounted(Status::Cancelled, &children).1,
            format!(
                "cancelled\n\nNested calls that ran: shell unresolved, {}, and 11 more calls. {UNKNOWN}",
                listed.join(", ")
            )
        );
    }

    #[test]
    fn the_list_is_all_there_is_without_content() {
        let mut outcome = parent(Status::Failed, &[("read", Status::Succeeded)]);
        outcome.content.clear();
        outcome.account_for_children();
        assert_eq!(outcome.content, "Nested calls that ran: read succeeded.");
    }
}

#[cfg(test)]
mod user_text_tests {
    use super::*;

    fn chip(at: usize, len: usize) -> Chip {
        let label = "[chip]".to_string();
        Chip { at, len, label }
    }

    #[test]
    fn chips_move_with_their_text() {
        let first = UserText::new("see a.png".to_string(), vec![chip(4, 5)]);
        let joined = UserText::join([&first, &first]);
        assert_eq!(joined.text, "see a.png\n\nsee a.png");
        assert_eq!(joined.shown(), "see [chip]\n\nsee [chip]");
        let rest = joined.part("see a.png");
        assert_eq!(
            (rest.text.as_str(), rest.shown()),
            ("see a.png", "see [chip]".into())
        );
    }

    #[test]
    fn a_saved_message_keeps_its_chips() {
        let entry = Entry::User(UserText::new("see a.png".to_string(), vec![chip(4, 5)]));
        let saved = serde_json::to_value(entry_data(&entry)).unwrap();
        assert_eq!(saved["text"], "see a.png");
        let read: EntryData = serde_json::from_value(saved).unwrap();
        assert_eq!(entry_from_data(read), entry);
    }

    #[test]
    fn a_chip_that_does_not_fit_the_text_is_left_out() {
        // Past the end, inside a character, over the one before, and too long
        // for a number.
        for chips in [
            vec![chip(2, 9)],
            vec![chip(1, 1)],
            vec![chip(usize::MAX, 2)],
        ] {
            assert_eq!(UserText::new("é a".to_string(), chips).shown(), "é a");
        }
        let overlapping = UserText::new("abcd".to_string(), vec![chip(0, 3), chip(2, 2)]);
        assert_eq!(overlapping.shown(), "[chip]d");
    }
}
