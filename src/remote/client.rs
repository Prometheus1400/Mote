//! A session that runs in another Mote process: the other end of
//! [`super::serve`]. It starts the program, follows what the session does and
//! matches answers to requests. Plugins use it as `mote.session`.
//!
//! The process belongs to whoever started it, like any other plugin process
//! ([`crate::extensions::process`]).

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::ChildStdout;
use tokio::sync::{Notify, mpsc, oneshot, watch};

use super::{Action, Line, Ready};
use crate::commands::CommandDefinition;
use crate::contracts::{
    CancelToken, ControlReply, Entry, Fault, LiveEvent, MAX_PAGE_ENTRIES, Page, PageData, Pending,
    PendingInput, Pos, QueueChange, RecordData, ResultOf, Snapshot, TurnId,
};
use crate::contracts::{InvokeOutcome, SessionId, UserText};
use crate::extensions::process::{self, Exit, Hears, Process, Spec};
use crate::terminal::frontend::render::fault_label;
use crate::terminal::frontend::session_port::{
    Attached, LiveSource, SessionAppearance, SessionPort,
};

/// How long a stopped session has to save and to stop what it started itself,
/// which may include sessions of its own.
const STOP_GRACE: Duration = Duration::from_secs(10);
/// Longer than any line Mote writes.
const MAX_LINE: usize = 64 * 1024 * 1024;
/// Events that arrive within this time are told together, so a growing reply
/// does not call the listener for every word.
const GATHER: Duration = Duration::from_millis(50);
/// How much of what the program printed explains its end.
const LAST_WORDS: usize = 5;

/// How to start Mote: the program, and options that come before all others.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Program {
    pub path: PathBuf,
    pub args: Vec<String>,
}

/// What the listener hears, in order.
#[derive(Clone, Debug, PartialEq)]
pub enum Told {
    Ready(Ready),
    Event(LiveEvent),
    /// Comes once, and last.
    Exit(Ending),
}

/// Called with one thing at a time. Returns false to hear only the exit.
pub type Listener = Arc<dyn Fn(Told) -> Pending<'static, bool> + Send + Sync>;

/// How the process ended. `error` says why, unless it was told to stop or had
/// nothing left to do.
#[derive(Clone, Debug, PartialEq)]
pub struct Ending {
    pub exit: Exit,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Completed,
    Interrupted,
    Failed(String),
}

/// How a turn ended, and the newest reply it had by then.
#[derive(Clone, Debug, PartialEq)]
pub struct TurnEnd {
    pub turn: TurnId,
    pub outcome: Outcome,
    pub text: String,
}

/// Who waits for the answer to a request.
enum Asked {
    Attach,
    Other(oneshot::Sender<ResultOf<Value>>),
}

#[derive(Default)]
struct State {
    ready: Option<Ready>,
    turn: Option<TurnId>,
    /// A follow-up waits and will start by itself.
    /// The messages that wait there.
    queue: Vec<PendingInput>,
    /// The newest reply of the running turn.
    text: String,
    last: Option<TurnEnd>,
    asked: BTreeMap<u64, Asked>,
    next_id: u64,
    /// How many [`Viewer`]s there are. They keep the process running.
    viewers: usize,
    /// No more requests are wanted, except from viewers.
    finishing: bool,
    /// No more requests are taken.
    closed: bool,
    /// The program wrote something that is not this protocol.
    unreadable: Option<String>,
    ending: Option<Ending>,
    /// Who else follows the session, by the number of their stream.
    views: BTreeMap<u64, mpsc::UnboundedSender<LiveEvent>>,
}

impl State {
    /// Nothing runs, nothing will start by itself and no request is open.
    fn at_rest(&self) -> bool {
        self.ending.is_some() || (self.turn.is_none() && !self.queued() && self.asked.is_empty())
    }

    fn turn_ended(&mut self, turn: TurnId, outcome: Outcome) {
        self.turn = None;
        self.last = Some(TurnEnd {
            turn,
            outcome,
            text: std::mem::take(&mut self.text),
        });
    }

    fn pending(&mut self, inputs: &[PendingInput]) {
        self.queue = inputs.to_vec();
    }

    /// Whether another turn follows by itself.
    fn queued(&self) -> bool {
        let mut waiting = self.queue.iter();
        waiting.any(|input| input.starts_a_turn())
    }

