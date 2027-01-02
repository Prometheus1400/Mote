//! Turn events for Lua (`mote.on`): what the session announces to its live
//! subscribers, as small payloads. Listeners run later, but hear of a reply
//! before its calls run (`Loaded::events_heard`). `tool_result_accepted` is
//! separate, because the turn waits for its listeners (`src/clients/local.rs`).

use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde_json::{Value, json};

use crate::agent::model_retry::retry_reason;
use crate::call_arguments::event_argument;
use crate::contracts::{Call, Entry, LiveEvent, TurnCause, TurnId, Usage};
use crate::extensions::host::Loaded;
use crate::session::LiveHook;

pub const TURN_STARTED: &str = "turn_started";
pub const REPLY_ACCEPTED: &str = "reply_accepted";
pub const STEP_RETRYING: &str = "step_retrying";
pub const TURN_ENDED: &str = "turn_ended";
pub const QUEUE_CHANGED: &str = "queue_changed";

/// The turn being counted.
struct Turn {
    id: TurnId,
    cause: TurnCause,
    /// Whether `turn_started` has been published. It waits for the record that
    /// started the turn, which a retry does not have.
    told: bool,
    started: Instant,
    steps: u64,
    tools: u64,
    usage: Option<Usage>,
}

/// Publish turn events of one session to the plugins in `loaded`.
pub fn hook(loaded: &Arc<Loaded>) -> LiveHook {
    // Weak: a session that is still closing must not keep an old VM alive.
    let loaded = Arc::downgrade(loaded);
    let current = Mutex::new(None);
    Arc::new(move |event| {
        let Some(loaded) = loaded.upgrade() else {
            return;
        };
        let argument = |call: &Call| {
            let kind = loaded.tool_display(&call.name).and_then(|it| it.kind);
            event_argument(call, kind.map(|kind| kind.as_str()))
        };
        let mut current = current.lock().expect("turn event lock poisoned");
        if let Some((name, payload)) = translate(&mut current, event, argument) {
            loaded.publish(name, payload);
        }
    })
}

/// `argument` gives the field and text that say what a call is about.
fn translate(
    current: &mut Option<Turn>,
    event: &LiveEvent,
    argument: impl Fn(&Call) -> Option<(&'static str, String)>,
) -> Option<(&'static str, Value)> {
    match event {
        LiveEvent::Started { turn, cause } => {
            let told = *cause == TurnCause::Retry;
            *current = Some(Turn {
                id: *turn,
                cause: *cause,
                told,
                started: Instant::now(),
                steps: 0,
                tools: 0,
                usage: None,
            });
            told.then(|| (TURN_STARTED, json!({ "turn": turn, "cause": cause })))
        }
        // A record added while no turn runs is turn 0, which is never counted.
        LiveEvent::Accepted { turn, record } => match &record.entry {
            Entry::User(_) | Entry::Message(_) => {
                let known = current.as_mut().filter(|known| known.id == *turn)?;
                // Steering and later messages join the turn that is running.
                if std::mem::replace(&mut known.told, true) {
                    return None;
                }
                let mut payload = json!({ "turn": turn, "cause": known.cause, "pos": record.pos });
                match &record.entry {
                    Entry::Message(message) => {
                        payload["text"] = json!(message.text);
                        payload["from"] = json!(message.from);
                    }
                    Entry::User(text) => payload["text"] = json!(text.text),
                    _ => {}
                }
                Some((TURN_STARTED, payload))
            }
            Entry::Assistant(reply) => {
                let known = current.as_mut().filter(|known| known.id == *turn)?;
                known.steps += 1;
                if let Some(usage) = &reply.usage {
                    add(known.usage.get_or_insert_default(), usage);
                }
                let calls: Vec<Value> = reply
                    .calls
                    .iter()
                    .map(|call| {
                        let mut shown = json!({ "id": call.id, "name": call.name });
                        if let Some((field, text)) = argument(call) {
                            shown[field] = json!(text);
                        }
                        shown
                    })
                    .collect();
                let mut payload = json!({
                    "turn": turn,
                    "step": known.steps,
                    "pos": record.pos,
                    "calls": calls,
                });
                set(&mut payload, "usage", reply.usage.as_ref());
                set(&mut payload, "turn_usage", known.usage.as_ref());
                set(
                    &mut payload,
                    "model",
                    reply.metadata.as_ref().map(|from| &from.model),
                );
                Some((REPLY_ACCEPTED, payload))
            }
            Entry::Tool(_) => {
                current.as_mut().filter(|known| known.id == *turn)?.tools += 1;
                None
            }
            Entry::Extension(_) => None,
        },
        LiveEvent::Retrying {
            turn,
            step,
            attempt,
            wait,
        } => {
            let mut payload = json!({ "turn": turn, "step": step, "attempt": attempt });
            if let Some(wait) = wait {
                payload["reason"] = json!(retry_reason(wait));
                payload["max_attempts"] = json!(wait.max_attempts);
                payload["delay_ms"] = json!(wait.delay.as_millis() as u64);
            }
            Some((STEP_RETRYING, payload))
        }
        LiveEvent::PendingInput { pending_input } => {
            Some((QUEUE_CHANGED, json!({ "items": pending_input })))
        }
        LiveEvent::Completed { turn, .. } => end(current, *turn, "completed", None),
        LiveEvent::Interrupted { turn, .. } => end(current, *turn, "interrupted", None),
        LiveEvent::Failed { turn, fault, .. } => {
            end(current, *turn, "failed", Some(format!("{fault:?}")))
        }
        _ => None,
    }
}

fn end(
    current: &mut Option<Turn>,
    turn: TurnId,
    status: &str,
    error: Option<String>,
) -> Option<(&'static str, Value)> {
    // Nothing has been heard of a turn whose first record was refused.
    let known = current.take_if(|known| known.id == turn && known.told)?;
    let mut payload = json!({
        "turn": turn,
        "status": status,
        "elapsed_ms": known.started.elapsed().as_millis() as u64,
        "steps": known.steps,
        "tools": known.tools,
    });
    set(&mut payload, "usage", known.usage.as_ref());
    if let Some(error) = error {
        payload["error"] = Value::String(error);
    }
    Some((TURN_ENDED, payload))
}

/// Add an optional field. A missing one stays absent, so Lua sees `nil`.
fn set<T: serde::Serialize>(payload: &mut Value, name: &str, value: Option<&T>) {
    if let Some(value) = value {
        payload[name] = json!(value);
    }
}

/// Counters a provider leaves out stay absent instead of reading as zero.
fn add(total: &mut Usage, usage: &Usage) {
    for (total, more) in [
        (&mut total.input_tokens, usage.input_tokens),
        (&mut total.output_tokens, usage.output_tokens),
        (&mut total.total_tokens, usage.total_tokens),
        (&mut total.reasoning_tokens, usage.reasoning_tokens),
        (&mut total.cached_tokens, usage.cached_tokens),
    ] {
        if let Some(more) = more {
            *total = Some(total.unwrap_or(0) + more);
        }
    }
}
