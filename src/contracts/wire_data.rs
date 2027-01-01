//! Owned data shapes and projections at storage, Lua, and model boundaries.

use super::*;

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
pub(super) mod shown_record {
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