    fn attached(&mut self, snapshot: &Snapshot) {
        if let Some(turn) = self.turn
            && snapshot.turn != Some(turn)
        {
            self.turn_ended(turn, Outcome::Failed("its end was missed".into()));
        }
        self.turn = snapshot.turn;
        self.pending(&snapshot.pending_input);
    }

    fn happened(&mut self, event: &LiveEvent) {
        match event {
            LiveEvent::Started { turn, .. } => {
                self.turn = Some(*turn);
                self.text.clear();
            }
            // Turn 0 is an entry outside any turn.
            LiveEvent::Accepted { turn, record } if *turn > 0 => {
                if let Entry::Assistant(reply) = &record.entry {
                    self.text.clone_from(&reply.text);
                }
            }
            LiveEvent::Completed { turn, .. } => self.turn_ended(*turn, Outcome::Completed),
            LiveEvent::Interrupted { turn, .. } => self.turn_ended(*turn, Outcome::Interrupted),
            LiveEvent::Failed { turn, fault, .. } => {
                self.turn_ended(*turn, Outcome::Failed(fault_label(fault)));
            }
            LiveEvent::PendingInput { pending_input } => self.pending(pending_input),
            _ => {}
        }
    }
}

/// What the reader, the listener and the handles share.
struct Shared {
    state: watch::Sender<State>,
    /// Lines for the program's input. `None` closes it.
    requests: mpsc::UnboundedSender<Option<String>>,
    unheard: Mutex<VecDeque<Told>>,
    arrived: Notify,
    broken: CancelToken,
}

impl Shared {
    fn tell(&self, told: Told) {
        let is_preview = |told: &Told| matches!(told, Told::Event(LiveEvent::Preview { .. }));
        let mut unheard = self.unheard.lock().unwrap();
        // Each preview holds the whole reply so far.
        if is_preview(&told) && unheard.back().is_some_and(is_preview) {
            unheard.pop_back();
        }
        unheard.push_back(told);
        self.arrived.notify_one();
    }

    fn ask(&self, action: &Action, asked: Asked) -> ResultOf<()> {
        let mut result = Ok(());
        self.state.send_modify(|state| {
            if state.closed || state.ending.is_some() {
                result = Err(gone(state));
                return;
            }
            state.next_id += 1;
            let mut line = json!(action);
            line["id"] = json!(state.next_id);
            state.asked.insert(state.next_id, asked);
            let _ = self.requests.send(Some(format!("{line}\n")));
        });
        result
    }

    fn line(&self, line: &[u8]) -> anyhow::Result<()> {
        let unreadable = || {
            let text = String::from_utf8_lossy(line);
            let start: String = text.trim_end().chars().take(200).collect();
            anyhow::anyhow!("it wrote a line this Mote cannot read: {start}")
        };
        match serde_json::from_slice(line).map_err(|_| unreadable())? {
            Line::Ready { ready } => {
                self.state
                    .send_modify(|state| state.ready = Some(ready.clone()));
                self.tell(Told::Ready(ready));
            }
            Line::Event {
                event,
                stream: Some(stream),
            } => {
                // Events of a view that has just closed may still arrive.
                if let Some(view) = self.state.borrow().views.get(&stream) {
                    let _ = view.send(event);
                }
            }
            Line::Event {
                event,
                stream: None,
            } => {
                self.state.send_modify(|state| state.happened(&event));
                let missed = event == LiveEvent::Overflow;
                self.tell(Told::Event(event));
                if missed {
                    let _ = self.ask(&Action::Attach { stream: None }, Asked::Attach);
                }
            }
            Line::Result { id, result } => {
                self.answered(&id, Ok(result)).map_err(|()| unreadable())?
            }
            Line::Error { id, error } => {
                self.answered(&id, Err(error)).map_err(|()| unreadable())?
            }
        }
        Ok(())
    }

    /// Let the process end if it was told to and has no viewer.
    fn close_if_done(&self) {
        self.state.send_if_modified(|state| {
            if state.closed || !state.finishing || state.viewers > 0 {
                return false;
            }
            state.closed = true;
            // Sent in here, so it comes after every request that was taken.
            let _ = self.requests.send(None);
            true
        });
    }

