//! A session driven by another program: one JSON object per line in both
//! directions (`mote --headless --json`). The lines are documented in
//! `docs/design/session-runtime-and-agent-loop.md`.
//!
//! The program can do what the terminal can do with a session, through the
//! same [`SessionPort`], and gets the same snapshot and live events.
//! [`client`] is the other end.

use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::io::{self, Write};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio::task::{JoinError, JoinHandle};

use crate::contracts::{
    Chip, Fault, LiveEvent, MAX_PAGE_ENTRIES, PageData, Pos, QueueChange, ResultOf, SessionId,
    Snapshot, TurnId, UserText, without_replay,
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
    /// The current state. Live events follow from exactly that point on. Each
    /// event of a numbered stream carries its number. Attaching again with the
    /// same number, or without one, replaces that stream only.
    Attach {
        #[serde(default)]
        stream: Option<u64>,
    },
    /// End a numbered stream.
    Detach {
        stream: u64,
    },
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
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        chips: Vec<Chip>,
    },
    Steer {
        turn: TurnId,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        chips: Vec<Chip>,
    },
    FollowUp {
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        chips: Vec<Chip>,
    },
    Interrupt {
        turn: TurnId,
    },
    ResumeFollowUps {},
    /// The messages that wait.
    Queue {},
    /// Change them, by their ids.
    ChangeQueue {
        change: QueueChange,
    },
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
    Ready {
        ready: Ready,
    },
    Event {
        event: LiveEvent,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stream: Option<u64>,
    },
    Result {
        id: Value,
        result: Value,
    },
    Error {
        id: Value,
        error: Fault,
    },
}

/// Lines waiting to be written. Taking events off the session must never wait
/// for the program that reads them, so this holds them, and of each stream's
/// previews, which each contain the one before, only the newest.
#[derive(Default)]
struct Outbox {
    queue: Mutex<Queue>,
    changed: Condvar,
}

#[derive(Default)]
struct Queue {
    lines: VecDeque<Line>,
    /// No line is added after this.
    closed: bool,
    /// A reader has had to wait for a line.
    #[cfg(test)]
    waited: bool,
}

impl Outbox {
    fn push(&self, line: Line) {
        // The stream of a preview.
        let preview = |line: &Line| match line {
            Line::Event {
                event: LiveEvent::Preview { .. },
                stream,
            } => Some(*stream),
            _ => None,
        };
        let mut queue = self.lock();
        if queue.closed {
            return;
        }
        if let Some(stream) = preview(&line) {
            let newest = queue.lines.iter().rev().map(preview);
            let mut newest = newest.take_while(Option::is_some);
            if let Some(back) = newest.position(|of| of == Some(stream)) {
                let old = queue.lines.len() - 1 - back;
                queue.lines.remove(old);
            }
        }
        queue.lines.push_back(line);
        self.changed.notify_one();
    }

    fn close(&self) {
        self.lock().closed = true;
        self.changed.notify_one();
    }

    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().expect("outbox lock poisoned")
    }

    /// Write lines to `output` until the outbox is closed and empty.
    fn write_to(&self, mut output: impl Write) -> io::Result<()> {
        while let Some(line) = self.take() {
            let mut text = serde_json::to_vec(&line).expect("a line has only JSON types");
            text.push(b'\n');
            output.write_all(&text)?;
            output.flush()?;
        }
        Ok(())
    }

    /// The next line, or `None` once closed and empty.
    fn take(&self) -> Option<Line> {
        let mut queue = self.lock();
        loop {
            if let Some(line) = queue.lines.pop_front() {
                return Some(line);
            }
            if queue.closed {
                return None;
            }
            #[cfg(test)]
            {
                queue.waited = true;
                self.changed.notify_all();
            }
            queue = self.changed.wait(queue).expect("outbox lock poisoned");
        }
    }

    /// The lock is released only as the reader starts to wait, so `waited` is
    /// seen once it does.
    #[cfg(test)]
    fn wait_for_the_reader(&self) {
        let queue = self.lock();
        drop(
            self.changed
                .wait_while(queue, |queue| !queue.waited)
                .unwrap(),
        );
    }
}

/// The thread that writes the outbox. It has its own because a write blocks for
/// as long as the other program does not read, and must not hold up the exit.
/// Dropping this closes the outbox, so the thread ends however the run does.
struct Writer {
    outbox: Arc<Outbox>,
    written: oneshot::Receiver<io::Result<()>>,
}

impl Writer {
    fn start(output: impl Write + Send + 'static) -> Writer {
        let outbox = Arc::new(Outbox::default());
        let lines = Arc::clone(&outbox);
        let (done, written) = oneshot::channel();
        std::thread::spawn(move || {
            let result = lines.write_to(output);
            // Nothing will write what is queued after a failure.
            lines.close();
            // No one asks once the run is abandoned.
            let _ = done.send(result);
        });
        Writer { outbox, written }
    }

