//! A session driven by another program: one JSON object per line in both
//! directions (`mote --headless --json`). The lines are documented in
//! `docs/design/session-runtime-and-agent-loop.md`.
//!
//! The program can do what the terminal can do with a session, through the
//! same [`SessionPort`], and gets the same snapshot and live events.
//! [`client`] is the other end.

use std::collections::VecDeque;
use std::future::Future;
use std::io::Write;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::contracts::{
    Fault, LiveEvent, MAX_PAGE_ENTRIES, PageData, Pos, ResultOf, SessionId, Snapshot, TurnId,
    without_replay,
};
use crate::terminal::{Attached, LiveSource, SessionPort};

pub mod client;

/// How long a stopped run may take to write what is left. A program that
/// stopped reading must not keep it alive.
const LAST_WORDS: Duration = Duration::from_secs(2);

/// What a program can ask for. A line also carries an `id`, which the answer
/// repeats.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    /// The current state. Live events follow from exactly that point on.
    Attach {},
    /// Saved records from `cursor` up to `through`.
    Page {
        through: Pos,
        #[serde(default = "first")]
        cursor: Pos,
        #[serde(default = "most")]
        limit: usize,
    },
    Prompt {
        text: String,
    },
    Steer {
        turn: TurnId,
        text: String,
    },
    FollowUp {
        text: String,
    },
    Interrupt {
        turn: TurnId,
    },
    ResumeFollowUps {},
}

fn first() -> Pos {
    1
}

fn most() -> usize {
    MAX_PAGE_ENTRIES
}

/// The session a run opened, written once before anything else.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Ready {
    pub session: Option<SessionId>,
    pub directory: Option<String>,
    pub connection: Option<String>,
    pub model: Option<String>,
    pub context_window: Option<u64>,
}

/// One line of output.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Line {
    Ready { ready: Ready },
    Event { event: LiveEvent },
    Result { id: Value, result: Value },
    Error { id: Value, error: Fault },
}

/// Lines waiting to be written. Taking events off the session must never wait
/// for the program that reads them, so this holds them, and of the previews,
/// which each contain the one before, only the newest.
#[derive(Default)]
struct Outbox {
    waiting: Mutex<(VecDeque<Line>, bool)>,
    changed: Condvar,
}

impl Outbox {
    fn push(&self, line: Line) {
        let is_preview = |line: &Line| {
            matches!(
                line,
                Line::Event {
                    event: LiveEvent::Preview { .. }
                }
            )
        };
        let mut waiting = self.waiting.lock().expect("outbox lock poisoned");
        if is_preview(&line) && waiting.0.back().is_some_and(is_preview) {
            waiting.0.pop_back();
        }
        waiting.0.push_back(line);
        self.changed.notify_one();
    }

    fn close(&self) {
        self.waiting.lock().expect("outbox lock poisoned").1 = true;
        self.changed.notify_one();
    }

    /// The next line, or `None` once closed and empty.
    fn take(&self) -> Option<Line> {
        let mut waiting = self.waiting.lock().expect("outbox lock poisoned");
        loop {
            if let Some(line) = waiting.0.pop_front() {
                return Some(line);
            }
            if waiting.1 {
                return None;
            }
            waiting = self.changed.wait(waiting).expect("outbox lock poisoned");
        }
    }
}

/// Write lines on a thread of their own: a write blocks for as long as the
/// other program does not read, and must not hold up the exit.
fn write_lines(
    outbox: Arc<Outbox>,
    mut output: impl Write + Send + 'static,
) -> oneshot::Receiver<()> {
    let (done, written) = oneshot::channel();
    std::thread::spawn(move || {
        while let Some(line) = outbox.take() {
            let mut text = serde_json::to_vec(&line).expect("a line has only JSON types");
            text.push(b'\n');
            if output
                .write_all(&text)
                .and_then(|()| output.flush())
                .is_err()
            {
                break;
            }
        }
        let _ = done.send(());
    });
    written
}

/// Passes live events on, and the answers between them. Returns how the last
/// turn it saw ended.
struct Pump {
    /// Closing it ends the pump.
    answers: mpsc::UnboundedSender<Line>,
    task: JoinHandle<ResultOf<()>>,
}

impl Pump {
    fn start(mut source: Box<dyn LiveSource>, outbox: Arc<Outbox>) -> Pump {
        let (answers, mut answered) = mpsc::unbounded_channel();
        let task = tokio::spawn(async move {
            let mut ended = Ok(());
            let mut live = true;
            loop {
                // Biased: events that already happened go out before an
                // answer, and before the end.
                let event = tokio::select! {
                    biased;
                    event = source.recv(), if live => event,
                    answer = answered.recv() => match answer {
                        Some(answer) => {
                            outbox.push(answer);
                            continue;
                        }
                        None => return ended,
                    },
                };
                let Some(event) = event else {
                    live = false;
                    continue;
                };
                match &event {
                    LiveEvent::Completed { .. } => ended = Ok(()),
                    LiveEvent::Failed { fault, .. } => ended = Err(fault.clone()),
                    LiveEvent::Interrupted { .. } => ended = Err(Fault::Cancelled),
                    LiveEvent::Overflow => {
                        ended = Err(Fault::Invalid("live events were lost".into()));
                    }
                    _ => {}
                }
                outbox.push(Line::Event { event });
            }
        });
        Pump { answers, task }
    }