    fn answered(&self, id: &Value, answer: ResultOf<Value>) -> Result<(), ()> {
        let mut known = Err(());
        self.state.send_modify(|state| {
            let asked = id.as_u64().and_then(|id| state.asked.remove(&id));
            known = match asked {
                Some(Asked::Other(waiting)) => {
                    let _ = waiting.send(answer);
                    Ok(())
                }
                Some(Asked::Attach) => match answer.map(serde_json::from_value::<Snapshot>) {
                    Ok(Ok(snapshot)) => {
                        state.attached(&snapshot);
                        Ok(())
                    }
                    _ => Err(()),
                },
                None => Err(()),
            };
        });
        known
    }

    fn ended(&self, mut exit: Exit, printed: &str) {
        self.state.send_modify(|state| {
            let error = state.unreadable.clone().or_else(|| {
                (!exit.stopped && exit.code != Some(0)).then(|| ended_with(&exit, printed))
            });
            // Stopped by us, but not because anyone asked.
            exit.stopped &= state.unreadable.is_none();
            if let Some(turn) = state.turn {
                let outcome = match &error {
                    Some(error) => Outcome::Failed(error.clone()),
                    None => Outcome::Interrupted,
                };
                state.turn_ended(turn, outcome);
            }
            state.ending = Some(Ending { exit, error });
            state.views.clear();
            let fault = gone(state);
            for asked in std::mem::take(&mut state.asked).into_values() {
                if let Asked::Other(waiting) = asked {
                    let _ = waiting.send(Err(fault.clone()));
                }
            }
        });
        let ending = self.state.borrow().ending.clone();
        self.tell(Told::Exit(ending.expect("set above")));
    }
}

fn gone(state: &State) -> Fault {
    let error = state
        .ending
        .as_ref()
        .and_then(|ending| ending.error.as_ref());
    Fault::Invalid(match (error, &state.ending) {
        (Some(error), _) => format!("the session is gone: {error}"),
        (None, Some(_)) => "the session has ended".into(),
        (None, None) => "the session takes no more requests".into(),
    })
}

/// `ended with code 1: <the last lines it printed>`
fn ended_with(exit: &Exit, printed: &str) -> String {
    let how = match (exit.code, exit.signal) {
        (Some(code), _) => format!("ended with code {code}"),
        (None, Some(signal)) => format!("ended by signal {signal}"),
        (None, None) => "ended".to_string(),
    };
    let mut lines: Vec<&str> = printed
        .lines()
        .rev()
        .filter(|line| !line.trim().is_empty())
        .take(LAST_WORDS)
        .collect();
    lines.reverse();
    if lines.is_empty() {
        return how;
    }
    format!("{how}: {}", lines.join("\n"))
}

/// The events of one [`Client::view`]. Ends with the process.
struct View {
    stream: u64,
    events: mpsc::UnboundedReceiver<LiveEvent>,
    shared: Arc<Shared>,
}

impl LiveSource for View {
    fn recv(&mut self) -> Pending<'_, Option<LiveEvent>> {
        Box::pin(self.events.recv())
    }
}

impl Drop for View {
    fn drop(&mut self) {
        let stream = self.stream;
        self.shared.state.send_modify(|state| {
            state.views.remove(&stream);
        });
        let (ignored, _) = oneshot::channel();
        let _ = self
            .shared
            .ask(&Action::Detach { stream }, Asked::Other(ignored));
    }
}

/// A session in another process. Clones share it.
#[derive(Clone)]
pub struct Client {
    process: Process,
    shared: Arc<Shared>,
}