    /// Write what is queued, then end the thread. Fails if a line could not be
    /// written, now or earlier.
    async fn drain(mut self) -> io::Result<()> {
        self.outbox.close();
        (&mut self.written)
            .await
            .unwrap_or_else(|_| Err(io::Error::other("the writer stopped early")))
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.outbox.close();
    }
}

/// Passes live events on, and the answers between them. Returns how the last
/// turn it saw ended.
struct Pump {
    /// Closing it ends the pump.
    answers: mpsc::UnboundedSender<Line>,
    task: JoinHandle<ResultOf<()>>,
}

impl Pump {
    fn start(mut source: Box<dyn LiveSource>, stream: Option<u64>, outbox: Arc<Outbox>) -> Pump {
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
                outbox.push(Line::Event { event, stream });
            }
        });
        Pump { answers, task }
    }

    /// Pass on what is left and end. The inner result is how the last turn
    /// ended; the outer one fails if events may have been lost.
    async fn finish(self) -> Result<ResultOf<()>, JoinError> {
        drop(self.answers);
        self.task.await
    }
}

struct Server {
    port: Arc<dyn SessionPort>,
    writer: Writer,
    pumps: BTreeMap<Option<u64>, Pump>,
    /// The first pump that failed.
    lost: Option<JoinError>,
}

/// What a finished server has to report.
struct Finished {
    /// How the last turn of the first stream ended.
    turn: ResultOf<()>,
    /// Whether every line owed to the program was written.
    delivered: Result<(), ServeError>,
}

impl Server {
    /// Take the current state and pass on every event after it. `answer` is
    /// written between the two.
    async fn attach(
        &mut self,
        stream: Option<u64>,
        answer: impl FnOnce(&Snapshot) -> Option<Line>,
    ) -> ResultOf<()> {
        self.detach(stream).await;
        let Attached { snapshot, source } = self.port.attach().await?;
        if let Some(line) = answer(&snapshot) {
            self.writer.outbox.push(line);
        }
        let pump = Pump::start(source, stream, Arc::clone(&self.writer.outbox));
        self.pumps.insert(stream, pump);
        Ok(())
    }