    async fn finish(self) -> ResultOf<()> {
        drop(self.answers);
        self.task.await.unwrap_or(Ok(()))
    }
}

struct Server {
    port: Arc<dyn SessionPort>,
    outbox: Arc<Outbox>,
    pump: Option<Pump>,
}

impl Server {
    /// Take the current state and pass on every event after it. `answer` is
    /// written between the two.
    async fn attach(&mut self, answer: impl FnOnce(&Snapshot) -> Option<Line>) -> ResultOf<()> {
        if let Some(pump) = self.pump.take() {
            let _ = pump.finish().await;
        }
        let Attached { snapshot, source } = self.port.attach().await?;
        if let Some(line) = answer(&snapshot) {
            self.outbox.push(line);
        }
        self.pump = Some(Pump::start(source, Arc::clone(&self.outbox)));
        Ok(())
    }

    async fn answer(&mut self, line: &str) {
        let mut id = Value::Null;
        let action = serde_json::from_str::<Value>(line)
            .and_then(|mut request| {
                if let Some(fields) = request.as_object_mut() {
                    id = fields.remove("id").unwrap_or_default();
                }
                serde_json::from_value::<Action>(request)
            })
            .map_err(|error| Fault::Invalid(error.to_string()));
        let answered = match action {
            Ok(Action::Attach {}) => {
                let id = id.clone();
                self.attach(|snapshot| {
                    let result = json!(snapshot);
                    Some(Line::Result { id, result })
                })
                .await
                .map(|()| None)
            }
            Ok(action) => self.act(action).await.map(Some),
            Err(fault) => Err(fault),
        };
        match answered {
            Ok(None) => {}
            Ok(Some(result)) => self.reply(Line::Result { id, result }),
            Err(error) => self.reply(Line::Error { id, error }),
        }
    }

    /// Write an answer after every event that came before it.
    fn reply(&self, line: Line) {
        match &self.pump {
            Some(pump) => {
                let _ = pump.answers.send(line);
            }
            None => self.outbox.push(line),
        }
    }

    async fn act(&self, action: Action) -> ResultOf<Value> {
        let port = &self.port;
        let reply = match action {
            Action::Attach {} => unreachable!("answered by the caller"),
            Action::Page {
                through,
                cursor,
                limit,
            } => {
                let session = port.session_id();
                let mut page = port.page(session, through, cursor, limit).await?;
                page.records.iter_mut().for_each(without_replay);
                return Ok(json!(PageData::from(&page)));
            }
            Action::ResumeFollowUps {} => {
                port.resume_followups().await?;
                return Ok(json!({}));
            }
            Action::Prompt { text } => port.prompt(text).await?,
            Action::Steer { turn, text } => port.steer(turn, text).await?,
            Action::FollowUp { text } => port.followup(text).await?,
            Action::Interrupt { turn } => port.interrupt(turn).await?,
        };
        Ok(json!(reply))
    }

    /// Wait until no turn runs and none is about to start.
    async fn settled(&self) -> ResultOf<()> {
        loop {
            let Attached {
                snapshot,
                mut source,
            } = self.port.attach().await?;
            if snapshot.turn.is_none() && snapshot.pending_input.iter().all(|input| input.held) {
                return Ok(());
            }
            loop {
                match source.recv().await {
                    Some(
                        LiveEvent::Completed { .. }
                        | LiveEvent::Failed { .. }
                        | LiveEvent::Interrupted { .. }
                        | LiveEvent::PendingInput { .. }
                        | LiveEvent::Overflow,
                    ) => break,
                    Some(_) => {}
                    None => return Ok(()),
                }
            }
        }
    }

    async fn interrupt(&self) {
        if let Ok(Attached { snapshot, .. }) = self.port.attach().await
            && let Some(turn) = snapshot.turn
        {
            // Refused while the last step is being saved, which then finishes.
            let _ = self.port.interrupt(turn).await;
        }
    }
}

/// What a run does.
pub enum Work {
    /// Follow requests, one per line, until they end.
    Requests(mpsc::Receiver<String>),
    /// Run one prompt and write its events.
    Prompt(String),
}