/// Start `program` and attach to its session. The process ends when it is
/// stopped, when [`Client::finish`]ed work is done or when `retired` fires.
pub fn start(
    program: Program,
    env: BTreeMap<String, String>,
    retired: CancelToken,
    listener: Listener,
) -> anyhow::Result<Client> {
    let (requests, mut lines) = mpsc::unbounded_channel::<Option<String>>();
    let shared = Arc::new(Shared {
        state: watch::Sender::default(),
        requests,
        unheard: Mutex::default(),
        arrived: Notify::new(),
        broken: CancelToken::new(),
    });
    let path = program
        .path
        .into_os_string()
        .into_string()
        .map_err(|path| anyhow::anyhow!("the program's path is not text: {path:?}"))?;
    let reader = Arc::clone(&shared);
    let process = process::spawn(
        Spec {
            program: process::Program::Direct {
                program: path,
                args: program.args,
            },
            // Paths among the options start from the same folder as ours.
            cwd: std::env::current_dir()?,
            env,
            input: true,
            grace: STOP_GRACE,
        },
        retired.clone(),
        Hears::Stdout(Box::new(move |stdout| Box::pin(read(stdout, reader)))),
    )?;
    let writer = process.clone();
    tokio::spawn(async move {
        while let Some(Some(line)) = lines.recv().await {
            if writer.write(&line).await.is_err() {
                return;
            }
        }
        writer.close_input().await;
    });
    let _ = shared.ask(&Action::Attach { stream: None }, Asked::Attach);
    let (watched, ends) = (process.clone(), Arc::clone(&shared));
    tokio::spawn(async move {
        let exit = tokio::select! {
            exit = watched.wait() => exit,
            _ = ends.broken.cancelled() => watched.stop().await,
        };
        ends.ended(exit, &watched.output(process::KEPT_OUTPUT));
    });
    tokio::spawn(deliver(listener, Arc::clone(&shared), retired));
    Ok(Client { process, shared })
}

async fn read(stdout: ChildStdout, shared: Arc<Shared>) {
    let mut stdout = BufReader::new(stdout);
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = (&mut stdout)
            .take(MAX_LINE as u64)
            .read_until(b'\n', &mut line)
            .await;
        // A line cut short means that the program died, which its end says.
        if read.is_err() || (!line.ends_with(b"\n") && line.len() < MAX_LINE) {
            return;
        }
        if let Err(error) = shared.line(&line) {
            shared
                .state
                .send_modify(|state| state.unreadable = Some(format!("{error:#}")));
            shared.broken.cancel();
            return;
        }
    }
}

async fn deliver(listener: Listener, shared: Arc<Shared>, retired: CancelToken) {
    let mut listening = true;
    let retirement = retired.cancelled();
    tokio::pin!(retirement);
    loop {
        tokio::select! {
            _ = shared.arrived.notified() => {}
            _ = &mut retirement => return,
        }
        tokio::time::sleep(GATHER).await;
        loop {
            let Some(told) = shared.unheard.lock().unwrap().pop_front() else {
                break;
            };
            if retired.is_cancelled() {
                return;
            }
            let last = matches!(told, Told::Exit(_));
            if listening || last {
                listening = listener(told).await;
            }
            if last {
                return;
            }
        }
    }
}

impl Client {
    pub fn process(&self) -> &Process {
        &self.process
    }

    /// The session, once it is open.
    pub fn ready(&self) -> Option<Ready> {
        self.shared.state.borrow().ready.clone()
    }

    pub fn ending(&self) -> Option<Ending> {
        self.shared.state.borrow().ending.clone()
    }

    async fn call<T: DeserializeOwned>(&self, action: Action) -> ResultOf<T> {
        let (answer, answered) = oneshot::channel();
        self.shared.ask(&action, Asked::Other(answer))?;
        let answer = match answered.await {
            Ok(answer) => answer?,
            Err(_) => return Err(gone(&self.shared.state.borrow())),
        };
        serde_json::from_value(answer).map_err(|error| Fault::Invalid(error.to_string()))
    }

    /// Start a turn. Refused while one runs.
    pub async fn prompt(&self, text: UserText) -> ResultOf<ControlReply> {
        let UserText { text, chips } = text;
        self.call(Action::Prompt { text, chips }).await
    }

    /// Queue a prompt for after the running turn, or start it now.
    pub async fn follow_up(&self, text: UserText) -> ResultOf<ControlReply> {
        let UserText { text, chips } = text;
        self.call(Action::FollowUp { text, chips }).await
    }

    /// Give the running turn a correction for its next step.
    pub async fn steer(&self, text: UserText) -> ResultOf<ControlReply> {
        let turn = self.shared.state.borrow().turn;
        let turn = turn.ok_or(Fault::StaleTurn)?;
        let UserText { text, chips } = text;
        self.call(Action::Steer { turn, text, chips }).await
    }