    async fn detach(&mut self, stream: Option<u64>) {
        if let Some(pump) = self.pumps.remove(&stream)
            && let Err(error) = pump.finish().await
        {
            self.lost.get_or_insert(error);
        }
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
            Ok(Action::Attach { stream }) => {
                let id = id.clone();
                self.attach(stream, |snapshot| {
                    let result = json!(snapshot);
                    Some(Line::Result { id, result })
                })
                .await
                .map(|()| None)
            }
            Ok(Action::Detach { stream }) => {
                self.detach(Some(stream)).await;
                Ok(Some(json!({})))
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
        match self.pumps.get(&None) {
            Some(pump) => {
                // A pump that is gone has panicked, which `finish` reports.
                let _ = pump.answers.send(line);
            }
            None => self.writer.outbox.push(line),
        }
    }

    async fn act(&self, action: Action) -> ResultOf<Value> {
        let port = &self.port;
        let reply = match action {
            Action::Attach { .. } | Action::Detach { .. } => {
                unreachable!("answered by the caller")
            }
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
            Action::Queue {} => return Ok(json!(port.queue())),
            Action::ChangeQueue { change } => {
                return Ok(json!(port.change_queue(change).await?));
            }
            Action::Prompt { text, chips } => port.prompt(UserText::new(text, chips)).await?,
            Action::Steer { turn, text, chips } => {
                port.steer(turn, UserText::new(text, chips)).await?
            }
            Action::FollowUp { text, chips } => port.followup(UserText::new(text, chips)).await?,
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

    /// Write what every stream has left and end the writer.
    async fn finish(mut self) -> Finished {
        let first = match self.pumps.remove(&None) {
            Some(pump) => pump.finish().await,
            None => Ok(Ok(())),
        };
        let turn = first.unwrap_or_else(|error| {
            self.lost.get_or_insert(error);
            Ok(())
        });
        for pump in std::mem::take(&mut self.pumps).into_values() {
            if let Err(error) = pump.finish().await {
                self.lost.get_or_insert(error);
            }
        }
        let written = self.writer.drain().await;
        let delivered = match self.lost {
            Some(error) => Err(ServeError::Events(error)),
            None => written.map_err(ServeError::Output),
        };
        Finished { turn, delivered }
    }
}

/// What a run does.
pub enum Work {
    /// Follow requests, one per line, until they end.
    Requests(mpsc::Receiver<String>),
    /// Run one prompt and write its events.
    Prompt(String),
}

/// Why a run did not succeed.
#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    /// The session failed, or the single prompt's turn did.
    #[error("the run failed ({})", .0.category())]
    Session(Fault),
    /// A line could not be written.
    #[error("cannot write the output")]
    Output(#[source] io::Error),
    /// A task that passes on live events stopped early.
    #[error("cannot pass on the session's events")]
    Events(#[source] JoinError),
}

impl From<Fault> for ServeError {
    fn from(fault: Fault) -> ServeError {
        ServeError::Session(fault)
    }
}

/// Drive the session behind `port`, writing to `output`. When the requests
/// end, what was asked for is finished first. `stop` interrupts the turn
/// instead; its end is still written.
///
/// Fails if a single prompt did, or if output was lost. With requests, the
/// other program has seen every other failure as an event or an answer. A
/// failure of the session or the turn is reported before lost output, and a
/// stopped run is reported as cancelled whatever it could still write.
pub async fn serve(
    port: Arc<dyn SessionPort>,
    work: Work,
    output: impl Write + Send + 'static,
    stop: impl Future<Output = ()>,
) -> Result<(), ServeError> {
    let writer = Writer::start(output);
    let shown = port.session_appearance();
    writer.outbox.push(Line::Ready {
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
        writer,
        pumps: BTreeMap::new(),
        lost: None,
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
                server.attach(None, |_| None).await?;
                let chips = Vec::new();
                server.act(Action::Prompt { text, chips }).await?;
            }
        }
        server.settled().await
    };
    let worked = tokio::select! {
        worked = worked => Some(worked),
        () = stop => None,
    };
    let stopped = worked.is_none();
    // What is queued is written even if the session does not settle.
    let worked = match worked {
        Some(worked) => worked,
        None => {
            server.interrupt().await;
            server.settled().await
        }
    };
    if stopped {
        let _ = tokio::time::timeout(LAST_WORDS, server.finish()).await;
        worked?;
        return Err(Fault::Cancelled.into());
    }
    let Finished { turn, delivered } = server.finish().await;
    worked?;
    if single {
        turn?;
    }
    delivered
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::CommandDefinition;
    use crate::contracts::InvokeOutcome;
    use crate::contracts::{
        CallActivity, CallState, ControlReply, ModelError, Outcome, Page, Pending, PendingInput,
        PendingKind, Phase, Preview, PreviewState, Status, Stop, ToolPreview, Undelivered,
    };

    fn preview(text: &str) -> LiveEvent {
        LiveEvent::Preview {
            turn: 1,
            step: 1,
            attempt: 1,
            preview: Preview::Text(text.into()).into(),
        }
    }

    /// Output that disconnects its channel when the writer thread drops it.
    struct Held {
        _released: std::sync::mpsc::Sender<()>,
    }

    impl Write for Held {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn dropping_the_writer_wakes_its_idle_thread() {
        let (held, released) = std::sync::mpsc::channel();
        let writer = Writer::start(Held { _released: held });
        writer.outbox.wait_for_the_reader();
        drop(writer);
        assert_eq!(
            released.recv_timeout(Duration::from_secs(10)),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        );
    }

    /// Output that fails, so the writer gives up.
    struct Broken;

    impl Write for Broken {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// A session that takes a prompt and whose live events panic.
    struct Panicking;

    impl LiveSource for Panicking {
        fn recv(&mut self) -> Pending<'_, Option<LiveEvent>> {
            panic!("a broken event source")
        }
    }

    impl SessionPort for Panicking {
        fn attach(&self) -> Pending<'_, ResultOf<Attached>> {
            Box::pin(async {
                let snapshot = Snapshot {
                    session: None,
                    turn: None,
                    phase: Phase::Idle,
                    step: 0,
                    attempt: 0,
                    through: 0,
                    confirmed_through: 0,
                    pending_input: Vec::new(),
                    ended_undelivered: None,
                    partial_reply: String::new(),
                    partial_thinking: String::new(),
                    provisional_tool: None,
                    calls: Vec::new(),
                    effort: Default::default(),
                };
                let source = Box::new(Panicking);
                Ok(Attached { snapshot, source })
            })
        }

        fn prompt(&self, _: UserText) -> Pending<'_, ResultOf<ControlReply>> {
            Box::pin(async { Ok(ControlReply::Started(1)) })
        }

        fn page(
            &self,
            _: Option<SessionId>,
            _: Pos,
            _: Pos,
            _: usize,
        ) -> Pending<'_, ResultOf<Page>> {
            unreachable!("`serve` does not call this")
        }

        fn invoke(&self, _: &str, _: Vec<String>) -> Pending<'_, ResultOf<InvokeOutcome>> {
            unreachable!("`serve` does not call this")
        }

        fn command_definitions(&self) -> Pending<'_, ResultOf<Vec<CommandDefinition>>> {
            unreachable!("`serve` does not call this")
        }