/// Drive the session behind `port`, writing to `output`. When the requests
/// end, what was asked for is finished first. `stop` interrupts the turn
/// instead; its end is still written.
///
/// Fails if a single prompt did. With requests, the other program has seen
/// every failure as an event or an answer.
pub async fn serve(
    port: Arc<dyn SessionPort>,
    work: Work,
    output: impl Write + Send + 'static,
    stop: impl Future<Output = ()>,
) -> ResultOf<()> {
    let outbox = Arc::new(Outbox::default());
    let written = write_lines(Arc::clone(&outbox), output);
    let shown = port.session_appearance();
    outbox.push(Line::Ready {
        ready: Ready {
            session: port.session_id(),
            directory: shown.cwd,
            connection: shown.provider,
            model: shown.model,
            context_window: shown.context_window,
        },
    });
    let mut server = Server {
        port,
        outbox: Arc::clone(&outbox),
        pump: None,
    };
    let single = matches!(work, Work::Prompt(_));
    let worked = async {
        match work {
            Work::Requests(mut requests) => {
                while let Some(line) = requests.recv().await {
                    if !line.trim().is_empty() {
                        server.answer(&line).await;
                    }
                }
            }
            Work::Prompt(text) => {
                server.attach(|_| None).await?;
                server.act(Action::Prompt { text }).await?;
            }
        }
        server.settled().await
    };
    let worked = tokio::select! {
        worked = worked => Some(worked),
        () = stop => None,
    };
    let stopped = worked.is_none();
    if stopped {
        server.interrupt().await;
        server.settled().await?;
    }
    let ended = match server.pump.take() {
        Some(pump) => pump.finish().await,
        None => Ok(()),
    };
    outbox.close();
    if stopped {
        let _ = tokio::time::timeout(LAST_WORDS, written).await;
        return Err(Fault::Cancelled);
    }
    let _ = written.await;
    worked.unwrap_or(Ok(()))?;
    if single { ended } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{
        CallActivity, CallState, ModelError, Outcome, PendingInput, PendingKind, Phase, Preview,
        Status, Stop, ToolPreview, Undelivered,
    };

    fn preview(text: &str) -> LiveEvent {
        LiveEvent::Preview {
            turn: 1,
            step: 1,
            attempt: 1,
            preview: Preview::Text(text.into()),
        }
    }

    /// A reader that stalls costs one preview, not one per update.
    #[test]
    fn waiting_previews_are_replaced_and_nothing_else_is() {
        let outbox = Outbox::default();
        let confirmed = LiveEvent::Confirmed {
            turn: 1,
            through: 2,
        };
        let events = [
            preview("a"),
            preview("a b"),
            confirmed.clone(),
            confirmed.clone(),
            preview("c"),
            preview("c d"),
        ];
        for event in events {
            outbox.push(Line::Event { event });
        }
        outbox.close();
        let written: Vec<Line> = std::iter::from_fn(|| outbox.take()).collect();
        let expected = [preview("a b"), confirmed.clone(), confirmed, preview("c d")];
        assert_eq!(written, expected.map(|event| Line::Event { event }));
    }

    #[test]
    fn every_kind_of_event_reads_back_as_written() {
        let call = CallActivity {
            id: "c1".into(),
            name: "shell".into(),
            parent: Some("c0".into()),
            state: CallState::Settled,
            preview: Some("running".into()),
            outcome: Some(Outcome::new("c1", Status::Failed, "no")),
        };
        let input = PendingInput {
            kind: PendingKind::FollowUp,
            text: "later".into(),
            held: true,
        };
        let undelivered = Some(Undelivered::new(vec!["steer".into()]));
        let faults = [
            Fault::Busy,
            Fault::StaleTurn,
            Fault::Cancelled,
            Fault::Budget,
            Fault::Invalid("why".into()),
            Fault::extension("owner", "why"),
            Fault::Read("why".into()),
            Fault::Save("why".into()),
            Fault::Model(ModelError::with_code(Stop::Limit, "code", "why").with_http_status(429)),
        ];
        let mut events: Vec<LiveEvent> = faults
            .into_iter()
            .map(|fault| LiveEvent::Failed {
                turn: 1,
                fault,
                undelivered: undelivered.clone(),
            })
            .collect();
        events.extend([
            LiveEvent::Preview {
                turn: 1,
                step: 1,
                attempt: 1,
                preview: Preview::Tool(ToolPreview::new("edit", "{\"path")),
            },
            LiveEvent::Retrying {
                turn: 1,
                step: 1,
                attempt: 2,
            },
            LiveEvent::Call {
                turn: 1,
                step: 1,
                attempt: 1,
                call: call.clone(),
            },
            LiveEvent::PendingInput {
                pending_input: vec![input.clone()],
            },
            LiveEvent::Effort(Default::default()),
            LiveEvent::Interrupted {
                turn: 1,
                through: 3,
                undelivered: undelivered.clone(),
            },
            LiveEvent::Overflow,
        ]);
        for event in events {
            let line = Line::Event { event };
            let text = serde_json::to_string(&line).unwrap();
            assert_eq!(serde_json::from_str::<Line>(&text).unwrap(), line, "{text}");
        }
        let snapshot = Snapshot {
            session: Some("s".into()),
            turn: Some(1),
            phase: Phase::Executing,
            step: 1,
            attempt: 1,
            through: 3,
            confirmed_through: 2,
            pending_input: vec![input],
            ended_undelivered: undelivered,
            partial_reply: "so far".into(),
            provisional_tool: Some(ToolPreview::new("edit", "{")),
            calls: vec![call],
            effort: Default::default(),
        };
        let text = serde_json::to_string(&snapshot).unwrap();
        assert_eq!(serde_json::from_str::<Snapshot>(&text).unwrap(), snapshot);
    }
}