    /// Stop the running turn. False if there was none left to stop.
    pub async fn interrupt(&self) -> ResultOf<bool> {
        let turn = self.shared.state.borrow().turn;
        let Some(turn) = turn else { return Ok(false) };
        match self.call::<ControlReply>(Action::Interrupt { turn }).await {
            Ok(_) => Ok(true),
            // It ended meanwhile, or its last step is being saved.
            Err(Fault::StaleTurn | Fault::Busy) => Ok(false),
            Err(fault) => Err(fault),
        }
    }

    /// Follow the session beside the listener, from exactly the returned state.
    pub async fn view(&self) -> ResultOf<Attached> {
        let (sender, events) = mpsc::unbounded_channel();
        let mut stream = 0;
        self.shared.state.send_modify(|state| {
            // Numbers are never used twice, so no event reaches the wrong view.
            state.next_id += 1;
            stream = state.next_id;
            state.views.insert(stream, sender);
        });
        let source = Box::new(View {
            stream,
            events,
            shared: Arc::clone(&self.shared),
        });
        let stream = Some(stream);
        let snapshot = self.call(Action::Attach { stream }).await?;
        Ok(Attached { snapshot, source })
    }

    pub async fn page(&self, through: Pos, cursor: Pos, limit: usize) -> ResultOf<Page> {
        let page: PageData = self
            .call(Action::Page {
                through,
                cursor,
                limit,
            })
            .await?;
        Ok(page.into())
    }

    pub async fn resume_follow_ups(&self) -> ResultOf<()> {
        let _: Value = self.call(Action::ResumeFollowUps {}).await?;
        Ok(())
    }

    /// The messages that wait there, as last heard.
    pub fn queue(&self) -> Vec<PendingInput> {
        self.shared.state.borrow().queue.clone()
    }

    pub async fn change_queue(&self, change: QueueChange) -> ResultOf<Vec<String>> {
        self.call(Action::ChangeQueue { change }).await
    }

    /// Wait until the session is open.
    pub async fn opened(&self) -> ResultOf<Ready> {
        let mut state = self.shared.state.subscribe();
        let opened = state
            .wait_for(|state| state.ready.is_some() || state.ending.is_some())
            .await
            .map_err(|_| Fault::Cancelled)?;
        match (&opened.ready, &opened.ending) {
            (Some(ready), None) if !opened.closed => Ok(ready.clone()),
            _ => Err(gone(&opened)),
        }
    }

    /// The saved records from `first` to `last`.
    pub async fn read(&self, first: Pos, last: Pos) -> ResultOf<Vec<RecordData>> {
        let mut records = Vec::new();
        let mut next = Some(first.max(1));
        while let Some(cursor) = next.filter(|cursor| *cursor <= last) {
            let page = PageData::from(&self.page(last, cursor, MAX_PAGE_ENTRIES).await?);
            records.extend(page.records);
            next = page.next;
        }
        Ok(records)
    }

    /// Wait until the session has nothing left to do. Returns how its last
    /// turn ended, if it had one.
    pub async fn wait(&self) -> Option<TurnEnd> {
        let mut state = self.shared.state.subscribe();
        // The sender lives as long as `self`.
        let at_rest = state.wait_for(State::at_rest).await;
        at_rest.ok().and_then(|state| state.last.clone())
    }

    /// Take no more requests. The process ends once its work is done. Both
    /// wait until there is no [`Viewer`].
    pub fn finish(&self) {
        self.shared
            .state
            .send_modify(|state| state.finishing = true);
        self.shared.close_if_done();
    }

    /// Interrupt what runs, let it save, and wait until the process is gone.
    pub async fn stop(&self) -> Option<Ending> {
        self.process.stop().await;
        let mut state = self.shared.state.subscribe();
        let ended = state.wait_for(|state| state.ending.is_some()).await;
        ended.ok().and_then(|state| state.ending.clone())
    }
}

/// The session as something a terminal can show like its own. The process
/// keeps running, and taking requests, as long as this exists.
pub struct Viewer(Client);

impl Client {
    pub fn viewer(&self) -> Viewer {
        self.shared.state.send_modify(|state| state.viewers += 1);
        Viewer(self.clone())
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        let shared = &self.0.shared;
        shared.state.send_modify(|state| state.viewers -= 1);
        shared.close_if_done();
    }
}