        fn complete_argument(
            &self,
            _: &str,
            _: &str,
            _: Vec<String>,
        ) -> Pending<'_, ResultOf<Vec<String>>> {
            unreachable!("`serve` does not call this")
        }

        fn ui_command(
            &self,
            _: &str,
            _: Vec<String>,
            _: String,
        ) -> Pending<'_, ResultOf<Option<String>>> {
            unreachable!("`serve` does not call this")
        }

        fn steer(&self, _: TurnId, _: UserText) -> Pending<'_, ResultOf<ControlReply>> {
            unreachable!("`serve` does not call this")
        }

        fn followup(&self, _: UserText) -> Pending<'_, ResultOf<ControlReply>> {
            unreachable!("`serve` does not call this")
        }

        fn interrupt(&self, _: TurnId) -> Pending<'_, ResultOf<ControlReply>> {
            unreachable!("`serve` does not call this")
        }

        fn resume_followups(&self) -> Pending<'_, ResultOf<()>> {
            unreachable!("`serve` does not call this")
        }
    }

    #[tokio::test]
    async fn events_lost_to_a_panic_fail_the_run() {
        let work = Work::Prompt("hello".into());
        let ended = serve(
            Arc::new(Panicking),
            work,
            std::io::sink(),
            std::future::pending(),
        )
        .await;
        assert!(
            matches!(&ended, Err(ServeError::Events(error)) if error.is_panic()),
            "{ended:?}"
        );
    }

    #[tokio::test]
    async fn a_writer_that_gave_up_queues_nothing_more() {
        let mut writer = Writer::start(Broken);
        let line = Line::Event {
            event: preview("a"),
            stream: None,
        };
        writer.outbox.push(line.clone());
        assert!((&mut writer.written).await.unwrap().is_err());
        writer.outbox.push(line);
        assert!(writer.outbox.lock().lines.is_empty());
    }

    #[test]
    fn a_closed_outbox_takes_nothing_more() {
        let outbox = Outbox::default();
        outbox.close();
        outbox.push(Line::Event {
            event: preview("late"),
            stream: None,
        });
        assert_eq!(outbox.take(), None);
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
            outbox.push(Line::Event {
                event,
                stream: None,
            });
        }
        outbox.close();
        let written: Vec<Line> = std::iter::from_fn(|| outbox.take()).collect();
        let expected = [preview("a b"), confirmed.clone(), confirmed, preview("c d")];
        assert_eq!(
            written,
            expected.map(|event| Line::Event {
                event,
                stream: None
            })
        );
    }

    #[test]
    fn a_preview_replaces_only_one_of_its_own_stream() {
        let outbox = Outbox::default();
        let line = |text: &str, stream| Line::Event {
            event: preview(text),
            stream,
        };
        for text in ["a", "a b"] {
            outbox.push(line(text, None));
            outbox.push(line(text, Some(1)));
        }
        outbox.close();
        let written: Vec<Line> = std::iter::from_fn(|| outbox.take()).collect();
        assert_eq!(written, [line("a b", None), line("a b", Some(1))]);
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
            id: 1,
            kind: PendingKind::FollowUp,
            text: "later".into(),
            chips: Vec::new(),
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
            LiveEvent::Started {
                turn: 1,
                cause: crate::contracts::TurnCause::Retry,
            },
            LiveEvent::Preview {
                turn: 1,
                step: 1,
                attempt: 1,
                preview: PreviewState {
                    text: "answer so far".into(),
                    thinking: "readable thought".into(),
                    tool: Some(ToolPreview::new("edit", "{\"path")),
                },
            },
            LiveEvent::Retrying {
                turn: 1,
                step: 1,
                attempt: 2,
                wait: Some(crate::contracts::RetryWait {
                    attempt: 2,
                    max_attempts: 5,
                    delay: Duration::from_millis(1500),
                    error: crate::contracts::ModelError::with_code(
                        crate::contracts::Stop::Transient,
                        "overloaded",
                        "busy",
                    ),
                }),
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
            let line = Line::Event {
                event,
                stream: Some(1),
            };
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
            partial_thinking: "summary so far".into(),
            provisional_tool: Some(ToolPreview::new("edit", "{")),
            calls: vec![call],
            effort: Default::default(),
        };
        let text = serde_json::to_string(&snapshot).unwrap();
        assert_eq!(serde_json::from_str::<Snapshot>(&text).unwrap(), snapshot);
    }
}