impl SessionPort for Viewer {
    fn attach(&self) -> Pending<'_, ResultOf<Attached>> {
        Box::pin(self.0.view())
    }

    fn page(
        &self,
        session: Option<SessionId>,
        through: Pos,
        cursor: Pos,
        limit: usize,
    ) -> Pending<'_, ResultOf<Page>> {
        Box::pin(async move {
            if session != self.session_id() {
                return Err(Fault::Invalid("another session is open".into()));
            }
            self.0.page(through, cursor, limit).await
        })
    }

    fn prompt(&self, text: UserText) -> Pending<'_, ResultOf<ControlReply>> {
        Box::pin(self.0.prompt(text))
    }

    fn steer(&self, turn: TurnId, text: UserText) -> Pending<'_, ResultOf<ControlReply>> {
        let UserText { text, chips } = text;
        Box::pin(self.0.call(Action::Steer { turn, text, chips }))
    }

    fn followup(&self, text: UserText) -> Pending<'_, ResultOf<ControlReply>> {
        Box::pin(self.0.follow_up(text))
    }

    fn interrupt(&self, turn: TurnId) -> Pending<'_, ResultOf<ControlReply>> {
        Box::pin(self.0.call(Action::Interrupt { turn }))
    }

    fn resume_followups(&self) -> Pending<'_, ResultOf<()>> {
        Box::pin(self.0.resume_follow_ups())
    }

    fn queue(&self) -> Vec<PendingInput> {
        self.0.queue()
    }

    fn change_queue(&self, change: QueueChange) -> Pending<'_, ResultOf<Vec<String>>> {
        Box::pin(self.0.change_queue(change))
    }

    fn ended(&self) -> bool {
        self.0.ending().is_some_and(|ending| ending.error.is_none())
    }

    fn session_id(&self) -> Option<SessionId> {
        self.0.ready().and_then(|ready| ready.session)
    }

    fn session_appearance(&self) -> SessionAppearance {
        let Some(ready) = self.0.ready() else {
            return SessionAppearance::default();
        };
        SessionAppearance {
            cwd: ready.directory,
            provider: ready.connection,
            model: ready.model,
            context_window: ready.context_window,
            ..SessionAppearance::default()
        }
    }

    // Commands are run where the terminal is.

    fn invoke(&self, _name: &str, _arguments: Vec<String>) -> Pending<'_, ResultOf<InvokeOutcome>> {
        Box::pin(async { Ok(InvokeOutcome::Unavailable) })
    }

    fn command_definitions(&self) -> Pending<'_, ResultOf<Vec<CommandDefinition>>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn complete_argument(
        &self,
        _name: &str,
        _prefix: &str,
        _preceding: Vec<String>,
    ) -> Pending<'_, ResultOf<Vec<String>>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn ui_command(
        &self,
        _name: &str,
        _arguments: Vec<String>,
        _draft: String,
    ) -> Pending<'_, ResultOf<Option<String>>> {
        Box::pin(async { Ok(None) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::TurnCause;

    #[tokio::test]
    async fn many_deliveries_wait_for_retirement_once() {
        let (requests, _lines) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared {
            state: watch::Sender::default(),
            requests,
            unheard: Mutex::default(),
            arrived: Notify::new(),
            broken: CancelToken::new(),
        });
        let (heard, mut hears) = mpsc::unbounded_channel();
        let listener: Listener = Arc::new(move |_| {
            heard.send(()).expect("the test listens");
            Box::pin(async { true })
        });
        let retired = CancelToken::new();
        let delivery = tokio::spawn(deliver(listener, Arc::clone(&shared), retired.clone()));

        for turn in 0..5 {
            shared.tell(Told::Event(LiveEvent::Started {
                turn,
                cause: TurnCause::Retry,
            }));
            assert_eq!(hears.recv().await, Some(()));
        }
        retired.cancel();
        tokio::time::timeout(std::time::Duration::from_secs(10), delivery)
            .await
            .expect("retirement ends delivery")
            .expect("the task joins");

        assert_eq!(retired.waits(), 1);
    }

    /// A retry adds no record, so nothing else tells of it until a reply.
    #[test]
    fn a_retried_turn_is_known_before_its_first_reply() {
        let mut state = State::default();
        state.happened(&LiveEvent::Started {
            turn: 2,
            cause: TurnCause::Retry,
        });
        assert_eq!(state.turn, Some(2));
        assert!(!state.at_rest());
    }
}
