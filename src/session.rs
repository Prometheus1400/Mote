use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::{JoinError, JoinHandle};
use tracing::Instrument;
use tracing::field::Empty;

use crate::context_usage::{ContextUse, UsageTotals};
use crate::contracts::FEEDBACK_KIND;
use crate::contracts::{
    ActiveTurn, AgentMessage, Attachment, CallActivity, CallReport, CallState, CancelToken,
    ChildCallRecord, CommandHandler, ControlReply, Entry, Event, ExtensionEntry, Fault,
    HistoryView, InvokeOutcome, JsonValue, LIVE_CAPACITY, LiveEvent, LiveReceiver,
    MAX_PAGE_ENTRIES, Next, Observe, OpenedSession, Outcome, Page, Pending, PendingInput,
    PendingKind, PendingTurn, Phase, Pos, Preview, PreviewSlot, PreviewState, QueueChange, QueueId,
    Record, ResultOf, RetryWait, SessionBackend, SessionId, Snapshot, Status, StepEnd, Store,
    TurnCause, TurnId, Undelivered, UserText,
};
use crate::contracts::{
    EFFORT_KIND, EFFORT_OWNER, EFFORT_REQUESTED_KEY, EffortChange, EffortSelectionBoundary,
    EffortState,
};
use crate::contracts::{NOTICE_KIND, NOTICE_OWNER};
use crate::effort::{EffortChoice, ResolvedEffort};
use crate::store::BackendWriter;

type Submitted = (TurnId, Pos, Arc<dyn ActiveTurn>);

#[derive(Clone)]
struct SaveOrigin {
    session_id: String,
    turn_id: TurnId,
    span: tracing::Span,
}

struct QueuedRecord {
    record: Record,
    origin: SaveOrigin,
    kind: &'static str,
}

type WriterSender = mpsc::UnboundedSender<QueuedRecord>;

fn entry_kind(entry: &Entry) -> &'static str {
    match entry {
        Entry::User(_) => "user",
        Entry::Message(_) => "message",
        Entry::Assistant(_) => "assistant",
        Entry::Tool(_) => "tool",
        Entry::Extension(_) => "extension",
    }
}

enum Command {
    Submit {
        text: UserText,
        reply: oneshot::Sender<ResultOf<Submitted>>,
        turn_tx: mpsc::UnboundedSender<Command>,
    },
    Retry {
        reply: oneshot::Sender<ResultOf<Submitted>>,
        turn_tx: mpsc::UnboundedSender<Command>,
    },
    Record {
        turn: TurnId,
        entry: Entry,
        reply: oneshot::Sender<ResultOf<Record>>,
    },
    EndStep {
        turn: TurnId,
        reason: StepEnd,
        reply: oneshot::Sender<ResultOf<Next>>,
    },
    CheckActive {
        turn: TurnId,
        reply: oneshot::Sender<ResultOf<()>>,
    },
    Progress {
        turn: TurnId,
        preview: Preview,
    },
    Retrying {
        turn: TurnId,
        wait: Option<RetryWait>,
    },
    CallReport {
        turn: TurnId,
        report: CallReport,
    },
    Steer {
        turn: TurnId,
        text: UserText,
        reply: oneshot::Sender<ResultOf<ControlReply>>,
    },
    FollowUp {
        text: UserText,
        reply: oneshot::Sender<ResultOf<ControlReply>>,
    },
    Cancel {
        turn: TurnId,
        reply: oneshot::Sender<ResultOf<ControlReply>>,
    },
    Message {
        message: AgentMessage,
        wake: bool,
        reply: oneshot::Sender<ResultOf<()>>,
    },
    ResumeFollowUps {
        reply: oneshot::Sender<ResultOf<Option<PendingTurn>>>,
    },
    TakeNextTurn {
        reply: oneshot::Sender<ResultOf<Option<PendingTurn>>>,
    },
    ChangeQueue {
        change: QueueChange,
        reply: oneshot::Sender<ResultOf<(Vec<String>, Option<PendingTurn>)>>,
    },
    SetPhase {
        turn: TurnId,
        phase: Phase,
    },
    Attach {
        reply: oneshot::Sender<ResultOf<Attachment>>,
    },
    ExternalAppend {
        entry: Entry,
        reply: oneshot::Sender<ResultOf<Pos>>,
    },
    Shutdown {
        reply: oneshot::Sender<()>,
    },
    /// Append a host-owned saved notice. Unlike `ExternalAppend` it is
    /// accepted during a turn.
    RecordNotice {
        payload: JsonValue,
        reply: oneshot::Sender<ResultOf<Pos>>,
    },
    /// Append a host-owned effort selection record. Runs in the inbox, so
    /// it never waits for the turn-wide operation guard.
    SetEffort {
        choice: EffortChoice,
        diagnostic: JsonValue,
        reply: oneshot::Sender<ResultOf<EffortChange>>,
    },
    /// Install a selection read from history or launch configuration. No
    /// record is appended.
    RestoreEffort {
        choice: EffortChoice,
        reply: oneshot::Sender<ResultOf<()>>,
    },
    EffortState {
        reply: oneshot::Sender<ResultOf<EffortState>>,
    },
    EffortBoundary {
        turn: TurnId,
        through: Pos,
        reply: oneshot::Sender<ResultOf<EffortSelectionBoundary>>,
    },
    SetActiveEffort {
        turn: TurnId,
        resolved: Option<ResolvedEffort>,
    },
}

enum Report {
    Confirmed { ack: Pos, origin: SaveOrigin },
    Failed(Fault),
}

enum HeldEnd {
    Answer {
        through: Pos,
        reply: oneshot::Sender<ResultOf<Next>>,
    },
    Failed {
        through: Pos,
        fault: Fault,
        reply: oneshot::Sender<ResultOf<Next>>,
    },
    Interrupted {
        through: Pos,
        reply: oneshot::Sender<ResultOf<Next>>,
    },
}

impl HeldEnd {
    fn through(&self) -> Pos {
        match self {
            HeldEnd::Answer { through, .. }
            | HeldEnd::Failed { through, .. }
            | HeldEnd::Interrupted { through, .. } => *through,
        }
    }

    fn reply(self) -> oneshot::Sender<ResultOf<Next>> {
        match self {
            HeldEnd::Answer { reply, .. }
            | HeldEnd::Failed { reply, .. }
            | HeldEnd::Interrupted { reply, .. } => reply,
        }
    }
}

pub struct Session {
    cmd_tx: mpsc::UnboundedSender<Command>,
    inbox: JoinHandle<ResultOf<()>>,
    writer: JoinHandle<ResultOf<()>>,
    save_rx: watch::Receiver<Option<Fault>>,
    confirmed_rx: watch::Receiver<Pos>,
    history: Arc<Mutex<AcceptedHistory>>,
    confirmed: Arc<AtomicU64>,
    backend: Option<Arc<dyn SessionBackend>>,
    session_id: Option<SessionId>,
    active: Arc<AtomicBool>,
    context_use: Arc<Mutex<ContextUse>>,
    queue: Arc<Mutex<Vec<PendingInput>>>,
    /// Last position copied from the session this one was forked from, or 0.
    inherited: Pos,
    command_handler: Arc<Mutex<Option<Arc<dyn CommandHandler>>>>,
}

/// In-memory session: accepted entries stay in the local window and reads
/// are served entirely from it (the [`Store`] here is append-only).
pub fn start(store: Arc<dyn Store>, observe: Observe) -> Session {
    start_inner(
        store,
        observe,
        None,
        AcceptedHistory::new(1),
        0,
        false,
        None,
        None,
    )
}

/// Called with every reliable live event as the session publishes it, on the
/// session's own task, so it must return at once.
pub type LiveHook = Arc<dyn Fn(&LiveEvent) + Send + Sync>;

/// Backend-backed session starting at the opened session's confirmed
/// position. Nothing is preloaded: views read the persisted prefix from
/// the backend on demand, merge it with the pending (accepted but not yet
/// confirmed) suffix held locally, and entries are released from the
/// local window as soon as the backend acknowledges them.
pub fn start_backend(
    backend: Arc<dyn SessionBackend>,
    id: impl Into<SessionId>,
    opened: OpenedSession,
    observe: Observe,
    live: Option<LiveHook>,
) -> Session {
    let session_id: SessionId = id.into();
    let confirmed = opened.descriptor.confirmed;
    let inherited = opened.descriptor.lineage.forked_through.unwrap_or(0);
    let store: Arc<dyn Store> = Arc::new(BackendWriter::new(Arc::clone(&backend)));
    let mut session = start_inner(
        store,
        observe,
        live,
        AcceptedHistory::new(confirmed + 1),
        confirmed,
        true,
        Some(backend),
        Some(session_id),
    );
    session.inherited = inherited;
    session
}

fn start_inner(
    store: Arc<dyn Store>,
    observe: Observe,
    live: Option<LiveHook>,
    history_init: AcceptedHistory,
    start_confirmed: Pos,
    release_on_ack: bool,
    backend: Option<Arc<dyn SessionBackend>>,
    session_id: Option<SessionId>,
) -> Session {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (writer_tx, writer_rx) = mpsc::unbounded_channel::<QueuedRecord>();
    let (report_tx, report_rx) = mpsc::unbounded_channel::<Report>();
    let (save_tx, save_rx) = watch::channel(None);
    let (confirmed_tx, confirmed_rx) = watch::channel(start_confirmed);
    let history = Arc::new(Mutex::new(history_init));

    let confirmed = Arc::new(AtomicU64::new(start_confirmed));
    let active = Arc::new(AtomicBool::new(false));
    let context_use = Arc::default();
    let queue = Arc::default();
    let session_span = tracing::info_span!(
        target: "mote::session",
        "session",
        session_id = session_id.as_deref().unwrap_or("")
    );
    let inbox_span = tracing::info_span!(
        target: "mote::session",
        parent: &session_span,
        "session.inbox"
    );
    let writer_span = tracing::info_span!(
        target: "mote::session",
        parent: &session_span,
        "session.writer"
    );
    let state = InboxState::new(
        Arc::clone(&history),
        Arc::clone(&confirmed),
        observe,
        live,
        start_confirmed,
        release_on_ack,
        backend.clone(),
        session_id.clone(),
        Arc::clone(&active),
        Arc::clone(&context_use),
        Arc::clone(&queue),
        confirmed_tx,
        save_rx.clone(),
        session_span,
    );
    let inbox = tokio::spawn(
        inbox_task(
            state,
            cmd_rx,
            writer_tx,
            report_rx,
            save_rx.clone(),
            // Weak: the inbox must not keep its own command channel alive
            // after the session and every turn handle are dropped.
            cmd_tx.downgrade(),
        )
        .instrument(inbox_span),
    );
    let writer =
        tokio::spawn(writer_task(store, writer_rx, report_tx, save_tx).instrument(writer_span));

    Session {
        cmd_tx,
        inbox,
        writer,
        save_rx,
        confirmed_rx,
        history,
        confirmed,
        backend,
        session_id,
        active,
        queue,
        context_use,
        inherited: 0,
        command_handler: Arc::new(Mutex::new(None)),
    }
}

impl Session {
    pub async fn submit(&self, text: UserText) -> ResultOf<(TurnId, Pos, Arc<dyn ActiveTurn>)> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::Submit {
                text,
                reply: reply_tx,
                turn_tx: self.cmd_tx.clone(),
            })
            .map_err(|_| self.closed_fault())?;
        reply_rx.await.map_err(|_| self.closed_fault())?
    }

    /// Start a turn on the history as it stands, adding no entry. It needs
    /// history that ends without an answer: a failed or interrupted turn,
    /// this run or an earlier one.
    pub async fn retry_turn(&self) -> ResultOf<Submitted> {
        if !self.is_busy() && !self.ends_unanswered().await? {
            return Err(Fault::Invalid("nothing to retry".to_string()));
        }
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::Retry {
                reply: reply_tx,
                turn_tx: self.cmd_tx.clone(),
            })
            .map_err(|_| self.closed_fault())?;
        reply_rx.await.map_err(|_| self.closed_fault())?
    }

    /// Whether the newest conversation entry is one the model has not
    /// answered: a message from the user or a plugin, or a tool outcome.
    async fn ends_unanswered(&self) -> ResultOf<bool> {
        let mut end = self.confirmed_through();
        let view = self.view(end);
        while end > 0 {
            let start = end.saturating_sub(63).max(1);
            for record in view.read(start, end).await?.iter().rev() {
                match record.entry {
                    Entry::User(_) | Entry::Message(_) | Entry::Tool(_) => return Ok(true),
                    Entry::Assistant(_) => return Ok(false),
                    Entry::Extension(_) => {}
                }
            }
            end = start - 1;
        }
        Ok(false)
    }

    /// Queue corrective input for the active turn's next step
    /// boundary: steering is held until the current tool batch (or
    /// workflow feedback, or an answer) ends, then recorded once as a
    /// user entry before that boundary's continuation. Returns
    /// [`ControlReply::Queued`]. An unmatched, stopping, or already
    /// finishing turn is [`Fault::StaleTurn`] and the caller keeps its input.
    pub async fn steer(&self, turn: TurnId, text: UserText) -> ResultOf<ControlReply> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::Steer {
                turn,
                text,
                reply: reply_tx,
            })
            .map_err(|_| self.closed_fault())?;
        reply_rx.await.map_err(|_| self.closed_fault())?
    }

    /// Queue input for a later turn. Follow-ups live only in memory:
    /// they start, one at a time, after the current turn's completion
    /// is confirmed — and only while not paused. Returns
    /// [`ControlReply::QueuedForLater`].
    pub async fn follow_up(&self, text: UserText) -> ResultOf<ControlReply> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::FollowUp {
                text,
                reply: reply_tx,
            })
            .map_err(|_| self.closed_fault())?;
        reply_rx.await.map_err(|_| self.closed_fault())?
    }

    /// Hand the agent a message from a plugin. A running turn gets it at its
    /// next step. When idle, `wake` makes it ready to start a turn
    /// ([`Session::take_next_turn`]). Without `wake` it neither starts nor
    /// prolongs a turn, and joins the next step there is.
    ///
    /// The call itself puts the message in the session's inbox, so messages
    /// keep the order of the calls. The future waits for the session to accept
    /// it.
    pub fn message(
        &self,
        message: AgentMessage,
        wake: bool,
    ) -> impl Future<Output = ResultOf<()>> + Send + use<> {
        let (reply_tx, reply_rx) = oneshot::channel();
        let queued = self.cmd_tx.send(Command::Message {
            message,
            wake,
            reply: reply_tx,
        });
        let save_rx = self.save_rx.clone();
        async move {
            let closed = || closed_fault(&save_rx);
            queued.map_err(|_| closed())?;
            reply_rx.await.map_err(|_| closed())?
        }
    }

    /// Alias for [`Session::follow_up`] matching the frontend port
    /// vocabulary.
    pub async fn followup(&self, text: UserText) -> ResultOf<ControlReply> {
        self.follow_up(text).await
    }

    /// Request cancellation of the active turn: dispatch stops, the
    /// turn's cancel token fires (signalling pending operations), and
    /// the interruption is published only after the save barrier.
    /// Follow-ups pause until resumed or removed. A turn that is over is
    /// [`Fault::StaleTurn`]. Once the final step is saving, cancellation
    /// is ignored ([`Fault::Busy`]) and the original outcome is published. Returns
    /// [`ControlReply::Stopping`] when accepted.
    pub async fn cancel(&self, turn: TurnId) -> ResultOf<ControlReply> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::Cancel {
                turn,
                reply: reply_tx,
            })
            .map_err(|_| self.closed_fault())?;
        reply_rx.await.map_err(|_| self.closed_fault())?
    }

    /// Alias for [`Session::cancel`] matching the frontend port
    /// vocabulary.
    pub async fn interrupt(&self, turn: TurnId) -> ResultOf<ControlReply> {
        self.cancel(turn).await
    }

    /// Unpause follow-ups. When idle, accepts the first queued
    /// follow-up into history and returns it ready to run; while a
    /// turn is active it only clears the pause.
    pub async fn resume_follow_ups(&self) -> ResultOf<Option<PendingTurn>> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::ResumeFollowUps { reply: reply_tx })
            .map_err(|_| self.closed_fault())?;
        reply_rx.await.map_err(|_| self.closed_fault())?
    }

    /// Take the next follow-up turn the session has accepted into
    /// history, if one is ready. The driving loop calls this after a
    /// turn closes (and once at startup): `None` means no unpaused
    /// follow-up is waiting. When idle with unpaused follow-ups
    /// queued, the first is accepted and returned.
    pub async fn take_next_turn(&self) -> ResultOf<Option<PendingTurn>> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::TakeNextTurn { reply: reply_tx })
            .map_err(|_| self.closed_fault())?;
        reply_rx.await.map_err(|_| self.closed_fault())?
    }

    /// Change the messages that wait. Returns the texts [`QueueChange::Take`]
    /// took out, and the turn a [`QueueChange::Send`] started at once, which
    /// the caller has to drive. When a turn has to stop first, it is ready
    /// for [`Session::take_next_turn`] after that.
    pub async fn change_queue(
        &self,
        change: QueueChange,
    ) -> ResultOf<(Vec<String>, Option<PendingTurn>)> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::ChangeQueue {
                change,
                reply: reply_tx,
            })
            .map_err(|_| self.closed_fault())?;
        reply_rx.await.map_err(|_| self.closed_fault())?
    }

    /// The messages that wait, as last published.
    pub fn queue(&self) -> Vec<PendingInput> {
        self.queue.lock().unwrap().clone()
    }

    /// Atomically capture the attach snapshot and register a bounded
    /// live receiver. Both happen while the inbox handles this one
    /// command, before any history read is awaited: records accepted
    /// at or below `snapshot.through` are read back through
    /// [`Session::page`], later records arrive on the receiver.
    pub async fn attach(&self) -> ResultOf<Attachment> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::Attach { reply: reply_tx })
            .map_err(|_| self.closed_fault())?;
        reply_rx.await.map_err(|_| self.closed_fault())?
    }

    /// One bounded page of accepted history, read off the inbox (the
    /// inbox never blocks on it). `session` is the identity from the
    /// attach snapshot and must match this session. `through` is the
    /// snapshot bound (clamped to the accepted maximum); `cursor` is
    /// the next unread position (1 initially, then the previous page's
    /// `next`). Pages include accepted-but-unconfirmed records;
    /// `limit` is clamped to [`MAX_PAGE_ENTRIES`].
    pub async fn page(
        &self,
        session: Option<SessionId>,
        through: Pos,
        cursor: Pos,
        limit: usize,
    ) -> ResultOf<Page> {
        if session != self.session_id {
            return Err(Fault::Invalid(
                "page session does not match this session".into(),
            ));
        }
        if limit == 0 {
            return Err(Fault::Invalid("page limit must be positive".into()));
        }
        if cursor == 0 {
            return Err(Fault::Invalid("page cursor must be positive".into()));
        }
        let accepted = self
            .history
            .lock()
            .expect("accepted records lock poisoned")
            .accepted_max();
        let through = through.min(accepted);
        if cursor > through.saturating_add(1) {
            return Err(Fault::Invalid(format!(
                "page cursor {cursor} is beyond through {through}"
            )));
        }
        if cursor > through {
            return Ok(Page {
                records: Vec::new(),
                next: None,
            });
        }
        let view = bound_view(
            Arc::clone(&self.history),
            Arc::clone(&self.confirmed),
            self.backend.clone(),
            self.session_id.clone(),
            through,
        );
        view.read_page(cursor, through, limit.min(MAX_PAGE_ENTRIES))
            .await
    }

    /// Install the shared-registry handler that [`Session::invoke`]
    /// dispatches to. Until one is installed, invocations report
    /// [`InvokeOutcome::Unavailable`].
    pub fn set_command_handler(&self, handler: Arc<dyn CommandHandler>) {
        *self
            .command_handler
            .lock()
            .expect("command handler lock poisoned") = Some(handler);
    }

    /// Invoke a named command with literal arguments through the
    /// installed handler. Creates no chat entry and starts no turn.
    pub async fn invoke(&self, name: &str, arguments: Vec<String>) -> ResultOf<InvokeOutcome> {
        let handler = self
            .command_handler
            .lock()
            .expect("command handler lock poisoned")
            .clone();
        match handler {
            Some(handler) => handler.invoke(name, &arguments).await,
            None => Ok(InvokeOutcome::Unavailable),
        }
    }

    /// Fixed read-only view through `through` (clamped to accepted).
    pub fn view(&self, through: Pos) -> Arc<dyn HistoryView> {
        bound_view(
            Arc::clone(&self.history),
            Arc::clone(&self.confirmed),
            self.backend.clone(),
            self.session_id.clone(),
            through,
        )
    }

    /// Whether a turn is currently active (submitted but not finished,
    /// including a held end-step awaiting confirmation). Idle extension
    /// callbacks and lifecycle switches (reload, session switch) must
    /// retire or reject while this is true.
    pub fn is_busy(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }

    /// A view of the history up to the newest record accepted now. Later
    /// records do not appear in it, so take a new one to see them. For trusted
    /// callback paths (tool checks, listeners) that must see in-turn entries;
    /// ordinary preparation uses [`Session::view`] bounds instead.
    pub fn accepted_view(&self) -> Arc<dyn HistoryView> {
        bound_view(
            Arc::clone(&self.history),
            Arc::clone(&self.confirmed),
            self.backend.clone(),
            self.session_id.clone(),
            Pos::MAX,
        )
    }

    /// How full the context is, as of the newest accepted entry.
    pub fn context_use(&self) -> ContextUse {
        self.context_use
            .lock()
            .expect("context use lock poisoned")
            .clone()
    }

    /// Read [`Self::context_use`] from saved history. Call this on opening,
    /// before anything can start a turn.
    pub async fn restore_context_use(&self) -> ResultOf<()> {
        let found = ContextUse::read(&self.accepted_view()).await?;
        *self.context_use.lock().expect("context use lock poisoned") = found;
        Ok(())
    }

    /// Token totals of this session's replies, and whether it is a fork, in
    /// which case they start at the fork: the parent counts the rest.
    pub async fn usage_totals(&self) -> ResultOf<(UsageTotals, bool)> {
        let totals = UsageTotals::read(&self.accepted_view(), self.inherited).await?;
        Ok((totals, self.inherited > 0))
    }

    /// Recovery on (re)open: append and confirm one unresolved outcome
    /// for each top-level call saved without a recorded result, and
    /// return the appended positions. The tail is read backwards in
    /// bounded pages until the newest assistant call-group is resolved;
    /// calls are never replayed. A second call finds the outcomes
    /// recorded by the first and appends nothing.
    pub async fn recover_tail(&self) -> ResultOf<Vec<Pos>> {
        let through = self.confirmed_through();
        if through == 0 {
            return Ok(Vec::new());
        }
        let view = self.view(through);
        // The IDs of the results after the group. Each call takes one.
        let mut results: Vec<String> = Vec::new();
        let mut missing: Vec<crate::contracts::Call> = Vec::new();
        let mut end = through;
        // Scan backwards only until the newest call-group or the first
        // answer/user entry: an answer or a new user turn is only ever
        // recorded after its call-group completed, so every earlier
        // group is complete too and need not be read.
        'scan: loop {
            let start = end.saturating_sub(63).max(1);
            let records = view.read(start, end).await?;
            for record in records.iter().rev() {
                match &record.entry {
                    Entry::Tool(outcome) => {
                        results.push(outcome.id.clone());
                    }
                    Entry::Assistant(reply) if !reply.calls.is_empty() => {
                        missing = reply
                            .calls
                            .iter()
                            .filter(|call| match results.iter().position(|id| *id == call.id) {
                                Some(taken) => {
                                    results.swap_remove(taken);
                                    false
                                }
                                None => true,
                            })
                            .cloned()
                            .collect();
                        break 'scan;
                    }
                    Entry::Assistant(_) | Entry::User(_) | Entry::Message(_) => break 'scan,
                    _ => {}
                }
            }
            if start == 1 {
                break;
            }
            end = start - 1;
        }
        let mut appended = Vec::new();
        for call in missing {
            let entry = Entry::Tool(Outcome {
                children: Vec::new(),
                images: Vec::new(),
                id: call.id.clone(),
                status: Status::Unresolved,
                content: format!(
                    "unresolved outcome for call {} ({}): no result was recorded before the session closed",
                    call.id, call.name
                ),
            });
            let pos = self.append_entry(entry).await?;
            appended.push(pos);
        }
        if let Some(&last) = appended.last() {
            self.wait_confirmed(last).await?;
        }
        Ok(appended)
    }

    /// Wait until `pos` is confirmed (durably acknowledged), or the
    /// save channel faults. Driven by the confirmation watch the inbox
    /// updates on every acknowledgement — the same barrier idle
    /// appends (manual compaction, recovery) wait on.
    pub async fn wait_confirmed(&self, pos: Pos) -> ResultOf<()> {
        confirmation(pos, self.confirmed_rx.clone(), self.save_rx.clone()).await
    }

    /// Highest contiguous confirmed position accepted so far.
    pub fn confirmed_through(&self) -> Pos {
        let accepted = self
            .history
            .lock()
            .expect("accepted records lock poisoned")
            .accepted_max();
        self.confirmed.load(Ordering::SeqCst).min(accepted)
    }

    /// Append an entry outside a turn. Busy while a turn is active.
    pub fn append_entry(&self, entry: Entry) -> Pending<'_, ResultOf<Pos>> {
        let tx = self.cmd_tx.clone();
        Box::pin(async move {
            let (reply_tx, reply_rx) = oneshot::channel();
            tx.send(Command::ExternalAppend {
                entry,
                reply: reply_tx,
            })
            .map_err(|_| Fault::StaleTurn)?;
            reply_rx.await.map_err(|_| Fault::StaleTurn)?
        })
    }

    /// Append a namespaced extension entry outside a turn.
    pub fn append_extension(
        &self,
        owner: String,
        kind: String,
        payload: JsonValue,
    ) -> Pending<'_, ResultOf<Pos>> {
        self.append_entry(Entry::Extension(ExtensionEntry {
            owner,
            kind,
            payload,
        }))
    }

    /// Save a `persist = true` notice, during a turn or between turns. The
    /// record is display state that no request carries, so unlike
    /// [`Session::append_extension`] it is not refused while a turn runs.
    /// Only a save fault refuses it. The payload is described at
    /// [`crate::contracts::NOTICE_OWNER`].
    pub async fn record_notice(&self, payload: JsonValue) -> ResultOf<Pos> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::RecordNotice {
                payload,
                reply: reply_tx,
            })
            .map_err(|_| self.closed_fault())?;
        reply_rx.await.map_err(|_| self.closed_fault())?
    }

    /// Current selected (confirmed), pending and active-request effort.
    pub async fn effort_state(&self) -> ResultOf<EffortState> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::EffortState { reply: reply_tx })
            .map_err(|_| self.closed_fault())?;
        reply_rx.await.map_err(|_| self.closed_fault())?
    }

    /// Request a session effort selection. The record is appended now and
    /// becomes the selected value only after its save is confirmed; an
    /// unchanged request appends nothing. Use [`Session::wait_confirmed`]
    /// on the returned position to wait for confirmation.
    pub async fn set_effort(
        &self,
        choice: EffortChoice,
        diagnostic: JsonValue,
    ) -> ResultOf<EffortChange> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::SetEffort {
                choice,
                diagnostic,
                reply: reply_tx,
            })
            .map_err(|_| self.closed_fault())?;
        reply_rx.await.map_err(|_| self.closed_fault())?
    }

    /// Install a selection restored from history or launch configuration
    /// without appending a record.
    pub async fn restore_effort(&self, choice: EffortChoice) -> ResultOf<()> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::RestoreEffort {
                choice,
                reply: reply_tx,
            })
            .map_err(|_| self.closed_fault())?;
        reply_rx.await.map_err(|_| self.closed_fault())?
    }

    pub(crate) async fn save_failure(&self) -> Fault {
        let mut rx = self.save_rx.clone();
        let current = rx.borrow().clone();
        if let Some(fault) = current {
            return fault;
        }
        match rx.wait_for(|value| value.is_some()).await {
            Ok(value) => value
                .clone()
                .unwrap_or_else(|| Fault::Save("session writer stopped".into())),
            Err(_) => Fault::Save("session writer stopped".into()),
        }
    }

    pub async fn shutdown(self) -> ResultOf<()> {
        let Session {
            cmd_tx,
            inbox,
            writer,
            save_rx,
            ..
        } = self;

        let (ack_tx, ack_rx) = oneshot::channel();
        if cmd_tx.send(Command::Shutdown { reply: ack_tx }).is_ok() {
            let _ = ack_rx.await;
        }
        drop(cmd_tx);

        let inbox_result = join_result(inbox.await);
        let writer_result = join_result(writer.await);
        drop(save_rx);

        match (writer_result, inbox_result) {
            (Err(fault), _) => Err(fault),
            (Ok(()), Err(fault)) => Err(fault),
            (Ok(()), Ok(())) => Ok(()),
        }
    }

    fn closed_fault(&self) -> Fault {
        closed_fault(&self.save_rx)
    }
}

/// Wait until the store has confirmed `pos`, or a save fails.
async fn confirmation(
    pos: Pos,
    mut confirmed_rx: watch::Receiver<Pos>,
    mut save_rx: watch::Receiver<Option<Fault>>,
) -> ResultOf<()> {
    // The writer closes this when it stops. Confirmations it already sent
    // may still arrive then.
    let mut writing = true;
    loop {
        if *confirmed_rx.borrow() >= pos {
            return Ok(());
        }
        if let Some(fault) = save_rx.borrow().clone() {
            return Err(fault);
        }
        tokio::select! {
            changed = confirmed_rx.changed() => {
                if changed.is_err() && *confirmed_rx.borrow() < pos {
                    return Err(Fault::Save("session writer stopped".into()));
                }
            }
            changed = save_rx.changed(), if writing => writing = changed.is_ok(),
        }
    }
}

/// Why the inbox no longer answers.
fn closed_fault(save_rx: &watch::Receiver<Option<Fault>>) -> Fault {
    let current = save_rx.borrow().clone();
    current.unwrap_or(Fault::StaleTurn)
}

fn join_result<T>(result: Result<ResultOf<T>, JoinError>) -> ResultOf<T> {
    match result {
        Ok(inner) => inner,
        Err(error) => Err(Fault::Save(format!("session task failed: {error}"))),
    }
}

struct TurnHandle {
    turn: TurnId,
    tx: mpsc::UnboundedSender<Command>,
    history: Arc<Mutex<AcceptedHistory>>,
    confirmed: Arc<AtomicU64>,
    confirmed_rx: watch::Receiver<Pos>,
    save_rx: watch::Receiver<Option<Fault>>,
    backend: Option<Arc<dyn SessionBackend>>,
    session_id: Option<SessionId>,
    cancel: CancelToken,
    turn_span: tracing::Span,
}

impl ActiveTurn for TurnHandle {
    fn trace_span(&self) -> tracing::Span {
        self.turn_span.clone()
    }

    fn view(&self, through: Pos) -> Arc<dyn HistoryView> {
        bound_view(
            Arc::clone(&self.history),
            Arc::clone(&self.confirmed),
            self.backend.clone(),
            self.session_id.clone(),
            through,
        )
    }

    fn record(&self, entry: Entry) -> Pending<'_, ResultOf<Record>> {
        let tx = self.tx.clone();
        let turn = self.turn;
        Box::pin(async move {
            let (reply_tx, reply_rx) = oneshot::channel();
            tx.send(Command::Record {
                turn,
                entry,
                reply: reply_tx,
            })
            .map_err(|_| Fault::StaleTurn)?;
            reply_rx.await.map_err(|_| Fault::StaleTurn)?
        })
    }

    fn wait_confirmed(&self, pos: Pos) -> Pending<'_, ResultOf<()>> {
        let wait = confirmation(pos, self.confirmed_rx.clone(), self.save_rx.clone());
        Box::pin(wait)
    }

    fn end_step(&self, reason: StepEnd) -> Pending<'_, ResultOf<Next>> {
        let tx = self.tx.clone();
        let turn = self.turn;
        Box::pin(async move {
            let (reply_tx, reply_rx) = oneshot::channel();
            tx.send(Command::EndStep {
                turn,
                reason,
                reply: reply_tx,
            })
            .map_err(|_| Fault::StaleTurn)?;
            reply_rx.await.map_err(|_| Fault::StaleTurn)?
        })
    }

    fn progress(&self, preview: Preview) {
        let _ = self.tx.send(Command::Progress {
            turn: self.turn,
            preview,
        });
    }

    fn retrying(&self, wait: Option<RetryWait>) {
        let _ = self.tx.send(Command::Retrying {
            turn: self.turn,
            wait,
        });
    }

    fn report_call(&self, report: CallReport) {
        let _ = self.tx.send(Command::CallReport {
            turn: self.turn,
            report,
        });
    }

    fn check_active(&self) -> Pending<'_, ResultOf<()>> {
        let tx = self.tx.clone();
        let turn = self.turn;
        Box::pin(async move {
            let (reply_tx, reply_rx) = oneshot::channel();
            tx.send(Command::CheckActive {
                turn,
                reply: reply_tx,
            })
            .map_err(|_| Fault::StaleTurn)?;
            reply_rx.await.map_err(|_| Fault::StaleTurn)?
        })
    }

    fn cancel_token(&self) -> CancelToken {
        self.cancel.clone()
    }

    fn set_phase(&self, phase: Phase) {
        let _ = self.tx.send(Command::SetPhase {
            turn: self.turn,
            phase,
        });
    }

    fn effort_boundary(&self, through: Pos) -> Pending<'_, ResultOf<EffortSelectionBoundary>> {
        let tx = self.tx.clone();
        let turn = self.turn;
        Box::pin(async move {
            let (reply_tx, reply_rx) = oneshot::channel();
            tx.send(Command::EffortBoundary {
                turn,
                through,
                reply: reply_tx,
            })
            .map_err(|_| Fault::StaleTurn)?;
            reply_rx.await.map_err(|_| Fault::StaleTurn)?
        })
    }

    fn set_active_effort(&self, resolved: Option<ResolvedEffort>) {
        let _ = self.tx.send(Command::SetActiveEffort {
            turn: self.turn,
            resolved,
        });
    }
}

/// Locally held suffix of accepted entries: `[first, first + len)`.
/// In backend mode `first` starts after the persisted prefix and advances
/// as acknowledgements release entries; in memory mode it stays at 1.
#[derive(Debug)]
struct AcceptedHistory {
    first: Pos,
    records: Vec<Record>,
}

impl AcceptedHistory {
    fn new(first: Pos) -> AcceptedHistory {
        AcceptedHistory {
            first,
            records: Vec::new(),
        }
    }

    fn accepted_max(&self) -> Pos {
        if self.records.is_empty() {
            self.first - 1
        } else {
            self.first + self.records.len() as u64 - 1
        }
    }

    fn push(&mut self, record: Record) {
        debug_assert_eq!(record.pos, self.first + self.records.len() as u64);
        self.records.push(record);
    }

    fn pop_last(&mut self) {
        self.records.pop();
    }

    fn drop_through(&mut self, pos: Pos) {
        if pos < self.first {
            return;
        }
        let drop_count = ((pos - self.first + 1) as usize).min(self.records.len());
        self.records.drain(..drop_count);
        self.first += drop_count as u64;
    }

    /// Records in `[first, last]`, which must lie inside the held window.
    fn slice(&self, first: Pos, last: Pos) -> Vec<Record> {
        let from = (first - self.first) as usize;
        let to = (last - self.first + 1) as usize;
        self.records[from..to].to_vec()
    }
}

fn bound_view(
    history: Arc<Mutex<AcceptedHistory>>,
    confirmed: Arc<AtomicU64>,
    backend: Option<Arc<dyn SessionBackend>>,
    session_id: Option<SessionId>,
    through: Pos,
) -> Arc<dyn HistoryView> {
    let accepted = history
        .lock()
        .expect("accepted records lock poisoned")
        .accepted_max();
    Arc::new(BoundView {
        history,
        confirmed,
        through: through.min(accepted),
        backend,
        session_id,
    })
}

struct BoundView {
    history: Arc<Mutex<AcceptedHistory>>,
    confirmed: Arc<AtomicU64>,
    through: Pos,
    backend: Option<Arc<dyn SessionBackend>>,
    session_id: Option<SessionId>,
}

impl BoundView {
    fn validate(&self, first: Pos, last: Pos) -> ResultOf<()> {
        if first == 0 || last == 0 || first > last {
            return Err(Fault::Read(format!(
                "invalid history range {first}..={last}"
            )));
        }
        if last > self.through {
            return Err(Fault::Read(format!(
                "history range {first}..={last} exceeds view bound {}",
                self.through
            )));
        }
        let accepted = self
            .history
            .lock()
            .map_err(|_| Fault::Read("history view poisoned".into()))?
            .accepted_max();
        if last > accepted {
            return Err(Fault::Read(format!(
                "history range {first}..={last} exceeds accepted history {accepted}"
            )));
        }
        Ok(())
    }

    /// Merge the persisted prefix (served by the backend, when this is a
    /// backend-backed view) with the locally held pending suffix. Only the
    /// requested range is read from the backend; the lock is never held
    /// across the backend call.
    async fn fetch(&self, first: Pos, last: Pos) -> ResultOf<Vec<Record>> {
        let (window_first, pending) = {
            let history = self
                .history
                .lock()
                .map_err(|_| Fault::Read("history view poisoned".into()))?;
            let from = first.max(history.first);
            let to = last.min(history.accepted_max());
            let pending = if from <= to {
                history.slice(from, to)
            } else {
                Vec::new()
            };
            (history.first, pending)
        };
        let mut records = Vec::new();
        if first < window_first {
            let backend_end = last.min(window_first - 1);
            let (backend, id) = match (&self.backend, &self.session_id) {
                (Some(backend), Some(id)) => (backend, id),
                _ => {
                    return Err(Fault::Read(format!(
                        "history range {first}..={backend_end} is not held locally"
                    )));
                }
            };
            let page = backend.read(id, first, backend_end).await.map_err(|err| {
                Fault::Read(format!(
                    "backend read {first}..={backend_end} failed: {err:?}"
                ))
            })?;
            let expected = (backend_end - first + 1) as usize;
            if page.records.len() != expected
                || page
                    .records
                    .iter()
                    .enumerate()
                    .any(|(index, record)| record.pos != first + index as u64)
            {
                return Err(Fault::Read(format!(
                    "backend read {first}..={backend_end} returned a mismatched page"
                )));
            }
            records.extend(page.records);
        }
        records.extend(pending);
        Ok(records)
    }
}

impl HistoryView for BoundView {
    fn bound(&self) -> Pos {
        self.through
    }

    fn confirmed_through(&self) -> Pos {
        self.confirmed.load(Ordering::SeqCst).min(self.through)
    }

    fn read(&self, first: Pos, last: Pos) -> Pending<'_, ResultOf<Vec<Record>>> {
        Box::pin(async move {
            self.validate(first, last)?;
            self.fetch(first, last).await
        })
    }

    fn read_page(&self, first: Pos, last: Pos, limit: usize) -> Pending<'_, ResultOf<Page>> {
        Box::pin(async move {
            if limit == 0 {
                return Err(Fault::Invalid("read_page limit must be positive".into()));
            }
            self.validate(first, last)?;
            let end = last.min(first.saturating_add(limit as u64 - 1));
            let records = self.fetch(first, end).await?;
            Ok(Page {
                records,
                next: if end < last { Some(end + 1) } else { None },
            })
        })
    }

    fn latest(&self, owner: &str, key: &str) -> Pending<'_, ResultOf<Option<Record>>> {
        let owner = owner.to_string();
        let key = key.to_string();
        Box::pin(async move {
            let matches = |record: &Record| match &record.entry {
                Entry::Extension(ext) => ext.owner == owner && ext.payload.get(&key).is_some(),
                _ => false,
            };
            let (window_first, found) = {
                let history = self
                    .history
                    .lock()
                    .map_err(|_| Fault::Read("history view poisoned".into()))?;
                let found = history
                    .records
                    .iter()
                    .filter(|record| record.pos <= self.through)
                    .rev()
                    .find(|record| matches(record))
                    .cloned();
                (history.first, found)
            };
            if found.is_some() {
                return Ok(found);
            }
            if let (Some(backend), Some(id)) = (&self.backend, &self.session_id) {
                let end = self.through.min(window_first.saturating_sub(1));
                if end > 0 {
                    return backend.latest(id, end, &owner, &key).await;
                }
            }
            Ok(None)
        })
    }
}

struct InboxState {
    history: Arc<Mutex<AcceptedHistory>>,
    confirmed: Arc<AtomicU64>,
    backend: Option<Arc<dyn SessionBackend>>,
    session_id: Option<SessionId>,
    release_on_ack: bool,
    observe: Observe,
    live: Option<LiveHook>,
    next_pos: Pos,
    next_turn_id: TurnId,
    last_turn_id: TurnId,
    active: Option<TurnId>,
    held: Option<HeldEnd>,
    confirmed_through: Pos,
    save_fault: Option<Fault>,
    active_flag: Arc<AtomicBool>,
    context_use: Arc<Mutex<ContextUse>>,
    confirmed_tx: watch::Sender<Pos>,
    /// For turn handles, which wait for saves themselves.
    save_rx: watch::Receiver<Option<Fault>>,
    step: u64,
    attempt: u64,
    preview: PreviewState,
    calls: Vec<CallActivity>,
    /// Top-level call ids whose outcome entry was accepted this
    /// turn, plus their tracked descendant ids at acceptance.
    /// Reports parented by any of these arrive too late to attach
    /// (the parent is already saved) and are dropped, so a late
    /// child cannot leak into a later step or turn. Cleared with the turn,
    /// except that a fresh accepted top-level call removes its
    /// own id (ids may be reused across steps; descendant ids
    /// are Rust-assigned monotonic and stay recorded).
    recorded_parents: HashSet<String>,
    phase: Phase,
    turn_cancel: Option<CancelToken>,
    cancelling: bool,
    /// Steering queued for the active turn's next boundary.
    steering: VecDeque<Queued>,
    /// Undelivered steering of the last ended turn (see `Snapshot`).
    ended_undelivered: Option<Undelivered>,
    /// Messages from plugins and whether each may start or prolong a turn.
    /// Apart from the user's queue, so they never return to the composer.
    messages: VecDeque<(AgentMessage, bool)>,
    /// Follow-ups waiting for a later turn (in memory only).
    follow_ups: VecDeque<Queued>,
    next_queue_id: QueueId,
    /// What was last published of both, for [`Session::queue`].
    queue: Arc<Mutex<Vec<PendingInput>>>,
    follow_ups_paused: bool,
    /// A resume arrived while this turn was cancelling; the pending
    /// interruption must not re-pause the queue.
    resume_requested: bool,
    /// A follow-up already accepted into history, awaiting handoff
    /// via `take_next_turn`.
    ready_turn: Option<PendingTurn>,
    /// Confirmed selection: the value a step boundary freezes.
    effort_selected: EffortChoice,
    /// Accepted selection records awaiting confirmation, in position order.
    effort_pending: VecDeque<(Pos, EffortChoice)>,
    /// Resolved settings of the request currently being prepared or run.
    effort_active: Option<ResolvedEffort>,
    subscribers: Vec<Subscriber>,
    session_span: tracing::Span,
    turn_span: Option<tracing::Span>,
    turn_started: Option<Instant>,
}

/// A message the user wrote that waits to be sent.
struct Queued {
    id: QueueId,
    text: UserText,
}

struct Subscriber {
    reliable: mpsc::Sender<LiveEvent>,
    slot: Arc<PreviewSlot>,
    overflow: Arc<AtomicBool>,
}

impl InboxState {
    fn new(
        history: Arc<Mutex<AcceptedHistory>>,
        confirmed: Arc<AtomicU64>,
        observe: Observe,
        live: Option<LiveHook>,
        start_confirmed: Pos,
        release_on_ack: bool,
        backend: Option<Arc<dyn SessionBackend>>,
        session_id: Option<SessionId>,
        active_flag: Arc<AtomicBool>,
        context_use: Arc<Mutex<ContextUse>>,
        queue: Arc<Mutex<Vec<PendingInput>>>,
        confirmed_tx: watch::Sender<Pos>,
        save_rx: watch::Receiver<Option<Fault>>,
        session_span: tracing::Span,
    ) -> InboxState {
        InboxState {
            history,
            confirmed,
            backend,
            session_id,
            release_on_ack,
            observe,
            live,
            next_pos: start_confirmed + 1,
            next_turn_id: 1,
            last_turn_id: 0,
            active: None,
            held: None,
            confirmed_through: start_confirmed,
            save_fault: None,
            active_flag,
            context_use,
            confirmed_tx,
            save_rx,
            step: 0,
            attempt: 0,
            preview: PreviewState::default(),
            calls: Vec::new(),
            recorded_parents: HashSet::new(),
            phase: Phase::Idle,
            turn_cancel: None,
            cancelling: false,
            steering: VecDeque::new(),
            ended_undelivered: None,
            messages: VecDeque::new(),
            follow_ups: VecDeque::new(),
            next_queue_id: 1,
            queue,
            follow_ups_paused: false,
            resume_requested: false,
            ready_turn: None,
            effort_selected: EffortChoice::ProviderDefault,
            effort_pending: VecDeque::new(),
            effort_active: None,
            subscribers: Vec::new(),
            session_span,
            turn_span: None,
            turn_started: None,
        }
    }

    fn accepted_max(&self) -> Pos {
        self.next_pos - 1
    }

    fn active_turn_id(&self) -> TurnId {
        self.active.unwrap_or(self.last_turn_id)
    }

    fn is_active(&self, turn: TurnId) -> bool {
        self.active == Some(turn)
    }

    /// The turn that observers and live subscribers are told for a record
    /// that does not come from the loop. Live, it is 0 between turns, so it
    /// never lights up a finished turn's spinner.
    fn outside_turns(&self) -> (TurnId, TurnId) {
        let turn = self.active_turn_id();
        let running = self.active.is_some() || self.held.is_some();
        (turn, if running { turn } else { 0 })
    }

    fn sync_active_flag(&self) {
        self.active_flag.store(
            self.active.is_some() || self.held.is_some(),
            Ordering::SeqCst,
        );
    }

    /// Undelivered input: steering for the active turn, then
    /// follow-ups waiting for later turns (held while paused).
    fn pending_snapshot(&self) -> Vec<PendingInput> {
        let held = self.follow_ups_paused;
        self.steering
            .iter()
            .map(|queued| PendingInput {
                id: queued.id,
                kind: PendingKind::Steering,
                text: queued.text.text.clone(),
                chips: queued.text.chips.clone(),
            })
            .chain(self.follow_ups.iter().map(|queued| PendingInput {
                id: queued.id,
                kind: PendingKind::FollowUp { held },
                text: queued.text.text.clone(),
                chips: queued.text.chips.clone(),
            }))
            .collect()
    }

    fn publish_pending(&mut self) {
        let pending_input = self.pending_snapshot();
        self.queue.lock().unwrap().clone_from(&pending_input);
        self.broadcast_reliable(LiveEvent::PendingInput { pending_input });
    }

    fn enqueue(&mut self, text: UserText) -> Queued {
        let id = self.next_queue_id;
        self.next_queue_id += 1;
        Queued { id, text }
    }

    /// Take the messages with these ids out of the queue, in queue order.
    fn unqueue(&mut self, ids: &[QueueId]) -> Vec<Queued> {
        let mut taken = Vec::new();
        for queue in [&mut self.steering, &mut self.follow_ups] {
            let (out, stay) = std::mem::take(queue)
                .into_iter()
                .partition::<VecDeque<_>, _>(|queued| ids.contains(&queued.id));
            taken.extend(out);
            *queue = stay;
        }
        taken
    }

    /// See [`Session::change_queue`]. Starting a turn is left to the caller.
    fn change_queue(&mut self, change: QueueChange) -> ResultOf<Vec<String>> {
        if let Some(fault) = self.save_fault.clone() {
            return Err(fault);
        }
        let one;
        let ids = match &change {
            QueueChange::Take { ids } | QueueChange::Steer { ids } | QueueChange::Send { ids } => {
                ids.as_slice()
            }
            QueueChange::Move { id, .. } => {
                one = [*id];
                &one
            }
        };
        let waiting = |id: &QueueId| {
            let mut all = self.steering.iter().chain(&self.follow_ups);
            all.any(|queued| queued.id == *id)
        };
        if !ids.iter().all(waiting) {
            return Err(Fault::Invalid(
                "the queue changed; that message is no longer in it".to_string(),
            ));
        }
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut texts = Vec::new();
        match &change {
            QueueChange::Take { .. } => {
                let taken = self.unqueue(ids).into_iter();
                texts.extend(taken.map(|queued| queued.text.text));
            }
            QueueChange::Steer { .. } => {
                if self.active.is_none() || self.held.is_some() || self.cancelling {
                    return Err(Fault::Invalid(
                        "no turn is running that could take it".to_string(),
                    ));
                }
                let ids: Vec<_> = ids
                    .iter()
                    .copied()
                    .filter(|id| self.follow_ups.iter().any(|queued| queued.id == *id))
                    .collect();
                let steering = self.unqueue(&ids);
                self.steering.extend(steering);
            }
            QueueChange::Move { id, to } => {
                let from = self.follow_ups.iter().position(|queued| queued.id == *id);
                let Some(moved) = from.and_then(|from| self.follow_ups.remove(from)) else {
                    return Err(Fault::Invalid(
                        "the running turn gets that message next; it has no place to change"
                            .to_string(),
                    ));
                };
                self.follow_ups
                    .insert((*to).min(self.follow_ups.len()), moved);
            }
            QueueChange::Send { .. } => {
                let sent = self.unqueue(ids);
                let first = Queued {
                    id: sent[0].id,
                    text: UserText::join(sent.iter().map(|queued| &queued.text)),
                };
                self.follow_ups.push_front(first);
                self.follow_ups_paused = false;
                if let Some(turn) = self.active {
                    self.resume_requested = true;
                    // A turn that is already ending is not stopped.
                    let _ = self.cancel(turn);
                }
            }
        }
        self.publish_pending();
        Ok(texts)
    }

    fn cancel(&mut self, turn: TurnId) -> ResultOf<ControlReply> {
        if let Some(fault) = self.save_fault.clone() {
            return Err(fault);
        }
        if self.active != Some(turn) {
            return Err(Fault::StaleTurn);
        }
        if self.held.is_some() {
            // Final saving has begun: the original outcome stands and the
            // token is not fired.
            return Err(Fault::Busy);
        }
        self.cancelling = true;
        self.phase = Phase::Cancelling;
        if let Some(token) = &self.turn_cancel {
            token.cancel();
        }
        let session_id = self.session_id.clone().unwrap_or_default();
        let span = self.trace_span();
        tracing::debug!(
            name: "turn.cancel",
            target: "mote::session",
            parent: &span,
            session_id = %session_id,
            turn_id = turn,
            outcome = "stopping"
        );
        Ok(ControlReply::Stopping(turn))
    }

    fn snapshot(&self) -> Snapshot {
        let running = self.active.is_some() || self.held.is_some();
        Snapshot {
            session: self.session_id.clone(),
            ended_undelivered: self.ended_undelivered.clone(),
            turn: self.active,
            phase: if self.held.is_some() {
                Phase::Closing
            } else if self.active.is_some() {
                self.phase
            } else {
                Phase::Idle
            },
            step: if running { self.step } else { 0 },
            attempt: if running { self.attempt } else { 0 },
            through: self.accepted_max(),
            confirmed_through: self.confirmed_through,
            pending_input: self.pending_snapshot(),
            partial_reply: self.preview.text.clone(),
            partial_thinking: self.preview.thinking.clone(),
            provisional_tool: self.preview.tool.clone(),
            calls: self.calls.clone(),
            effort: self.effort_state(),
        }
    }

    fn effort_state(&self) -> EffortState {
        EffortState {
            selected: self.effort_selected,
            pending: self.effort_pending.back().map(|(_, choice)| *choice),
            active: self.effort_active.clone(),
        }
    }

    /// Newest accepted selection, confirmed or not: the no-op reference.
    fn effort_latest_choice(&self) -> EffortChoice {
        self.effort_pending
            .back()
            .map(|(_, choice)| *choice)
            .unwrap_or(self.effort_selected)
    }

    /// Apply every pending selection whose record is now confirmed.
    fn apply_effort_confirmed(&mut self, ack: Pos) -> bool {
        let mut applied = false;
        while let Some((pos, choice)) = self.effort_pending.front().copied() {
            if pos > ack {
                break;
            }
            self.effort_pending.pop_front();
            self.effort_selected = choice;
            applied = true;
        }
        if applied {
            self.publish_effort();
        }
        applied
    }

    fn publish_effort(&mut self) {
        let state = self.effort_state();
        self.broadcast_reliable(LiveEvent::Effort(state));
    }

    fn trace_span(&self) -> tracing::Span {
        self.turn_span
            .clone()
            .unwrap_or_else(|| self.session_span.clone())
    }

    fn save_origin(&self, turn_id: TurnId) -> SaveOrigin {
        let span = if turn_id == 0 || self.active.is_none() || self.turn_span.is_none() {
            self.session_span.clone()
        } else {
            self.turn_span.clone().expect("active turn has a span")
        };
        SaveOrigin {
            session_id: self.session_id.clone().unwrap_or_default(),
            turn_id,
            span,
        }
    }

    fn turn_end_fields(&mut self, outcome: &'static str) -> (String, TurnId, tracing::Span, u64) {
        let elapsed_ms = self
            .turn_started
            .map(|started| started.elapsed().as_millis() as u64)
            .unwrap_or(0);
        let session_id = self.session_id.clone().unwrap_or_default();
        let turn_id = self.active_turn_id();
        let span = self.trace_span();
        span.record("outcome", outcome);
        span.record("elapsed_ms", elapsed_ms);
        (session_id, turn_id, span, elapsed_ms)
    }

    /// Start a turn and announce it. Every turn starts here, so subscribers
    /// hear of each one before its records and until its one terminal event.
    fn begin_turn(&mut self, cause: TurnCause) -> TurnId {
        let turn_id = self.next_turn_id;
        self.next_turn_id += 1;
        self.last_turn_id = turn_id;
        self.active = Some(turn_id);
        self.sync_active_flag();
        self.ended_undelivered = None;
        self.step = 1;
        self.attempt = 1;
        self.preview = PreviewState::default();
        self.calls.clear();
        self.recorded_parents.clear();
        self.phase = Phase::Preparing;
        self.turn_cancel = Some(CancelToken::new());
        self.cancelling = false;
        self.resume_requested = false;
        self.steering.clear();
        let session_id = self.session_id.clone().unwrap_or_default();
        let span = tracing::info_span!(
            target: "mote::session",
            parent: &self.session_span,
            "turn",
            session_id = %session_id,
            turn_id = turn_id,
            outcome = Empty,
            elapsed_ms = Empty
        );
        tracing::info!(
            name: "turn.started",
            target: "mote::session",
            parent: &span,
            session_id = %session_id,
            turn_id = turn_id
        );
        self.turn_span = Some(span);
        self.turn_started = Some(Instant::now());
        self.broadcast_reliable(LiveEvent::Started {
            turn: turn_id,
            cause,
        });
        turn_id
    }

    /// Start a turn with `entry`, followed by the plugin messages that wait,
    /// and return the newest position. A record is refused only by a save
    /// fault, which has then ended the turn ([`Self::handle_save_fault`]).
    fn begin_turn_with(
        &mut self,
        entry: Entry,
        writer_tx: &WriterSender,
    ) -> ResultOf<(TurnId, Pos)> {
        let turn = self.begin_turn(match entry {
            Entry::Message(_) => TurnCause::Message,
            _ => TurnCause::Prompt,
        });
        let pos = self.accept(turn, turn, entry, writer_tx)?;
        let pos = self.drain_messages(turn, writer_tx)?.unwrap_or(pos);
        Ok((turn, pos))
    }

    fn next_step(&mut self) {
        self.step += 1;
        self.attempt = 1;
        self.preview = PreviewState::default();
        self.calls.clear();
        self.clear_preview_slots();
    }

    fn clear_finished_turn(&mut self) {
        if self.effort_active.take().is_some() {
            self.publish_effort();
        }
        self.step = 0;
        self.attempt = 0;
        self.preview = PreviewState::default();
        self.calls.clear();
        self.recorded_parents.clear();
        self.phase = Phase::Idle;
        self.turn_cancel = None;
        self.cancelling = false;
        self.resume_requested = false;
        self.steering.clear();
        self.clear_preview_slots();
        self.turn_span = None;
        self.turn_started = None;
    }

    fn make_handle(&self, turn: TurnId, tx: mpsc::UnboundedSender<Command>) -> Arc<dyn ActiveTurn> {
        Arc::new(TurnHandle {
            turn,
            tx,
            history: Arc::clone(&self.history),
            confirmed: Arc::clone(&self.confirmed),
            confirmed_rx: self.confirmed_tx.subscribe(),
            save_rx: self.save_rx.clone(),
            backend: self.backend.clone(),
            session_id: self.session_id.clone(),
            cancel: self.turn_cancel.clone().unwrap_or_default(),
            turn_span: self.trace_span(),
        }) as Arc<dyn ActiveTurn>
    }

    /// Take the steering this turn never delivered, in send order. A
    /// message is either recorded by a step boundary or returned here,
    /// never both. The caller publishes the queue after the turn's
    /// terminal event, when the queue has changed.
    fn take_undelivered(&mut self) -> Option<Undelivered> {
        let texts = self.steering.drain(..).map(|queued| queued.text.text);
        let texts: Vec<String> = texts.collect();
        (!texts.is_empty()).then(|| Undelivered::new(texts))
    }

    /// Record queued steering for this turn, once each, returning the
    /// newest accepted position.
    fn drain_steering(&mut self, turn: TurnId, writer_tx: &WriterSender) -> ResultOf<Pos> {
        let mut through = self.accepted_max();
        let mut drained = false;
        while let Some(queued) = self.steering.pop_front() {
            through = self.accept(turn, turn, Entry::User(queued.text), writer_tx)?;
            drained = true;
        }
        if drained {
            self.publish_pending();
        }
        Ok(self.drain_messages(turn, writer_tx)?.unwrap_or(through))
    }

    /// Record every waiting plugin message for this turn, returning the newest
    /// accepted position if there was one.
    fn drain_messages(&mut self, turn: TurnId, writer_tx: &WriterSender) -> ResultOf<Option<Pos>> {
        let mut through = None;
        while let Some((message, _)) = self.messages.pop_front() {
            through = Some(self.accept(turn, turn, Entry::Message(message), writer_tx)?);
        }
        Ok(through)
    }

    fn has_waking_message(&self) -> bool {
        self.messages.iter().any(|(_, wake)| *wake)
    }

    /// The user stopped the turn, or it failed: what is waiting must not
    /// start the agent again by itself. It joins the next turn.
    fn hold_messages(&mut self) {
        for (_, wake) in &mut self.messages {
            *wake = false;
        }
    }

    /// Accept the first unpaused follow-up, or else a waking plugin message,
    /// as a new turn awaiting handoff. Caller guarantees no turn is active or
    /// held.
    fn start_next_followup(
        &mut self,
        writer_tx: &WriterSender,
        turn_tx: &mpsc::WeakUnboundedSender<Command>,
    ) -> bool {
        if self.active.is_some() || self.held.is_some() || self.save_fault.is_some() {
            return false;
        }
        let Some(turn_tx) = turn_tx.upgrade() else {
            return false;
        };
        let entry = if !self.follow_ups_paused && !self.follow_ups.is_empty() {
            self.follow_ups
                .pop_front()
                .map(|queued| Entry::User(queued.text))
        } else if self.has_waking_message() {
            self.messages
                .pop_front()
                .map(|(message, _)| Entry::Message(message))
        } else {
            None
        };
        let Some(entry) = entry else {
            return false;
        };
        let Ok((turn, through)) = self.begin_turn_with(entry, writer_tx) else {
            return false;
        };
        let handle = self.make_handle(turn, turn_tx);
        self.ready_turn = Some(PendingTurn {
            turn,
            through,
            handle,
        });
        self.publish_pending();
        true
    }

    fn broadcast_reliable(&mut self, event: LiveEvent) {
        if let Some(live) = &self.live {
            live(&event);
        }
        let mut index = 0;
        while index < self.subscribers.len() {
            match self.subscribers[index].reliable.try_send(event.clone()) {
                Ok(()) => index += 1,
                Err(mpsc::error::TrySendError::Full(_)) => {
                    self.subscribers[index]
                        .overflow
                        .store(true, Ordering::SeqCst);
                    self.subscribers.remove(index);
                }
                Err(mpsc::error::TrySendError::Closed(_)) => {
                    self.subscribers.remove(index);
                }
            }
        }
    }

    fn broadcast_preview(&mut self, event: LiveEvent) {
        for subscriber in &self.subscribers {
            subscriber.slot.offer(Some(event.clone()));
        }
    }

    fn clear_preview_slots(&mut self) {
        for subscriber in &self.subscribers {
            subscriber.slot.offer(None);
        }
    }

    /// Attach compact records for tracked descendants to `outcome`
    /// before it is saved (ADR 0038): the model keeps receiving the
    /// single parent result, while history and the frontend retain
    /// every child, denials included. A descendant reported but not
    /// yet settled (cancellation grace expiry, an abandoned child)
    /// is recorded `Unresolved` — settled later, it stays late and
    /// is dropped by the recorded-parent guard instead of mutating
    /// the saved entry.
    ///
    /// Reports are applied through the same FIFO command channel as
    /// record commands, so by the time a parent outcome is recorded,
    /// every child that settled before the parent is already tracked.
    fn attach_children(&self, outcome: &mut Outcome) {
        let recorded: HashSet<&str> = outcome.children.iter().map(|c| c.id.as_str()).collect();
        let new_children: Vec<ChildCallRecord> = descendants(self.calls.iter(), &outcome.id)
            .into_iter()
            .filter(|activity| !recorded.contains(activity.id.as_str()))
            .map(|activity| {
                let status = activity
                    .outcome()
                    .map(|settled| settled.status.clone())
                    .unwrap_or(Status::Unresolved);
                ChildCallRecord::new(
                    activity.id.clone(),
                    activity.name.clone(),
                    activity.parent.clone().unwrap_or_default(),
                    status,
                )
            })
            .collect();
        outcome.children.extend(new_children);
    }

    fn apply_call_report(&mut self, report: &CallReport) -> CallActivity {
        let incoming = match report {
            CallReport::Provisional {
                id,
                name,
                parent,
                preview,
            } => CallActivity {
                id: id.clone(),
                name: name.clone(),
                parent: parent.clone(),
                state: CallState::Provisional,
                preview: Some(preview.clone()),
            },
            CallReport::Settled { outcome, parent } => CallActivity {
                id: outcome.id.clone(),
                name: String::new(),
                parent: parent.clone(),
                state: CallState::Settled(outcome.clone()),
                preview: None,
            },
        };
        merge_call(&mut self.calls, incoming)
    }

    fn sync_save_fault(&mut self, save_rx: &watch::Receiver<Option<Fault>>) {
        if self.save_fault.is_some() {
            return;
        }
        let current = save_rx.borrow().clone();
        if let Some(fault) = current {
            self.handle_save_fault(fault);
        }
    }

    fn handle_save_fault(&mut self, fault: Fault) {
        if self.save_fault.is_some() {
            return;
        }
        self.save_fault = Some(fault.clone());
        self.effort_pending.clear();
        if let Some(held) = self.held.take() {
            let _ = held.reply().send(Err(fault.clone()));
        }
        // Stop dispatch cleanly: signal pending operations, finish
        // the turn without starting queued work. The process is
        // expected to exit on this failure.
        if let Some(token) = &self.turn_cancel {
            token.cancel();
        }
        let had_turn = self.active.is_some();
        let turn = self.active_turn_id();
        if had_turn {
            let (session_id, turn_id, span, elapsed_ms) = self.turn_end_fields("failed");
            let category = fault.category();
            tracing::warn!(
                name: "turn.failed",
                target: "mote::session",
                parent: &span,
                session_id = %session_id,
                turn_id = turn_id,
                outcome = "failed",
                category = category,
                save_fault = true,
                through = self.accepted_max(),
                elapsed_ms = elapsed_ms
            );
        } else {
            let session_id = self.session_id.clone().unwrap_or_default();
            tracing::warn!(
                name: "session.save_failed",
                target: "mote::session",
                parent: &self.session_span,
                session_id = %session_id,
                turn_id = 0u64,
                outcome = "failed",
                category = fault.category()
            );
        }
        let undelivered = if had_turn {
            self.take_undelivered()
        } else {
            None
        };
        if had_turn {
            self.active = None;
            self.last_turn_id = turn;
            self.sync_active_flag();
            self.clear_finished_turn();
        }
        // A real turn's failure is observed and broadcast under its
        // id. An idle failure has no turn to observe against, but
        // live subscribers still get exactly one terminal Failed
        // (turn 0 sentinel) instead of hanging.
        let live_turn = if had_turn { turn } else { 0 };
        if had_turn {
            (self.observe)(turn, Event::Failed(fault.clone()));
        }
        let queue_changed = undelivered.is_some();
        self.broadcast_reliable(LiveEvent::Failed {
            turn: live_turn,
            fault,
            undelivered,
        });
        if queue_changed {
            self.publish_pending();
        }
    }

    /// Record a writer confirmation: advance the confirmed
    /// position, observe `Confirmed`, and broadcast it live (turn
    /// 0 sentinel on the live stream when idle). Returns true when
    /// the ack advanced the confirmed position.
    fn apply_confirmed(&mut self, ack: Pos, origin: &SaveOrigin) -> bool {
        if ack <= self.confirmed_through {
            return false;
        }
        let previous = self.confirmed_through;
        let batch_size = ack.saturating_sub(previous);
        self.confirmed_through = ack;
        self.confirmed.store(ack, Ordering::SeqCst);
        let _ = self.confirmed_tx.send(ack);
        self.apply_effort_confirmed(ack);
        if self.release_on_ack {
            self.history
                .lock()
                .expect("accepted records lock poisoned")
                .drop_through(ack);
        }
        let remaining = self.accepted_max().saturating_sub(ack);
        tracing::debug!(
            name: "save.confirmed",
            target: "mote::session",
            parent: &origin.span,
            session_id = %origin.session_id,
            turn_id = origin.turn_id,
            pos = ack,
            through = ack,
            batch_size = batch_size,
            remaining = remaining
        );
        let turn = self.active_turn_id();
        (self.observe)(turn, Event::Confirmed(ack));
        // Idle confirmations (external appends) use the turn 0 live
        // sentinel; observe keeps the last turn id.
        let live_turn = if self.active.is_some() || self.held.is_some() {
            turn
        } else {
            0
        };
        self.broadcast_reliable(LiveEvent::Confirmed {
            turn: live_turn,
            through: ack,
        });
        true
    }

    fn accept(
        &mut self,
        turn: TurnId,
        live_turn: TurnId,
        entry: Entry,
        writer_tx: &WriterSender,
    ) -> ResultOf<Pos> {
        if let Some(fault) = self.save_fault.clone() {
            return Err(fault);
        }
        let pos = self.next_pos;
        let record = Record { pos, entry };
        self.history
            .lock()
            .expect("accepted records lock poisoned")
            .push(record.clone());
        let accepted_record = record.clone();
        let origin = self.save_origin(live_turn);
        let kind = entry_kind(&record.entry);
        let queued = QueuedRecord {
            record,
            origin: origin.clone(),
            kind,
        };
        if writer_tx.send(queued).is_err() {
            self.history
                .lock()
                .expect("accepted records lock poisoned")
                .pop_last();
            let fault = Fault::Save("session writer is unavailable".into());
            self.handle_save_fault(fault.clone());
            return Err(fault);
        }
        self.next_pos += 1;
        tracing::debug!(
            name: "save.enqueued",
            target: "mote::session",
            parent: &origin.span,
            session_id = %origin.session_id,
            turn_id = origin.turn_id,
            pos = pos,
            kind = kind
        );
        if let Some(context_use) = ContextUse::after(&accepted_record.entry) {
            *self.context_use.lock().expect("context use lock poisoned") = context_use;
        }
        (self.observe)(turn, Event::Accepted(pos));
        self.broadcast_reliable(LiveEvent::Accepted {
            turn: live_turn,
            record: accepted_record,
        });
        Ok(pos)
    }

    fn resolve_held(
        &mut self,
        writer_tx: &WriterSender,
        turn_tx: &mpsc::WeakUnboundedSender<Command>,
    ) {
        let Some(through) = self.held.as_ref().map(HeldEnd::through) else {
            return;
        };
        if self.confirmed_through < through {
            return;
        }
        let held = self.held.take().expect("held end present");
        match held {
            HeldEnd::Answer { through, reply } => {
                self.finish_answer(through, reply, writer_tx, turn_tx)
            }
            HeldEnd::Failed { fault, reply, .. } => self.finish_failed(fault, reply),
            HeldEnd::Interrupted { through, reply } => self.finish_interrupted(through, reply),
        }
    }

    fn finish_answer(
        &mut self,
        through: Pos,
        reply: oneshot::Sender<ResultOf<Next>>,
        writer_tx: &WriterSender,
        turn_tx: &mpsc::WeakUnboundedSender<Command>,
    ) {
        let Some(turn) = self.active.take() else {
            let _ = reply.send(Err(Fault::StaleTurn));
            return;
        };
        self.last_turn_id = turn;
        self.sync_active_flag();
        let (session_id, turn_id, span, elapsed_ms) = self.turn_end_fields("completed");
        tracing::info!(
            name: "turn.completed",
            target: "mote::session",
            parent: &span,
            session_id = %session_id,
            turn_id = turn_id,
            outcome = "completed",
            through = through,
            elapsed_ms = elapsed_ms
        );
        (self.observe)(turn, Event::Completed(through));
        self.broadcast_reliable(LiveEvent::Completed { turn, through });
        self.clear_finished_turn();
        let _ = reply.send(Ok(Next::Closed));
        // Confirmed completion is the only automatic start: accept
        // the next follow-up (unless paused) as a ready turn.
        self.start_next_followup(writer_tx, turn_tx);
    }

    fn finish_interrupted(&mut self, through: Pos, reply: oneshot::Sender<ResultOf<Next>>) {
        let Some(turn) = self.active.take() else {
            let _ = reply.send(Err(Fault::StaleTurn));
            return;
        };
        self.last_turn_id = turn;
        self.sync_active_flag();
        let (session_id, turn_id, span, elapsed_ms) = self.turn_end_fields("interrupted");
        tracing::info!(
            name: "turn.interrupted",
            target: "mote::session",
            parent: &span,
            session_id = %session_id,
            turn_id = turn_id,
            outcome = "interrupted",
            through = through,
            elapsed_ms = elapsed_ms
        );
        (self.observe)(turn, Event::Interrupted(through));
        self.hold_messages();
        // Follow-ups pause until an explicit resume or removal.
        let was_held = self.follow_ups_paused;
        self.follow_ups_paused = !self.resume_requested;
        let undelivered = self.take_undelivered();
        self.ended_undelivered = undelivered.clone();
        let queue_changed = undelivered.is_some()
            || (was_held != self.follow_ups_paused && !self.follow_ups.is_empty());
        self.broadcast_reliable(LiveEvent::Interrupted {
            turn,
            through,
            undelivered,
        });
        self.clear_finished_turn();
        if queue_changed {
            self.publish_pending();
        }
        let _ = reply.send(Ok(Next::Closed));
    }

    fn finish_failed(&mut self, fault: Fault, reply: oneshot::Sender<ResultOf<Next>>) {
        let Some(turn) = self.active.take() else {
            let _ = reply.send(Err(Fault::StaleTurn));
            return;
        };
        self.last_turn_id = turn;
        self.sync_active_flag();
        let through = self.accepted_max();
        let (session_id, turn_id, span, elapsed_ms) = self.turn_end_fields("failed");
        let category = fault.category();
        let (stop, http_status) = match &fault {
            Fault::Model(error) => (error.stop.category(), error.http_status),
            _ => ("", None),
        };
        tracing::warn!(
            name: "turn.failed",
            target: "mote::session",
            parent: &span,
            session_id = %session_id,
            turn_id = turn_id,
            outcome = "failed",
            category = category,
            stop = stop,
            http_status = http_status,
            through = through,
            elapsed_ms = elapsed_ms
        );
        (self.observe)(turn, Event::Failed(fault.clone()));
        self.hold_messages();
        // A failed turn pauses queued follow-ups just as an interrupt does.
        let was_held = self.follow_ups_paused;
        self.follow_ups_paused = !self.resume_requested;
        let undelivered = self.take_undelivered();
        self.ended_undelivered = undelivered.clone();
        let queue_changed = undelivered.is_some()
            || (was_held != self.follow_ups_paused && !self.follow_ups.is_empty());
        self.broadcast_reliable(LiveEvent::Failed {
            turn,
            fault: fault.clone(),
            undelivered,
        });
        self.clear_finished_turn();
        if queue_changed {
            self.publish_pending();
        }
        let _ = reply.send(Err(fault));
    }
}

/// The activities descended from `root` through parent links, in the
/// order they were first reported. Each id reachable from `root` is
/// returned once, and the walk ends on any cycle. `root` itself is
/// returned only when a cycle leads back to it. The walk keeps an
/// explicit stack, so a deep chain does not recurse.
fn descendants<'a>(
    calls: impl Iterator<Item = &'a CallActivity> + Clone,
    root: &str,
) -> Vec<&'a CallActivity> {
    let mut children: HashMap<&'a str, Vec<&'a str>> = HashMap::new();
    for call in calls.clone() {
        if let Some(parent) = call.parent.as_deref() {
            children.entry(parent).or_default().push(call.id.as_str());
        }
    }
    let mut visited: HashSet<&'a str> = HashSet::new();
    let mut stack: Vec<&str> = vec![root];
    while let Some(parent) = stack.pop() {
        for &child in children.get(parent).into_iter().flatten() {
            if visited.insert(child) {
                stack.push(child);
            }
        }
    }
    calls
        .filter(|call| visited.contains(call.id.as_str()))
        .collect()
}

/// Merge one call-activity report into the active step's call list,
/// returning the merged entry. A settled report always wins; an
/// accepted report never downgrades a settled call; a provisional
/// report never downgrades an accepted or settled call.
fn merge_call(calls: &mut Vec<CallActivity>, incoming: CallActivity) -> CallActivity {
    let Some(existing) = calls.iter_mut().find(|call| call.id == incoming.id) else {
        calls.push(incoming.clone());
        return incoming;
    };
    if incoming.parent.is_some() {
        existing.parent = incoming.parent;
    }
    if !incoming.name.is_empty() {
        existing.name = incoming.name;
    }
    if incoming.preview.is_some() {
        existing.preview = incoming.preview;
    }
    match incoming.state {
        settled @ CallState::Settled(_) => existing.state = settled,
        CallState::Accepted => {
            if existing.outcome().is_none() {
                existing.state = CallState::Accepted;
            }
        }
        CallState::Provisional => {}
    }
    existing.clone()
}

async fn inbox_task(
    mut state: InboxState,
    mut cmd_rx: mpsc::UnboundedReceiver<Command>,
    writer_tx: WriterSender,
    mut report_rx: mpsc::UnboundedReceiver<Report>,
    save_rx: watch::Receiver<Option<Fault>>,
    turn_tx: mpsc::WeakUnboundedSender<Command>,
) -> ResultOf<()> {
    let mut report_open = true;

    loop {
        tokio::select! {
            cmd = cmd_rx.recv() => {
                let Some(cmd) = cmd else {
                    if let Some(held) = state.held.take() {
                        let _ = held.reply().send(Err(Fault::StaleTurn));
                    }
                    drop(writer_tx);
                    // The last owner may have been dropped precisely
                    // because it observed a save failure on the watch
                    // channel, racing this branch against the
                    // writer's Failed report. Drain the writer's
                    // remaining reports so a final failure is always
                    // broadcast before subscribers are dropped.
                    drain_reports(&mut state, &mut report_rx, &save_rx).await;
                    break;
                };
                state.sync_save_fault(&save_rx);
                match cmd {
                    Command::Submit { text, reply, turn_tx } => {
                        if let Some(fault) = state.save_fault.clone() {
                            let _ = reply.send(Err(fault));
                            continue;
                        }
                        if state.active.is_some() {
                            let _ = reply.send(Err(Fault::Busy));
                            continue;
                        }
                        let started = state
                            .begin_turn_with(Entry::User(text), &writer_tx)
                            .map(|(turn, pos)| (turn, pos, state.make_handle(turn, turn_tx)));
                        let _ = reply.send(started);
                    }
                    Command::Retry { reply, turn_tx } => {
                        if let Some(fault) = state.save_fault.clone() {
                            let _ = reply.send(Err(fault));
                            continue;
                        }
                        if state.active.is_some() {
                            let _ = reply.send(Err(Fault::Busy));
                            continue;
                        }
                        let turn = state.begin_turn(TurnCause::Retry);
                        let handle = state.make_handle(turn, turn_tx);
                        let _ = reply.send(Ok((turn, state.accepted_max(), handle)));
                    }
                    Command::Record { turn, entry, reply } => {
                        let mut entry = entry;
                        // Attach tracked descendants before the
                        // entry is accepted/saved (and before the
                        // settled clone below) so history, the
                        // frontend snapshot, and reopen all see
                        // the same compact child records, and the
                        // model is told what they did when the call
                        // did not succeed.
                        if let Entry::Tool(outcome) = &mut entry {
                            state.attach_children(outcome);
                            outcome.account_for_children();
                        }
                        let is_assistant = matches!(entry, Entry::Assistant(_));
                        let accepted_calls: Vec<(String, String)> = match &entry {
                            Entry::Assistant(reply) => reply
                                .calls
                                .iter()
                                .map(|call| (call.id.clone(), call.name.clone()))
                                .collect(),
                            _ => Vec::new(),
                        };
                        let settled_outcome: Option<Outcome> = match &entry {
                            Entry::Tool(outcome) => Some(outcome.clone()),
                            _ => None,
                        };
                        let result = if let Some(fault) = state.save_fault.clone() {
                            Err(fault)
                        } else if !state.is_active(turn) {
                            Err(Fault::StaleTurn)
                        } else if state.held.is_some() {
                            Err(Fault::Busy)
                        } else {
                            let as_accepted = entry.clone();
                            state
                                .accept(turn, turn, entry, &writer_tx)
                                .map(|pos| Record {
                                    pos,
                                    entry: as_accepted,
                                })
                        };
                        if result.is_ok() {
                            if is_assistant {
                                state.preview = PreviewState::default();
                                state.clear_preview_slots();
                            }
                            for (id, name) in accepted_calls {
                                // A fresh top-level call may reuse an
                                // earlier step's id (no cross-step
                                // uniqueness is enforced; providers
                                // dedup only within one reply). Re-arm
                                // only its own top-level id so its
                                // children report and attach normally.
                                // Recorded descendant ids stay in the
                                // set for the turn: child ids are
                                // Rust-assigned from a monotonic
                                // sequence, so fresh children never
                                // collide with them, and stale reports
                                // for settled descendants still drop.
                                state.recorded_parents.remove(&id);
                                merge_call(
                                    &mut state.calls,
                                    CallActivity {
                                        id,
                                        name,
                                        parent: None,
                                        state: CallState::Accepted,
                                        preview: None,
                                    },
                                );
                            }
                            if let Some(outcome) = settled_outcome {
                                // Close this parent (and its tracked
                                // descendants) to late reports: anything
                                // parented by these ids from now on
                                // settles after the save and must not
                                // affect later steps or turns.
                                let descendant_ids: Vec<String> =
                                    descendants(state.calls.iter(), &outcome.id)
                                        .into_iter()
                                        .map(|call| call.id.clone())
                                        .collect();
                                state.recorded_parents.insert(outcome.id.clone());
                                state.recorded_parents.extend(descendant_ids);
                                let id = outcome.id.clone();
                                merge_call(
                                    &mut state.calls,
                                    CallActivity {
                                        id,
                                        name: String::new(),
                                        parent: None,
                                        state: CallState::Settled(outcome),
                                        preview: None,
                                    },
                                );
                            }
                        }
                        let _ = reply.send(result);
                    }
                    Command::EndStep { turn, reason, reply } => {
                        if let Some(fault) = state.save_fault.clone() {
                            let _ = reply.send(Err(fault));
                            continue;
                        }
                        if !state.is_active(turn) {
                            let _ = reply.send(Err(Fault::StaleTurn));
                            continue;
                        }
                        if state.held.is_some() {
                            let _ = reply.send(Err(Fault::Busy));
                            continue;
                        }
                        // Cancellation requested before this boundary
                        // converts it: no further continuation is
                        // honoured, and the interruption waits for the
                        // same save barrier as a normal ending.
                        if state.cancelling
                            && matches!(
                                reason,
                                StepEnd::Tools | StepEnd::Answer | StepEnd::Workflow(_)
                            )
                        {
                            let through = state.accepted_max();
                            if state.confirmed_through >= through {
                                state.finish_interrupted(through, reply);
                            } else {
                                state.held = Some(HeldEnd::Interrupted { through, reply });
                            }
                            continue;
                        }
                        match reason {
                            StepEnd::Tools => {
                                match state.drain_steering(turn, &writer_tx) {
                                    Ok(through) => {
                                        state.next_step();
                                        let _ = reply.send(Ok(Next::Continue(through)));
                                    }
                                    Err(fault) => {
                                        let _ = reply.send(Err(fault));
                                    }
                                }
                            }
                            StepEnd::Answer => {
                                if !state.steering.is_empty() || state.has_waking_message() {
                                    // Steering or a waking message
                                    // pending at the answer boundary:
                                    // record it once and continue the
                                    // turn.
                                    match state.drain_steering(turn, &writer_tx) {
                                        Ok(through) => {
                                            state.next_step();
                                            let _ = reply.send(Ok(Next::Continue(through)));
                                        }
                                        Err(fault) => {
                                            let _ = reply.send(Err(fault));
                                        }
                                    }
                                } else {
                                    let through = state.accepted_max();
                                    if state.confirmed_through >= through {
                                        state.finish_answer(through, reply, &writer_tx, &turn_tx);
                                    } else {
                                        state.held = Some(HeldEnd::Answer { through, reply });
                                    }
                                }
                            }
                            StepEnd::Interrupted => {
                                let through = state.accepted_max();
                                if state.confirmed_through >= through {
                                    state.finish_interrupted(through, reply);
                                } else {
                                    state.held = Some(HeldEnd::Interrupted { through, reply });
                                }
                            }
                            StepEnd::Workflow(feedback) => {
                                let mut result = Ok(Next::Continue(state.accepted_max()));
                                for fb in feedback {
                                    let entry = Entry::Extension(ExtensionEntry {
                                        owner: fb.owner,
                                        kind: FEEDBACK_KIND.to_string(),
                                        payload: serde_json::json!({
                                            "source": fb.source,
                                            "text": fb.text,
                                        }),
                                    });
                                    match state.accept(turn, turn, entry, &writer_tx) {
                                        Ok(_) => result = Ok(Next::Continue(state.accepted_max())),
                                        Err(fault) => {
                                            result = Err(fault);
                                            break;
                                        }
                                    }
                                }
                                match result {
                                    Ok(_) => match state.drain_steering(turn, &writer_tx) {
                                        Ok(through) => {
                                            state.next_step();
                                            let _ = reply.send(Ok(Next::Continue(through)));
                                        }
                                        Err(fault) => {
                                            let _ = reply.send(Err(fault));
                                        }
                                    },
                                    Err(fault) => {
                                        let _ = reply.send(Err(fault));
                                    }
                                }
                            }
                            StepEnd::Failed(fault) => {
                                let through = state.accepted_max();
                                if state.confirmed_through >= through {
                                    state.finish_failed(fault, reply);
                                } else {
                                    state.held = Some(HeldEnd::Failed {
                                        through,
                                        fault,
                                        reply,
                                    });
                                }
                            }
                        }
                    }
                    Command::CheckActive { turn, reply } => {
                        let result = if let Some(fault) = state.save_fault.clone() {
                            Err(fault)
                        } else if state.is_active(turn) && state.cancelling {
                            Err(Fault::Cancelled)
                        } else if state.is_active(turn) {
                            Ok(())
                        } else {
                            Err(Fault::StaleTurn)
                        };
                        let _ = reply.send(result);
                    }
                    Command::Progress { turn, preview } => {
                        if state.save_fault.is_some()
                            || state.held.is_some()
                            || !state.is_active(turn)
                        {
                            continue;
                        }
                        state.preview.update(&preview);
                        state.broadcast_preview(LiveEvent::Preview {
                            turn,
                            step: state.step,
                            attempt: state.attempt,
                            preview: state.preview.clone(),
                        });
                        (state.observe)(turn, Event::Preview(preview));
                    }
                    Command::Retrying { turn, wait } => {
                        if state.save_fault.is_some()
                            || state.held.is_some()
                            || !state.is_active(turn)
                        {
                            continue;
                        }
                        state.attempt += 1;
                        state.preview = PreviewState::default();
                        state.clear_preview_slots();
                        state.broadcast_reliable(LiveEvent::Retrying {
                            turn,
                            step: state.step,
                            attempt: state.attempt,
                            wait: wait.clone(),
                        });
                        (state.observe)(turn, Event::Retrying(wait));
                    }
                    Command::CallReport { turn, report } => {
                        if state.save_fault.is_some()
                            || state.held.is_some()
                            || !state.is_active(turn)
                        {
                            continue;
                        }
                        // Late cleanup: a report whose parent (or
                        // whose own id) was already recorded this
                        // turn settles after the parent's save. Drop
                        // it instead of merging it into a later
                        // step's call list, where it could attach
                        // to a future call reusing the parent id.
                        let (report_id, report_parent): (&str, Option<&str>) = match &report {
                            CallReport::Provisional {
                                id, parent, ..
                            } => (id.as_str(), parent.as_deref()),
                            CallReport::Settled { outcome, parent } => {
                                (outcome.id.as_str(), parent.as_deref())
                            }
                        };
                        if state.recorded_parents.contains(report_id)
                            || report_parent
                                .is_some_and(|parent| state.recorded_parents.contains(parent))
                        {
                            continue;
                        }
                        let call = state.apply_call_report(&report);
                        state.broadcast_reliable(LiveEvent::Call {
                            turn,
                            step: state.step,
                            attempt: state.attempt,
                            call,
                        });
                    }
                    Command::Steer { turn, text, reply } => {
                        let result = if let Some(fault) = state.save_fault.clone() {
                            Err(fault)
                        } else if state.active == Some(turn)
                            && state.held.is_none()
                            && !state.cancelling
                        {
                            let queued = state.enqueue(text);
                            state.steering.push_back(queued);
                            state.publish_pending();
                            Ok(ControlReply::Queued(turn))
                        } else {
                            Err(Fault::StaleTurn)
                        };
                        let _ = reply.send(result);
                    }
                    Command::FollowUp { text, reply } => {
                        let result = if let Some(fault) = state.save_fault.clone() {
                            Err(fault)
                        } else {
                            // A pause only holds older follow-ups: when
                            // none are waiting, the new one starts as usual.
                            if state.follow_ups.is_empty() {
                                state.follow_ups_paused = false;
                            }
                            let queued = state.enqueue(text);
                            state.follow_ups.push_back(queued);
                            state.publish_pending();
                            Ok(ControlReply::QueuedForLater)
                        };
                        let _ = reply.send(result);
                    }
                    Command::Message {
                        message,
                        wake,
                        reply,
                    } => {
                        let result = match state.save_fault.clone() {
                            Some(fault) => Err(fault),
                            None => {
                                state.messages.push_back((message, wake && !state.cancelling));
                                Ok(())
                            }
                        };
                        let _ = reply.send(result);
                    }
                    Command::Cancel { turn, reply } => {
                        let result = state.cancel(turn);
                        if let Err(fault) = &result {
                            let session_id = state.session_id.clone().unwrap_or_default();
                            let span = state.trace_span();
                            tracing::debug!(
                                name: "turn.cancel",
                                target: "mote::session",
                                parent: &span,
                                session_id = %session_id,
                                turn_id = turn,
                                outcome = fault.category()
                            );
                        }
                        let _ = reply.send(result);
                    }
                    Command::ResumeFollowUps { reply } => {
                        let result = if let Some(fault) = state.save_fault.clone() {
                            Err(fault)
                        } else {
                            state.follow_ups_paused = false;
                            state.publish_pending();
                            if state.cancelling {
                                state.resume_requested = true;
                            }
                            if state.active.is_none() {
                                state.start_next_followup(&writer_tx, &turn_tx);
                            }
                            Ok(state.ready_turn.take())
                        };
                        let _ = reply.send(result);
                    }
                    Command::TakeNextTurn { reply } => {
                        let result = if let Some(fault) = state.save_fault.clone() {
                            Err(fault)
                        } else {
                            if state.ready_turn.is_none() && state.active.is_none() {
                                state.start_next_followup(&writer_tx, &turn_tx);
                            }
                            Ok(state.ready_turn.take())
                        };
                        let _ = reply.send(result);
                    }
                    Command::ChangeQueue { change, reply } => {
                        let send = matches!(change, QueueChange::Send { .. });
                        let result = state.change_queue(change).map(|texts| {
                            let started = send
                                && state.active.is_none()
                                && state.start_next_followup(&writer_tx, &turn_tx);
                            let turn = started.then(|| state.ready_turn.take()).flatten();
                            (texts, turn)
                        });
                        let _ = reply.send(result);
                    }
                    Command::SetPhase { turn, phase } => {
                        if state.is_active(turn)
                            && state.held.is_none()
                            && !state.cancelling
                            && matches!(phase, Phase::Preparing | Phase::Executing)
                        {
                            state.phase = phase;
                        }
                    }
                    Command::Attach { reply } => {
                        if let Some(fault) = state.save_fault.clone() {
                            // After a fatal save failure a new
                            // subscriber would miss the terminal
                            // Failed event and could overflow-hide
                            // it on reattach; surface the fault here.
                            let _ = reply.send(Err(fault));
                            continue;
                        }
                        let (reliable_tx, reliable_rx) = mpsc::channel(LIVE_CAPACITY);
                        let slot = Arc::new(PreviewSlot::new());
                        let overflow = Arc::new(AtomicBool::new(false));
                        state.subscribers.push(Subscriber {
                            reliable: reliable_tx,
                            slot: Arc::clone(&slot),
                            overflow: Arc::clone(&overflow),
                        });
                        let attachment = Attachment {
                            snapshot: state.snapshot(),
                            receiver: LiveReceiver::new(reliable_rx, slot, overflow),
                        };
                        let _ = reply.send(Ok(attachment));
                    }
                    Command::ExternalAppend { entry, reply } => {
                        let result = if let Some(fault) = state.save_fault.clone() {
                            Err(fault)
                        } else if state.active.is_some() || state.held.is_some() {
                            Err(Fault::Busy)
                        } else {
                            // Idle appends belong to no turn: on the
                            // live stream they carry the turn 0
                            // sentinel so they never light up a
                            // finished turn's spinner. The reliable
                            // observe stream keeps the last turn id.
                            let turn = state.active_turn_id();
                            state.accept(turn, 0, entry, &writer_tx)
                        };
                        let _ = reply.send(result);
                    }
                    Command::RecordNotice { payload, reply } => {
                        let (turn, live_turn) = state.outside_turns();
                        let entry = Entry::Extension(ExtensionEntry {
                            owner: NOTICE_OWNER.to_string(),
                            kind: NOTICE_KIND.to_string(),
                            payload,
                        });
                        // A save fault is returned from here.
                        let _ = reply.send(state.accept(turn, live_turn, entry, &writer_tx));
                    }
                    Command::SetEffort {
                        choice,
                        diagnostic,
                        reply,
                    } => {
                        let result = if let Some(fault) = state.save_fault.clone() {
                            Err(fault)
                        } else if state.effort_latest_choice() == choice {
                            Ok(EffortChange::Unchanged)
                        } else {
                            let (turn, live_turn) = state.outside_turns();
                            let entry = Entry::Extension(ExtensionEntry {
                                owner: EFFORT_OWNER.to_string(),
                                kind: EFFORT_KIND.to_string(),
                                payload: serde_json::json!({
                                    "version": 1,
                                    EFFORT_REQUESTED_KEY: choice,
                                    "diagnostic": diagnostic,
                                }),
                            });
                            match state.accept(turn, live_turn, entry, &writer_tx) {
                                Ok(pos) => {
                                    state.effort_pending.push_back((pos, choice));
                                    state.publish_effort();
                                    Ok(EffortChange::Recorded(pos))
                                }
                                Err(fault) => Err(fault),
                            }
                        };
                        let _ = reply.send(result);
                    }
                    Command::RestoreEffort { choice, reply } => {
                        let result = if let Some(fault) = state.save_fault.clone() {
                            Err(fault)
                        } else {
                            if state.effort_selected != choice {
                                state.effort_selected = choice;
                                state.publish_effort();
                            }
                            Ok(())
                        };
                        let _ = reply.send(result);
                    }
                    Command::EffortState { reply } => {
                        let result = match state.save_fault.clone() {
                            Some(fault) => Err(fault),
                            None => Ok(state.effort_state()),
                        };
                        let _ = reply.send(result);
                    }
                    Command::EffortBoundary {
                        turn,
                        through,
                        reply,
                    } => {
                        let result = if let Some(fault) = state.save_fault.clone() {
                            Err(fault)
                        } else if !state.is_active(turn) {
                            Err(Fault::StaleTurn)
                        } else {
                            Ok(EffortSelectionBoundary {
                                through,
                                requested: state.effort_selected,
                            })
                        };
                        let _ = reply.send(result);
                    }
                    Command::SetActiveEffort { turn, resolved } => {
                        if state.is_active(turn) && state.effort_active != resolved {
                            state.effort_active = resolved;
                            state.publish_effort();
                        }
                    }
                    Command::Shutdown { reply } => {
                        state.sync_save_fault(&save_rx);
                        if state.save_fault.is_none()
                            && let Some(held) = state.held.take()
                        {
                            let _ = held.reply().send(Err(Fault::StaleTurn));
                        }
                        drop(writer_tx);
                        // A failure persisted by a still-running
                        // writer must reach live subscribers before
                        // this receiver closes.
                        drain_reports(&mut state, &mut report_rx, &save_rx).await;
                        let result = match state.save_fault.clone() {
                            Some(fault) => Err(fault),
                            None => Ok(()),
                        };
                        let _ = reply.send(());
                        return result;
                    }
                }
            }
            report = report_rx.recv(), if report_open => {
                let Some(report) = report else {
                    report_open = false;
                    if state.save_fault.is_none() {
                        state.handle_save_fault(Fault::Save("session writer stopped".into()));
                    }
                    continue;
                };
                state.sync_save_fault(&save_rx);
                match report {
                    Report::Confirmed { ack, origin } => {
                        if state.save_fault.is_some() {
                            continue;
                        }
                        if state.apply_confirmed(ack, &origin) {
                            state.resolve_held(&writer_tx, &turn_tx);
                        }
                    }
                    Report::Failed(fault) => {
                        state.handle_save_fault(fault);
                    }
                }
            }
        }
    }

    match state.save_fault {
        Some(fault) => Err(fault),
        None => Ok(()),
    }
}

/// Consume writer reports until the writer exits or a save fault
/// has been handled, so the final failure is broadcast to live
/// subscribers before the inbox state (and with it every
/// subscriber sender) is dropped. The watch channel is synced
/// first and after every report: the writer publishes the fault
/// there before sending its Failed report, so either racing exit
/// path of the inbox loop observes it. The caller has already
/// dropped the writer sender, so the writer finishes its queued
/// records and then closes the report channel.
async fn drain_reports(
    state: &mut InboxState,
    report_rx: &mut mpsc::UnboundedReceiver<Report>,
    save_rx: &watch::Receiver<Option<Fault>>,
) {
    state.sync_save_fault(save_rx);
    if state.save_fault.is_some() {
        return;
    }
    while let Some(report) = report_rx.recv().await {
        state.sync_save_fault(save_rx);
        match report {
            Report::Confirmed { ack, origin } => {
                if state.save_fault.is_none() {
                    state.apply_confirmed(ack, &origin);
                }
            }
            Report::Failed(fault) => {
                state.handle_save_fault(fault);
                break;
            }
        }
        if state.save_fault.is_some() {
            break;
        }
    }
    state.sync_save_fault(save_rx);
}

async fn writer_task(
    store: Arc<dyn Store>,
    mut rx: mpsc::UnboundedReceiver<QueuedRecord>,
    report_tx: mpsc::UnboundedSender<Report>,
    save_tx: watch::Sender<Option<Fault>>,
) -> ResultOf<()> {
    while let Some(queued) = rx.recv().await {
        let QueuedRecord {
            record,
            origin,
            kind,
        } = queued;
        let expected = record.pos;
        let started = Instant::now();
        let span = tracing::debug_span!(
            target: "mote::session",
            parent: &origin.span,
            "save.record",
            session_id = %origin.session_id,
            turn_id = origin.turn_id,
            pos = expected,
            kind = kind,
            outcome = Empty,
            elapsed_ms = Empty
        );
        let result = match span
            .in_scope(|| store.append(record))
            .instrument(span.clone())
            .await
        {
            Ok(confirmed) if confirmed == expected => Ok(confirmed),
            Ok(confirmed) => Err(Fault::Save(format!(
                "store acknowledged position {confirmed} for record {expected}"
            ))),
            Err(Fault::Save(message)) => Err(Fault::Save(message)),
            Err(other) => Err(Fault::Save(format!("store append failed: {other:?}"))),
        };
        let elapsed_ms = started.elapsed().as_millis() as u64;
        match result {
            Ok(confirmed) => {
                span.record("outcome", "confirmed");
                span.record("elapsed_ms", elapsed_ms);
                tracing::debug!(
                    name: "save.ack",
                    target: "mote::session",
                    parent: &span,
                    session_id = %origin.session_id,
                    turn_id = origin.turn_id,
                    pos = expected,
                    confirmed = confirmed,
                    kind = kind,
                    elapsed_ms = elapsed_ms
                );
                let _ = report_tx.send(Report::Confirmed {
                    ack: confirmed,
                    origin,
                });
            }
            Err(fault) => {
                span.record("outcome", "failed");
                span.record("elapsed_ms", elapsed_ms);
                tracing::warn!(
                    name: "save.failed",
                    target: "mote::session",
                    parent: &span,
                    session_id = %origin.session_id,
                    turn_id = origin.turn_id,
                    pos = expected,
                    kind = kind,
                    category = fault.category(),
                    elapsed_ms = elapsed_ms
                );
                save_tx.send_replace(Some(fault.clone()));
                let _ = report_tx.send(Report::Failed(fault.clone()));
                return Err(fault);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::time::Duration;

    use crate::contracts::{Call, Outcome, Reply, Status, Stop, ToolPreview};

    const WAIT: Duration = Duration::from_secs(5);

    /// With every id 1, as [`steering`] and [`follow_up`] make them.
    fn unnumbered(mut inputs: Vec<PendingInput>) -> Vec<PendingInput> {
        for input in &mut inputs {
            input.id = 1;
        }
        inputs
    }

    fn steering(text: &str) -> PendingInput {
        PendingInput {
            id: 1,
            kind: PendingKind::Steering,
            text: text.to_string(),
            chips: Vec::new(),
        }
    }

    fn follow_up(text: &str, held: bool) -> PendingInput {
        PendingInput {
            id: 1,
            kind: PendingKind::FollowUp { held },
            text: text.to_string(),
            chips: Vec::new(),
        }
    }

    type TurnEvent = (TurnId, Event);

    pub(crate) struct AppendRequest {
        pub(crate) record: Record,
        pub(crate) reply: oneshot::Sender<ResultOf<Pos>>,
    }

    struct ControlledStore {
        tx: mpsc::UnboundedSender<AppendRequest>,
    }

    impl Store for ControlledStore {
        fn append(&self, record: Record) -> Pending<'_, ResultOf<Pos>> {
            let tx = self.tx.clone();
            Box::pin(async move {
                let (reply, reply_rx) = oneshot::channel();
                tx.send(AppendRequest { record, reply })
                    .map_err(|_| Fault::Save("test store closed".into()))?;
                reply_rx
                    .await
                    .map_err(|_| Fault::Save("test store dropped ack".into()))?
            })
        }
    }

    pub(crate) fn controlled_store() -> (Arc<dyn Store>, mpsc::UnboundedReceiver<AppendRequest>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (Arc::new(ControlledStore { tx }), rx)
    }

    fn test_session(store: Arc<dyn Store>) -> (Session, mpsc::UnboundedReceiver<TurnEvent>) {
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let observe: Observe = Arc::new(move |turn, event| {
            let _ = event_tx.send((turn, event));
        });
        (start(store, observe), event_rx)
    }

    /// Record `entry` and return its position.
    async fn recorded(turn: &Arc<dyn ActiveTurn>, entry: Entry) -> ResultOf<Pos> {
        Ok(turn.record(entry).await?.pos)
    }

    pub(crate) async fn next_append(
        rx: &mut mpsc::UnboundedReceiver<AppendRequest>,
    ) -> AppendRequest {
        tokio::time::timeout(WAIT, rx.recv())
            .await
            .expect("timed out waiting for store append")
            .expect("store channel closed")
    }

    async fn next_event(rx: &mut mpsc::UnboundedReceiver<TurnEvent>) -> TurnEvent {
        tokio::time::timeout(WAIT, rx.recv())
            .await
            .expect("timed out waiting for event")
            .expect("event channel closed")
    }

    fn assistant_call(id: &str, name: &str) -> Entry {
        Entry::Assistant(Reply {
            thinking: String::new(),
            sources: Vec::new(),
            effort: None,
            replay: None,

            usage: None,
            metadata: None,
            text: String::new(),
            calls: vec![Call {
                id: id.to_string(),
                name: name.to_string(),
                args: "{}".to_string(),
            }],
        })
    }

    fn tool_outcome(id: &str) -> Entry {
        Entry::Tool(Outcome {
            children: Vec::new(),
            images: Vec::new(),
            id: id.to_string(),
            status: Status::Succeeded,
            content: "ok".to_string(),
        })
    }

    async fn record_confirmed(
        turn: &Arc<dyn ActiveTurn>,
        store_rx: &mut mpsc::UnboundedReceiver<AppendRequest>,
        event_rx: &mut mpsc::UnboundedReceiver<TurnEvent>,
        turn_id: TurnId,
        entry: Entry,
        pos: Pos,
    ) {
        assert_eq!(recorded(turn, entry.clone()).await, Ok(pos));
        assert_eq!(next_event(event_rx).await, (turn_id, Event::Accepted(pos)));
        let request = next_append(store_rx).await;
        assert_eq!(request.record, Record { pos, entry });
        request.reply.send(Ok(pos)).expect("send ack");
        assert_eq!(next_event(event_rx).await, (turn_id, Event::Confirmed(pos)));
    }

    #[tokio::test]
    async fn held_confirmation_keeps_entry_readable_and_closes_after_final_ack() {
        let (store, mut store_rx) = controlled_store();
        let (session, mut event_rx) = test_session(store);

        let (turn_id, first_pos, turn) = session.submit("fix the typo".into()).await.unwrap();
        assert_eq!((turn_id, first_pos), (1, 1));
        assert_eq!(
            session.submit("too early".into()).await.map(|_| ()),
            Err(Fault::Busy)
        );

        assert_eq!(next_event(&mut event_rx).await, (1, Event::Accepted(1)));
        let request = next_append(&mut store_rx).await;
        assert_eq!(
            request.record,
            Record {
                pos: 1,
                entry: Entry::User("fix the typo".into())
            }
        );
        request.reply.send(Ok(1)).unwrap();
        assert_eq!(next_event(&mut event_rx).await, (1, Event::Confirmed(1)));

        record_confirmed(
            &turn,
            &mut store_rx,
            &mut event_rx,
            turn_id,
            assistant_call("r1", "read"),
            2,
        )
        .await;
        record_confirmed(
            &turn,
            &mut store_rx,
            &mut event_rx,
            turn_id,
            tool_outcome("r1"),
            3,
        )
        .await;
        record_confirmed(
            &turn,
            &mut store_rx,
            &mut event_rx,
            turn_id,
            assistant_call("e1", "edit"),
            4,
        )
        .await;

        let entry5 = tool_outcome("e1");
        assert_eq!(recorded(&turn, entry5.clone()).await, Ok(5));
        assert_eq!(next_event(&mut event_rx).await, (1, Event::Accepted(5)));
        let held_request = next_append(&mut store_rx).await;
        assert_eq!(
            held_request.record,
            Record {
                pos: 5,
                entry: entry5.clone()
            }
        );

        // Entry 5 is accepted and readable even though its save is held.
        let view = turn.view(5);
        let records = view.read(1, 5).await.expect("read through held entry");
        assert_eq!(records.len(), 5);
        assert_eq!(records[4].pos, 5);
        assert_eq!(records[4].entry, entry5);
        assert!(matches!(view.read(0, 5).await, Err(Fault::Read(_))));
        assert!(matches!(view.read(1, 6).await, Err(Fault::Read(_))));
        assert!(matches!(view.read(5, 4).await, Err(Fault::Read(_))));
        assert!(matches!(view.read(6, 6).await, Err(Fault::Read(_))));
        let narrow = turn.view(3);
        assert_eq!(narrow.read(2, 3).await.unwrap().len(), 2);
        assert!(matches!(narrow.read(1, 4).await, Err(Fault::Read(_))));

        let entry6 = Entry::Assistant(Reply {
            thinking: String::new(),
            sources: Vec::new(),
            effort: None,
            replay: None,

            usage: None,
            metadata: None,
            text: "Changed recieve to receive.".into(),
            calls: Vec::new(),
        });
        assert_eq!(recorded(&turn, entry6.clone()).await, Ok(6));
        assert_eq!(next_event(&mut event_rx).await, (1, Event::Accepted(6)));

        let mut end_fut = turn.end_step(StepEnd::Answer);
        tokio::select! {
            biased;
            res = &mut end_fut => panic!("closed before entry 5 was confirmed: {res:?}"),
            res = turn.check_active() => assert_eq!(res, Ok(())),
        }
        assert_eq!(
            session.submit("during closing".into()).await.map(|_| ()),
            Err(Fault::Busy)
        );
        assert!(matches!(
            event_rx.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));

        // Confirming 5 still leaves closure pending for 6.
        held_request.reply.send(Ok(5)).unwrap();
        assert_eq!(next_event(&mut event_rx).await, (1, Event::Confirmed(5)));
        let final_request = next_append(&mut store_rx).await;
        assert_eq!(
            final_request.record,
            Record {
                pos: 6,
                entry: entry6
            }
        );
        tokio::select! {
            biased;
            res = &mut end_fut => panic!("closed after 5 instead of 6: {res:?}"),
            res = turn.check_active() => assert_eq!(res, Ok(())),
        }
        assert!(matches!(
            event_rx.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));

        final_request.reply.send(Ok(6)).unwrap();
        let next = tokio::time::timeout(WAIT, &mut end_fut)
            .await
            .expect("closure timed out");
        assert_eq!(next, Ok(Next::Closed));
        assert_eq!(next_event(&mut event_rx).await, (1, Event::Confirmed(6)));
        assert_eq!(next_event(&mut event_rx).await, (1, Event::Completed(6)));
        assert!(matches!(
            event_rx.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));

        assert_eq!(turn.check_active().await, Err(Fault::StaleTurn));
        assert_eq!(
            turn.record(Entry::User("late".into())).await,
            Err(Fault::StaleTurn)
        );
        assert_eq!(turn.end_step(StepEnd::Tools).await, Err(Fault::StaleTurn));
        turn.progress(Preview::Text("late preview".into()));
        turn.retrying(None);
        assert_eq!(turn.check_active().await, Err(Fault::StaleTurn));
        assert!(matches!(
            event_rx.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));

        assert_eq!(
            tokio::time::timeout(WAIT, session.shutdown())
                .await
                .expect("shutdown timed out"),
            Ok(())
        );
    }

    #[tokio::test]
    async fn busy_stale_progress_and_view_bounds() {
        let (store, mut store_rx) = controlled_store();
        let (session, mut event_rx) = test_session(store);

        let (turn_id, pos, turn) = session.submit("first".into()).await.unwrap();
        assert_eq!((turn_id, pos), (1, 1));
        assert_eq!(
            session.submit("second".into()).await.map(|_| ()),
            Err(Fault::Busy)
        );
        assert_eq!(next_event(&mut event_rx).await, (1, Event::Accepted(1)));

        let request = next_append(&mut store_rx).await;
        request.reply.send(Ok(1)).unwrap();
        assert_eq!(next_event(&mut event_rx).await, (1, Event::Confirmed(1)));

        let view1 = turn.view(1);
        let future_view = turn.view(5);
        assert_eq!(view1.read(1, 1).await.unwrap()[0].pos, 1);
        assert!(matches!(view1.read(0, 1).await, Err(Fault::Read(_))));
        assert!(matches!(view1.read(2, 1).await, Err(Fault::Read(_))));
        assert!(matches!(view1.read(1, 2).await, Err(Fault::Read(_))));
        let accepted = session.accepted_view();

        record_confirmed(
            &turn,
            &mut store_rx,
            &mut event_rx,
            turn_id,
            assistant_call("r1", "read"),
            2,
        )
        .await;
        assert!(matches!(view1.read(1, 2).await, Err(Fault::Read(_))));
        assert_eq!(accepted.bound(), 1);
        assert!(matches!(accepted.read(1, 2).await, Err(Fault::Read(_))));
        assert_eq!(session.accepted_view().bound(), 2);
        assert_eq!(future_view.read(1, 1).await.unwrap().len(), 1);
        assert!(matches!(future_view.read(1, 2).await, Err(Fault::Read(_))));
        assert_eq!(turn.view(2).read(2, 2).await.unwrap()[0].pos, 2);

        turn.progress(Preview::Text("live".into()));
        assert_eq!(turn.check_active().await, Ok(()));
        assert_eq!(
            next_event(&mut event_rx).await,
            (1, Event::Preview(Preview::Text("live".into())))
        );
        turn.retrying(None);
        assert_eq!(turn.check_active().await, Ok(()));
        assert_eq!(next_event(&mut event_rx).await, (1, Event::Retrying(None)));

        assert_eq!(turn.end_step(StepEnd::Answer).await, Ok(Next::Closed));
        assert_eq!(next_event(&mut event_rx).await, (1, Event::Completed(2)));

        assert_eq!(turn.check_active().await, Err(Fault::StaleTurn));
        assert_eq!(
            turn.record(Entry::User("late".into())).await,
            Err(Fault::StaleTurn)
        );
        assert_eq!(turn.end_step(StepEnd::Tools).await, Err(Fault::StaleTurn));
        turn.progress(Preview::Text("late".into()));
        turn.retrying(None);
        assert_eq!(turn.check_active().await, Err(Fault::StaleTurn));
        assert!(matches!(
            event_rx.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));

        let (second_id, second_pos, second_turn) = session.submit("second".into()).await.unwrap();
        assert_eq!((second_id, second_pos), (2, 3));
        assert_eq!(next_event(&mut event_rx).await, (2, Event::Accepted(3)));
        assert_eq!(second_turn.view(3).read(1, 3).await.unwrap().len(), 3);
        assert_eq!(turn.check_active().await, Err(Fault::StaleTurn));

        let request = next_append(&mut store_rx).await;
        request.reply.send(Ok(3)).unwrap();
        assert_eq!(next_event(&mut event_rx).await, (2, Event::Confirmed(3)));
        assert_eq!(
            second_turn.end_step(StepEnd::Answer).await,
            Ok(Next::Closed)
        );
        assert_eq!(next_event(&mut event_rx).await, (2, Event::Completed(3)));

        assert_eq!(
            tokio::time::timeout(WAIT, session.shutdown())
                .await
                .expect("shutdown timed out"),
            Ok(())
        );
    }

    #[tokio::test]
    async fn failed_step_publishes_once_after_confirmation() {
        let (store, mut store_rx) = controlled_store();
        let (session, mut event_rx) = test_session(store);

        let (_, _, turn) = session.submit("first".into()).await.unwrap();
        assert_eq!(next_event(&mut event_rx).await, (1, Event::Accepted(1)));
        let request = next_append(&mut store_rx).await;
        request.reply.send(Ok(1)).unwrap();
        assert_eq!(next_event(&mut event_rx).await, (1, Event::Confirmed(1)));

        let entry2 = assistant_call("r1", "read");
        assert_eq!(recorded(&turn, entry2.clone()).await, Ok(2));
        assert_eq!(next_event(&mut event_rx).await, (1, Event::Accepted(2)));
        let held_request = next_append(&mut store_rx).await;
        assert_eq!(
            held_request.record,
            Record {
                pos: 2,
                entry: entry2
            }
        );

        let fault = Fault::Model(Stop::Failed.into());
        let mut end_fut = turn.end_step(StepEnd::Failed(fault.clone()));
        tokio::select! {
            biased;
            res = &mut end_fut => panic!("failed step returned before confirmation: {res:?}"),
            res = turn.check_active() => assert_eq!(res, Ok(())),
        }
        assert!(matches!(
            event_rx.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));

        held_request.reply.send(Ok(2)).unwrap();
        assert_eq!(next_event(&mut event_rx).await, (1, Event::Confirmed(2)));
        let result = tokio::time::timeout(WAIT, &mut end_fut)
            .await
            .expect("failed step timed out");
        assert_eq!(result, Err(fault.clone()));
        assert_eq!(next_event(&mut event_rx).await, (1, Event::Failed(fault)));
        assert!(matches!(
            event_rx.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        assert_eq!(turn.check_active().await, Err(Fault::StaleTurn));

        assert_eq!(
            tokio::time::timeout(WAIT, session.shutdown())
                .await
                .expect("shutdown timed out"),
            Ok(())
        );
    }

    #[tokio::test]
    async fn save_failure_unblocks_pending_work_and_stops_dispatch() {
        let (store, mut store_rx) = controlled_store();
        let (session, mut event_rx) = test_session(store);

        let (_, _, turn) = session.submit("first".into()).await.unwrap();
        assert_eq!(next_event(&mut event_rx).await, (1, Event::Accepted(1)));
        let request = next_append(&mut store_rx).await;
        request.reply.send(Ok(1)).unwrap();
        assert_eq!(next_event(&mut event_rx).await, (1, Event::Confirmed(1)));

        let entry2 = assistant_call("r1", "read");
        assert_eq!(recorded(&turn, entry2.clone()).await, Ok(2));
        assert_eq!(next_event(&mut event_rx).await, (1, Event::Accepted(2)));
        let held_request = next_append(&mut store_rx).await;
        assert_eq!(
            held_request.record,
            Record {
                pos: 2,
                entry: entry2
            }
        );

        let mut end_fut = turn.end_step(StepEnd::Answer);
        tokio::select! {
            biased;
            res = &mut end_fut => panic!("answer returned before confirmation: {res:?}"),
            res = turn.check_active() => assert_eq!(res, Ok(())),
        }

        let mut save_fut = Box::pin(session.save_failure());
        tokio::select! {
            biased;
            fault = &mut save_fut => panic!("unexpected save failure: {fault:?}"),
            res = turn.check_active() => assert_eq!(res, Ok(())),
        }

        held_request
            .reply
            .send(Err(Fault::Save("disk full".into())))
            .unwrap();

        let fault = tokio::time::timeout(WAIT, &mut save_fut)
            .await
            .expect("save failure was not signaled");
        assert_eq!(fault, Fault::Save("disk full".into()));

        let end = tokio::time::timeout(WAIT, &mut end_fut)
            .await
            .expect("held end timed out");
        assert_eq!(end, Err(Fault::Save("disk full".into())));
        assert_eq!(
            next_event(&mut event_rx).await,
            (1, Event::Failed(Fault::Save("disk full".into())))
        );
        assert!(matches!(
            event_rx.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));

        assert_eq!(
            turn.check_active().await,
            Err(Fault::Save("disk full".into()))
        );
        assert_eq!(
            turn.record(Entry::User("more".into())).await,
            Err(Fault::Save("disk full".into()))
        );
        assert_eq!(
            turn.end_step(StepEnd::Tools).await,
            Err(Fault::Save("disk full".into()))
        );
        assert_eq!(
            session.submit("another turn".into()).await.map(|_| ()),
            Err(Fault::Save("disk full".into()))
        );
        turn.progress(Preview::Text("late".into()));
        turn.retrying(None);
        assert_eq!(
            turn.check_active().await,
            Err(Fault::Save("disk full".into()))
        );
        assert!(matches!(
            event_rx.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        assert!(matches!(
            store_rx.try_recv(),
            Err(mpsc::error::TryRecvError::Empty | mpsc::error::TryRecvError::Disconnected)
        ));
        drop(save_fut);

        assert_eq!(
            tokio::time::timeout(WAIT, session.shutdown())
                .await
                .expect("shutdown timed out"),
            Err(Fault::Save("disk full".into()))
        );
    }

    /// A store that acknowledges another position has not saved this record,
    /// so the held answer must fail instead of completing.
    #[tokio::test]
    async fn wrong_acknowledgement_fails_the_save_and_the_held_answer() {
        // Position 1 is already confirmed; position 3 is accepted but unsaved.
        for wrong in [1, 3] {
            let (store, mut store_rx) = controlled_store();
            let (session, mut event_rx) = test_session(store);
            let (turn_id, turn) =
                submit_confirmed(&session, &mut store_rx, &mut event_rx, "first").await;
            assert_eq!(recorded(&turn, assistant_call("r1", "read")).await, Ok(2));
            let held_request = next_append(&mut store_rx).await;
            assert_eq!(held_request.record.pos, 2);
            assert_eq!(recorded(&turn, answer("done")).await, Ok(3));
            for pos in [2, 3] {
                assert_eq!(
                    next_event(&mut event_rx).await,
                    (turn_id, Event::Accepted(pos))
                );
            }
            let mut end_fut = turn.end_step(StepEnd::Answer);
            tokio::select! {
                biased;
                res = &mut end_fut => panic!("answer closed before confirmation: {res:?}"),
                res = turn.check_active() => assert_eq!(res, Ok(())),
            }

            held_request.reply.send(Ok(wrong)).unwrap();

            let fault = Fault::Save(format!("store acknowledged position {wrong} for record 2"));
            let end = tokio::time::timeout(WAIT, &mut end_fut)
                .await
                .expect("held answer timed out");
            assert_eq!(end, Err(fault.clone()));
            assert_eq!(
                next_event(&mut event_rx).await,
                (turn_id, Event::Failed(fault.clone()))
            );
            assert!(matches!(
                event_rx.try_recv(),
                Err(mpsc::error::TryRecvError::Empty)
            ));
            assert_eq!(turn.check_active().await, Err(fault.clone()));
            assert_eq!(
                tokio::time::timeout(WAIT, session.shutdown())
                    .await
                    .expect("shutdown timed out"),
                Err(fault)
            );
        }
    }

    #[tokio::test]
    async fn dropping_session_and_handles_stops_tasks() {
        let (store, mut store_rx) = controlled_store();
        let (session, mut event_rx) = test_session(store);

        let (turn_id, _, turn) = session.submit("first".into()).await.unwrap();
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(1))
        );
        let request = next_append(&mut store_rx).await;
        request.reply.send(Ok(1)).unwrap();
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Confirmed(1))
        );

        drop(turn);
        drop(session);

        assert!(
            tokio::time::timeout(WAIT, store_rx.recv())
                .await
                .expect("writer task did not exit")
                .is_none()
        );
        assert!(
            tokio::time::timeout(WAIT, event_rx.recv())
                .await
                .expect("inbox task did not exit")
                .is_none()
        );
    }

    #[tokio::test]
    async fn retrying_is_not_lost_after_preview_burst() {
        let (store, mut store_rx) = controlled_store();
        let (session, mut event_rx) = test_session(store);

        let (turn_id, _, turn) = session.submit("first".into()).await.unwrap();
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(1))
        );

        for index in 0..70 {
            turn.progress(Preview::Text(format!("preview {index}")));
        }
        turn.retrying(None);
        assert_eq!(turn.check_active().await, Ok(()));

        for index in 0..70 {
            assert_eq!(
                next_event(&mut event_rx).await,
                (
                    turn_id,
                    Event::Preview(Preview::Text(format!("preview {index}")))
                )
            );
        }
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Retrying(None))
        );

        let request = next_append(&mut store_rx).await;
        request.reply.send(Ok(1)).unwrap();
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Confirmed(1))
        );

        assert_eq!(
            tokio::time::timeout(WAIT, session.shutdown())
                .await
                .expect("shutdown timed out"),
            Ok(())
        );
    }

    #[tokio::test]
    async fn workflow_feedback_and_idle_append_and_lazy_pages() {
        use crate::contracts::Feedback;
        let (store, mut store_rx) = controlled_store();
        let (session, mut event_rx) = test_session(store);
        let (turn_id, _, turn) = session.submit("first".into()).await.unwrap();
        assert_eq!(next_event(&mut event_rx).await, (1, Event::Accepted(1)));
        let req = next_append(&mut store_rx).await;
        req.reply.send(Ok(1)).unwrap();
        assert_eq!(next_event(&mut event_rx).await, (1, Event::Confirmed(1)));
        assert_eq!(session.confirmed_through(), 1);

        // Idle append is busy during a turn.
        assert_eq!(
            session
                .append_extension(
                    "bundled.context".into(),
                    "summary".into(),
                    serde_json::json!({"v": 0})
                )
                .await,
            Err(Fault::Busy)
        );

        // Workflow feedback records one extension entry and continues.
        let fb = Feedback {
            owner: "reviewer".into(),
            source: "check-1".into(),
            text: "cite the file".into(),
        };
        assert_eq!(
            turn.end_step(StepEnd::Workflow(vec![fb])).await,
            Ok(Next::Continue(2))
        );
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(2))
        );
        let req2 = next_append(&mut store_rx).await;
        assert_eq!(req2.record.pos, 2);
        match &req2.record.entry {
            Entry::Extension(ext) => {
                assert_eq!(ext.owner, "reviewer");
                assert_eq!(ext.kind, crate::contracts::FEEDBACK_KIND);
                assert_eq!(ext.payload["text"], "cite the file");
            }
            other => panic!("expected feedback entry, got {other:?}"),
        }
        // Pending: readable, page 1 at a time, confirmed still 1.
        let view = turn.view(2);
        assert_eq!(view.bound(), 2);
        assert_eq!(view.confirmed_through(), 1);
        let page = view.read_page(1, 2, 1).await.unwrap();
        assert_eq!(page.records.len(), 1);
        assert_eq!(page.next, Some(2));
        let page = view.read_page(2, 2, 10).await.unwrap();
        assert_eq!(page.records.len(), 1);
        assert_eq!(page.next, None);
        req2.reply.send(Ok(2)).unwrap();
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Confirmed(2))
        );
        assert_eq!(session.confirmed_through(), 2);
        assert_eq!(view.confirmed_through(), 2);

        assert_eq!(turn.end_step(StepEnd::Answer).await, Ok(Next::Closed));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Completed(2))
        );

        // Idle append now succeeds and is read back through a session view.
        let pos = session
            .append_extension(
                "bundled.context".into(),
                "summary".into(),
                serde_json::json!({"covered_through": 2}),
            )
            .await
            .unwrap();
        assert_eq!(pos, 3);
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(3))
        );
        let idle_view = session.view(3);
        let latest = idle_view
            .latest("bundled.context", "covered_through")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(latest.pos, 3);
        let req3 = next_append(&mut store_rx).await;
        req3.reply.send(Ok(3)).unwrap();
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Confirmed(3))
        );
        assert_eq!(session.shutdown().await, Ok(()));
    }

    struct ReadGate {
        entered: watch::Sender<bool>,
        release: watch::Sender<bool>,
        release_rx: Mutex<watch::Receiver<bool>>,
    }

    impl ReadGate {
        fn new() -> (Arc<ReadGate>, watch::Receiver<bool>) {
            let (entered_tx, entered_rx) = watch::channel(false);
            let (release_tx, release_rx) = watch::channel(false);
            (
                Arc::new(ReadGate {
                    entered: entered_tx,
                    release: release_tx,
                    release_rx: Mutex::new(release_rx),
                }),
                entered_rx,
            )
        }
    }

    struct FakeBackend {
        records: Arc<Mutex<Vec<Record>>>,
        reads: Arc<Mutex<Vec<(Pos, Pos)>>>,
        append_tx: mpsc::UnboundedSender<AppendRequest>,
        read_gate: Option<Arc<ReadGate>>,
    }

    impl FakeBackend {
        fn descriptor(&self, id: &str, confirmed: Pos) -> crate::contracts::SessionDescriptor {
            crate::contracts::SessionDescriptor {
                id: id.to_string(),
                directory: std::path::PathBuf::from(id),
                lineage: crate::contracts::Lineage {
                    parent: None,
                    forked_through: None,
                },
                confirmed,
                ..Default::default()
            }
        }
    }

    impl SessionBackend for FakeBackend {
        fn list(&self) -> Pending<'_, ResultOf<Vec<crate::contracts::SessionDescriptor>>> {
            Box::pin(async move { Ok(Vec::new()) })
        }

        fn create(
            &self,
            id: &str,
            directory: &std::path::Path,
        ) -> Pending<'_, ResultOf<crate::contracts::SessionDescriptor>> {
            let mut descriptor = self.descriptor(id, 0);
            descriptor.directory = directory.to_path_buf();
            Box::pin(async move { Ok(descriptor) })
        }

        fn open(&self, id: &str) -> Pending<'_, ResultOf<OpenedSession>> {
            let confirmed = self
                .records
                .lock()
                .unwrap()
                .iter()
                .map(|record| record.pos)
                .max()
                .unwrap_or(0);
            let descriptor = self.descriptor(id, confirmed);
            Box::pin(async move { Ok(OpenedSession { descriptor }) })
        }

        fn read(&self, _id: &str, first: Pos, last: Pos) -> Pending<'_, ResultOf<Page>> {
            self.reads.lock().unwrap().push((first, last));
            let stored = Arc::clone(&self.records);
            let gate = self.read_gate.clone();
            Box::pin(async move {
                if let Some(gate) = &gate {
                    gate.entered.send_replace(true);
                    let mut release_rx = gate.release_rx.lock().unwrap().clone();
                    let _ = release_rx.wait_for(|value| *value).await;
                }
                let records = stored
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|record| record.pos >= first && record.pos <= last)
                    .cloned()
                    .collect();
                Ok(Page {
                    records,
                    next: None,
                })
            })
        }

        fn fork(
            &self,
            _req: crate::contracts::ForkRequest,
        ) -> Pending<'_, ResultOf<crate::contracts::SessionDescriptor>> {
            Box::pin(async move { Err(Fault::Invalid("fork is not exercised here".into())) })
        }

        fn append(&self, record: Record) -> Pending<'_, ResultOf<Pos>> {
            let tx = self.append_tx.clone();
            let records = self.records.clone();
            let stored = record.clone();
            Box::pin(async move {
                let (reply, reply_rx) = oneshot::channel();
                tx.send(AppendRequest { record, reply })
                    .map_err(|_| Fault::Save("test backend closed".into()))?;
                let result = reply_rx
                    .await
                    .map_err(|_| Fault::Save("test backend dropped ack".into()))?;
                if result.is_ok() {
                    records.lock().unwrap().push(stored);
                }
                result
            })
        }
    }

    #[tokio::test]
    async fn backend_backed_session_merges_persisted_and_pending_then_releases() {
        let (append_tx, mut store_rx) = mpsc::unbounded_channel();
        let reads = Arc::new(Mutex::new(Vec::new()));
        let persisted = vec![
            Record {
                pos: 1,
                entry: Entry::User("old".into()),
            },
            Record {
                pos: 2,
                entry: Entry::Assistant(Reply {
                    thinking: String::new(),
                    sources: Vec::new(),
                    effort: None,
                    replay: None,

                    usage: None,
                    metadata: None,
                    text: "earlier".into(),
                    calls: Vec::new(),
                }),
            },
        ];
        let backend = Arc::new(FakeBackend {
            records: Arc::new(Mutex::new(persisted)),
            reads: reads.clone(),
            append_tx,
            read_gate: None,
        });
        let opened = backend.open("s1").await.unwrap();
        assert_eq!(opened.descriptor.confirmed, 2);

        let (event_tx, mut event_rx) = mpsc::unbounded_channel();
        let observe: Observe = Arc::new(move |turn, event| {
            let _ = event_tx.send((turn, event));
        });
        let session = start_backend(backend.clone(), "s1", opened, observe, None);
        // Starting is lazy: nothing was read from the backend.
        assert!(reads.lock().unwrap().is_empty());
        assert_eq!(session.confirmed_through(), 2);

        let (turn_id, pos, turn) = session.submit("new".into()).await.unwrap();
        assert_eq!((turn_id, pos), (1, 3));
        assert_eq!(next_event(&mut event_rx).await, (1, Event::Accepted(3)));
        let held = next_append(&mut store_rx).await;
        assert_eq!(held.record.pos, 3);

        // Held save: the persisted prefix comes from the backend, entry 3
        // from the pending suffix, merged in order.
        let view = turn.view(3);
        let records = view.read(1, 3).await.unwrap();
        assert_eq!(
            records.iter().map(|record| record.pos).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
        assert_eq!(records[2].entry, Entry::User("new".into()));
        assert_eq!(*reads.lock().unwrap(), vec![(1, 2)]);

        // The view bound is still enforced across the merge seam.
        assert!(matches!(turn.view(2).read(1, 3).await, Err(Fault::Read(_))));
        let page = view.read_page(1, 3, 2).await.unwrap();
        assert_eq!(
            page.records
                .iter()
                .map(|record| record.pos)
                .collect::<Vec<_>>(),
            vec![1, 2]
        );
        assert_eq!(page.next, Some(3));

        held.reply.send(Ok(3)).unwrap();
        assert_eq!(next_event(&mut event_rx).await, (1, Event::Confirmed(3)));

        // Acknowledged entries are released locally and now served by the
        // backend on demand.
        {
            let history = session.history.lock().unwrap();
            assert!(history.records.is_empty());
            assert_eq!(history.first, 4);
        }
        reads.lock().unwrap().clear();
        let records = view.read(3, 3).await.unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].entry, Entry::User("new".into()));
        assert_eq!(*reads.lock().unwrap(), vec![(3, 3)]);

        // A summary recorded and acknowledged this session is found by
        // `latest` through the backend after release.
        let summary = Entry::Extension(ExtensionEntry {
            owner: "bundled.context".into(),
            kind: "summary".into(),
            payload: serde_json::json!({ "covered_through": 2 }),
        });
        assert_eq!(recorded(&turn, summary).await, Ok(4));
        assert_eq!(next_event(&mut event_rx).await, (1, Event::Accepted(4)));
        let req4 = next_append(&mut store_rx).await;
        req4.reply.send(Ok(4)).unwrap();
        assert_eq!(next_event(&mut event_rx).await, (1, Event::Confirmed(4)));
        assert!(session.history.lock().unwrap().records.is_empty());

        let latest = turn
            .view(4)
            .latest("bundled.context", "covered_through")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(latest.pos, 4);

        assert_eq!(turn.end_step(StepEnd::Answer).await, Ok(Next::Closed));
        assert_eq!(next_event(&mut event_rx).await, (1, Event::Completed(4)));
        assert_eq!(session.shutdown().await, Ok(()));
    }

    async fn next_live(receiver: &mut LiveReceiver) -> LiveEvent {
        tokio::time::timeout(WAIT, receiver.recv())
            .await
            .expect("timed out waiting for live event")
            .expect("live receiver closed")
    }

    #[tokio::test]
    async fn attach_snapshot_tracks_previews_retry_and_child_calls() {
        let (store, mut store_rx) = controlled_store();
        let (session, mut event_rx) = test_session(store);
        let (turn_id, _, turn) = session.submit("fix it".into()).await.unwrap();
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(1))
        );
        let request = next_append(&mut store_rx).await;
        request.reply.send(Ok(1)).unwrap();
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Confirmed(1))
        );

        let mut attached = session.attach().await.unwrap();
        let snapshot = &attached.snapshot;
        assert_eq!(snapshot.session, None);
        assert_eq!(snapshot.turn, Some(turn_id));
        assert_eq!(snapshot.phase, Phase::Preparing);
        assert_eq!((snapshot.step, snapshot.attempt), (1, 1));
        assert_eq!((snapshot.through, snapshot.confirmed_through), (1, 1));
        assert!(snapshot.pending_input.is_empty());
        assert_eq!(snapshot.partial_reply, "");
        assert_eq!(snapshot.provisional_tool, None);
        assert!(snapshot.calls.is_empty());

        turn.progress(Preview::Text("draft one".into()));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Preview(Preview::Text("draft one".into())))
        );
        assert_eq!(
            next_live(&mut attached.receiver).await,
            LiveEvent::Preview {
                turn: turn_id,
                step: 1,
                attempt: 1,
                preview: Preview::Text("draft one".into()).into(),
            }
        );
        turn.progress(Preview::Thinking("first thought".into()));
        turn.progress(Preview::Tool(ToolPreview::new("edit", "e1")));
        assert_eq!(
            next_event(&mut event_rx).await,
            (
                turn_id,
                Event::Preview(Preview::Thinking("first thought".into()))
            )
        );
        assert_eq!(
            next_event(&mut event_rx).await,
            (
                turn_id,
                Event::Preview(Preview::Tool(ToolPreview::new("edit", "e1")))
            )
        );
        assert_eq!(
            next_live(&mut attached.receiver).await,
            LiveEvent::Preview {
                turn: turn_id,
                step: 1,
                attempt: 1,
                preview: PreviewState {
                    text: "draft one".into(),
                    thinking: "first thought".into(),
                    tool: Some(ToolPreview::new("edit", "e1")),
                },
            }
        );
        let snapshot = session.attach().await.unwrap().snapshot;
        assert_eq!(snapshot.partial_reply, "draft one");
        assert_eq!(snapshot.partial_thinking, "first thought");
        assert_eq!(
            snapshot.provisional_tool,
            Some(ToolPreview::new("edit", "e1"))
        );

        // A retry discards the failed attempt's preview and advances
        // the attempt within the same step.
        turn.retrying(None);
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Retrying(None))
        );
        assert_eq!(
            next_live(&mut attached.receiver).await,
            LiveEvent::Retrying {
                turn: turn_id,
                step: 1,
                attempt: 2,
                wait: None,
            }
        );
        let snapshot = session.attach().await.unwrap().snapshot;
        assert_eq!((snapshot.step, snapshot.attempt), (1, 2));
        assert_eq!(snapshot.partial_reply, "");
        assert!(snapshot.partial_thinking.is_empty());
        assert_eq!(snapshot.provisional_tool, None);

        turn.progress(Preview::Text("draft two".into()));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Preview(Preview::Text("draft two".into())))
        );
        assert_eq!(
            next_live(&mut attached.receiver).await,
            LiveEvent::Preview {
                turn: turn_id,
                step: 1,
                attempt: 2,
                preview: Preview::Text("draft two".into()).into(),
            }
        );

        record_confirmed(
            &turn,
            &mut store_rx,
            &mut event_rx,
            turn_id,
            assistant_call("e1", "edit"),
            2,
        )
        .await;
        assert_eq!(
            next_live(&mut attached.receiver).await,
            LiveEvent::Accepted {
                turn: turn_id,
                record: Record {
                    pos: 2,
                    entry: assistant_call("e1", "edit"),
                },
            }
        );
        assert_eq!(
            next_live(&mut attached.receiver).await,
            LiveEvent::Confirmed {
                turn: turn_id,
                through: 2,
            }
        );
        let snapshot = session.attach().await.unwrap().snapshot;
        assert_eq!(snapshot.partial_reply, "");
        assert_eq!(snapshot.provisional_tool, None);
        assert_eq!(
            snapshot.calls,
            vec![CallActivity {
                id: "e1".into(),
                name: "edit".into(),
                parent: None,
                state: CallState::Accepted,
                preview: None,
            }]
        );

        turn.report_call(CallReport::Provisional {
            id: "c1".into(),
            name: "read".into(),
            parent: Some("e1".into()),
            preview: "reading".into(),
        });
        assert_eq!(
            next_live(&mut attached.receiver).await,
            LiveEvent::Call {
                turn: turn_id,
                step: 1,
                attempt: 2,
                call: CallActivity {
                    id: "c1".into(),
                    name: "read".into(),
                    parent: Some("e1".into()),
                    state: CallState::Provisional,
                    preview: Some("reading".into()),
                },
            }
        );
        turn.report_call(CallReport::Settled {
            outcome: Outcome {
                children: Vec::new(),
                images: Vec::new(),
                id: "c1".into(),
                status: Status::Succeeded,
                content: "child done".into(),
            },
            parent: Some("e1".into()),
        });
        assert_eq!(
            next_live(&mut attached.receiver).await,
            LiveEvent::Call {
                turn: turn_id,
                step: 1,
                attempt: 2,
                call: CallActivity {
                    id: "c1".into(),
                    name: "read".into(),
                    parent: Some("e1".into()),
                    state: CallState::Settled(Outcome {
                        children: Vec::new(),
                        images: Vec::new(),
                        id: "c1".into(),
                        status: Status::Succeeded,
                        content: "child done".into(),
                    }),
                    preview: Some("reading".into()),
                },
            }
        );

        // Recording the parent attaches the tracked settled child
        // (session-side, before save); the expected entry carries
        // it, and attachment dedupes by child id.
        let mut e1_with_child = tool_outcome("e1");
        if let Entry::Tool(outcome) = &mut e1_with_child {
            outcome
                .children
                .push(ChildCallRecord::new("c1", "read", "e1", Status::Succeeded));
        }
        record_confirmed(
            &turn,
            &mut store_rx,
            &mut event_rx,
            turn_id,
            e1_with_child.clone(),
            3,
        )
        .await;
        assert_eq!(
            next_live(&mut attached.receiver).await,
            LiveEvent::Accepted {
                turn: turn_id,
                record: Record {
                    pos: 3,
                    entry: e1_with_child,
                },
            }
        );
        assert_eq!(
            next_live(&mut attached.receiver).await,
            LiveEvent::Confirmed {
                turn: turn_id,
                through: 3,
            }
        );
        // The settled parent outcome lands on e1; the settled child
        // outcome is retained until the step ends.
        let snapshot = session.attach().await.unwrap().snapshot;
        assert_eq!(snapshot.calls.len(), 2);
        assert_eq!(snapshot.calls[0].id, "e1");
        assert!(matches!(snapshot.calls[0].state, CallState::Settled(_)));
        assert_eq!(
            snapshot.calls[0]
                .outcome()
                .map(|outcome| outcome.content.as_str()),
            Some("ok")
        );
        assert_eq!(snapshot.calls[1].id, "c1");
        assert_eq!(snapshot.calls[1].parent.as_deref(), Some("e1"));
        assert!(matches!(snapshot.calls[1].state, CallState::Settled(_)));
        assert_eq!(
            snapshot.calls[1]
                .outcome()
                .map(|outcome| outcome.content.as_str()),
            Some("child done")
        );

        assert_eq!(turn.end_step(StepEnd::Tools).await, Ok(Next::Continue(3)));
        let snapshot = session.attach().await.unwrap().snapshot;
        assert_eq!((snapshot.step, snapshot.attempt), (2, 1));
        assert!(snapshot.calls.is_empty());

        assert_eq!(turn.end_step(StepEnd::Answer).await, Ok(Next::Closed));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Completed(3))
        );
        assert_eq!(
            next_live(&mut attached.receiver).await,
            LiveEvent::Completed {
                turn: turn_id,
                through: 3,
            }
        );
        let snapshot = session.attach().await.unwrap().snapshot;
        assert_eq!(snapshot.phase, Phase::Idle);
        assert_eq!(snapshot.turn, None);
        assert_eq!((snapshot.step, snapshot.attempt), (0, 0));
        assert_eq!(snapshot.through, 3);

        drop(attached);
        assert_eq!(
            tokio::time::timeout(WAIT, session.shutdown())
                .await
                .expect("shutdown timed out"),
            Ok(())
        );
    }

    #[tokio::test]
    async fn late_child_reports_after_parent_save_are_dropped() {
        let (store, mut store_rx) = controlled_store();
        let (session, mut event_rx) = test_session(store);
        let (turn_id, _, turn) = session.submit("fix it".into()).await.unwrap();
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(1))
        );
        let request = next_append(&mut store_rx).await;
        request.reply.send(Ok(1)).unwrap();
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Confirmed(1))
        );
        let mut attached = session.attach().await.unwrap();

        // A child is in flight (provisional only) when the parent
        // outcome is recorded — the cancellation-grace-expiry shape.
        turn.report_call(CallReport::Provisional {
            id: "c1:1".into(),
            name: "read".into(),
            parent: Some("c1".into()),
            preview: String::new(),
        });
        assert_eq!(
            next_live(&mut attached.receiver).await,
            LiveEvent::Call {
                turn: turn_id,
                step: 1,
                attempt: 1,
                call: CallActivity {
                    id: "c1:1".into(),
                    name: "read".into(),
                    parent: Some("c1".into()),
                    state: CallState::Provisional,
                    preview: Some(String::new()),
                },
            }
        );
        assert_eq!(recorded(&turn, tool_outcome("c1")).await, Ok(2));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(2))
        );
        let request = next_append(&mut store_rx).await;
        // Attached before save as Unresolved.
        let mut expected = tool_outcome("c1");
        if let Entry::Tool(outcome) = &mut expected {
            outcome.children.push(ChildCallRecord::new(
                "c1:1",
                "read",
                "c1",
                Status::Unresolved,
            ));
        }
        assert_eq!(
            request.record,
            Record {
                pos: 2,
                entry: expected
            }
        );
        request.reply.send(Ok(2)).unwrap();
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Confirmed(2))
        );
        let _ = next_live(&mut attached.receiver).await;
        let _ = next_live(&mut attached.receiver).await;

        // The child settles late: dropped, snapshot stays provisional.
        turn.report_call(CallReport::Settled {
            outcome: Outcome {
                children: Vec::new(),
                images: Vec::new(),
                id: "c1:1".into(),
                status: Status::Succeeded,
                content: "late".into(),
            },
            parent: Some("c1".into()),
        });
        let snapshot = session.attach().await.unwrap().snapshot;
        let child = snapshot
            .calls
            .iter()
            .find(|call| call.id == "c1:1")
            .unwrap();
        assert_eq!(child.state, CallState::Provisional);
        assert!(child.outcome().is_none());

        // Next step: calls cleared. A late report for the recorded
        // descendant still drops; then a fresh top-level call
        // reusing the id re-arms the parent check so its fresh
        // child (new Rust-assigned id) reports and attaches.
        assert_eq!(turn.end_step(StepEnd::Tools).await, Ok(Next::Continue(2)));
        turn.report_call(CallReport::Settled {
            outcome: Outcome {
                children: Vec::new(),
                images: Vec::new(),
                id: "c1:1".into(),
                status: Status::Succeeded,
                content: "late".into(),
            },
            parent: Some("c1".into()),
        });
        let snapshot = session.attach().await.unwrap().snapshot;
        assert!(!snapshot.calls.iter().any(|call| call.id == "c1:1"));

        // Fresh top-level call reusing the earlier step's id.
        assert_eq!(
            recorded(&turn, assistant_call("c1", "codemode")).await,
            Ok(3)
        );
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(3))
        );
        let request = next_append(&mut store_rx).await;
        assert_eq!(
            request.record,
            Record {
                pos: 3,
                entry: assistant_call("c1", "codemode")
            }
        );
        request.reply.send(Ok(3)).unwrap();
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Confirmed(3))
        );

        // Its fresh child (new monotonic id) reports normally...
        let _ = next_live(&mut attached.receiver).await;
        let _ = next_live(&mut attached.receiver).await;
        turn.report_call(CallReport::Provisional {
            id: "c1:2".into(),
            name: "edit".into(),
            parent: Some("c1".into()),
            preview: String::new(),
        });
        assert_eq!(
            next_live(&mut attached.receiver).await,
            LiveEvent::Call {
                turn: turn_id,
                step: 2,
                attempt: 1,
                call: CallActivity {
                    id: "c1:2".into(),
                    name: "edit".into(),
                    parent: Some("c1".into()),
                    state: CallState::Provisional,
                    preview: Some(String::new()),
                },
            }
        );
        turn.report_call(CallReport::Settled {
            outcome: Outcome {
                children: Vec::new(),
                images: Vec::new(),
                id: "c1:2".into(),
                status: Status::Succeeded,
                content: "edited".into(),
            },
            parent: Some("c1".into()),
        });
        let _ = next_live(&mut attached.receiver).await;

        // ...and the reused parent saves with the fresh child attached.
        assert_eq!(recorded(&turn, tool_outcome("c1")).await, Ok(4));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(4))
        );
        let request = next_append(&mut store_rx).await;
        let mut expected = tool_outcome("c1");
        if let Entry::Tool(outcome) = &mut expected {
            outcome.children.push(ChildCallRecord::new(
                "c1:2",
                "edit",
                "c1",
                Status::Succeeded,
            ));
        }
        assert_eq!(
            request.record,
            Record {
                pos: 4,
                entry: expected
            }
        );
        request.reply.send(Ok(4)).unwrap();
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Confirmed(4))
        );

        assert_eq!(turn.end_step(StepEnd::Answer).await, Ok(Next::Closed));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Completed(4))
        );
        drop(attached);
        assert_eq!(
            tokio::time::timeout(WAIT, session.shutdown())
                .await
                .expect("shutdown timed out"),
            Ok(())
        );
    }

    #[tokio::test]
    async fn held_page_read_does_not_block_inbox_and_result_arrives_once() {
        let (gate, mut entered_rx) = ReadGate::new();
        let (append_tx, mut store_rx) = mpsc::unbounded_channel();
        let backend = Arc::new(FakeBackend {
            records: Arc::new(Mutex::new(vec![Record {
                pos: 1,
                entry: Entry::User("fix the typo".into()),
            }])),
            reads: Arc::new(Mutex::new(Vec::new())),
            append_tx,
            read_gate: Some(Arc::clone(&gate)),
        });
        let opened = backend.open("s1").await.unwrap();
        assert_eq!(opened.descriptor.confirmed, 1);
        let (event_tx, mut event_rx) = mpsc::unbounded_channel();
        let observe: Observe = Arc::new(move |turn, event| {
            let _ = event_tx.send((turn, event));
        });
        let session = Arc::new(start_backend(backend, "s1", opened, observe, None));

        let (turn_id, submit_pos, turn) = session.submit("fix it".into()).await.unwrap();
        assert_eq!((turn_id, submit_pos), (1, 2));
        assert_eq!(next_event(&mut event_rx).await, (1, Event::Accepted(2)));
        let request = next_append(&mut store_rx).await;
        request.reply.send(Ok(2)).unwrap();
        assert_eq!(next_event(&mut event_rx).await, (1, Event::Confirmed(2)));
        record_confirmed(
            &turn,
            &mut store_rx,
            &mut event_rx,
            turn_id,
            assistant_call("e1", "edit"),
            3,
        )
        .await;

        let mut attached = session.attach().await.unwrap();
        assert_eq!(attached.snapshot.session.as_deref(), Some("s1"));
        assert_eq!(attached.snapshot.through, 3);
        assert_eq!(attached.snapshot.phase, Phase::Preparing);
        assert_eq!(attached.snapshot.calls.len(), 1);
        assert_eq!(attached.snapshot.calls[0].id, "e1");
        assert_eq!(attached.snapshot.calls[0].state, CallState::Accepted);

        // Hold the history read bounded by the snapshot. The read runs
        // off the inbox, so finishing the edit proceeds behind it.
        let page_session = Arc::clone(&session);
        let mut page_task =
            tokio::spawn(async move { page_session.page(Some("s1".into()), 3, 1, 10).await });
        tokio::time::timeout(WAIT, entered_rx.wait_for(|value| *value))
            .await
            .expect("backend read was not entered")
            .expect("entered watcher dropped");

        record_confirmed(
            &turn,
            &mut store_rx,
            &mut event_rx,
            turn_id,
            tool_outcome("e1"),
            4,
        )
        .await;
        tokio::select! {
            biased;
            result = &mut page_task => panic!("page finished while its read was held: {result:?}"),
            result = turn.check_active() => assert_eq!(result, Ok(())),
        }

        gate.release.send_replace(true);
        let page = tokio::time::timeout(WAIT, &mut page_task)
            .await
            .expect("page timed out")
            .expect("page task panicked")
            .unwrap();
        assert_eq!(
            page.records
                .iter()
                .map(|record| record.pos)
                .collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
        assert_eq!(page.next, None);

        // The accepted edit result arrives on the subscription exactly
        // once across the snapshot page and the live stream.
        let mut live_records = Vec::new();
        loop {
            match next_live(&mut attached.receiver).await {
                LiveEvent::Accepted { record, .. } => {
                    let pos = record.pos;
                    live_records.push(record);
                    if pos == 4 {
                        break;
                    }
                }
                other => panic!("unexpected live event before the edit result: {other:?}"),
            }
        }
        let results = page
            .records
            .iter()
            .chain(&live_records)
            .filter(|record| matches!(&record.entry, Entry::Tool(outcome) if outcome.id == "e1"))
            .count();
        assert_eq!(results, 1);
        assert_eq!(live_records.len(), 1);
        assert_eq!(live_records[0].entry, tool_outcome("e1"));

        let snapshot = session.attach().await.unwrap().snapshot;
        assert!(matches!(snapshot.calls[0].state, CallState::Settled(_)));
        assert_eq!(
            snapshot.calls[0]
                .outcome()
                .map(|outcome| outcome.content.as_str()),
            Some("ok")
        );

        assert_eq!(turn.end_step(StepEnd::Answer).await, Ok(Next::Closed));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Completed(4))
        );
        drop(attached);
        let session = Arc::try_unwrap(session).ok().expect("session still shared");
        assert_eq!(
            tokio::time::timeout(WAIT, session.shutdown())
                .await
                .expect("shutdown timed out"),
            Ok(())
        );
    }

    #[tokio::test]
    async fn live_receiver_signals_overflow_and_reattach_recovers() {
        let (store, mut store_rx) = controlled_store();
        let (session, mut event_rx) = test_session(store);
        let (turn_id, _, turn) = session.submit("flood".into()).await.unwrap();
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(1))
        );
        let request = next_append(&mut store_rx).await;
        request.reply.send(Ok(1)).unwrap();
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Confirmed(1))
        );

        let mut attached = session.attach().await.unwrap();
        let flood = LIVE_CAPACITY + 16;
        for index in 0..flood {
            let entry = Entry::Extension(ExtensionEntry {
                owner: "test".into(),
                kind: "flood".into(),
                payload: serde_json::json!({ "index": index }),
            });
            assert_eq!(recorded(&turn, entry).await, Ok(2 + index as u64));
        }
        assert_eq!(next_live(&mut attached.receiver).await, LiveEvent::Overflow);
        assert_eq!(
            tokio::time::timeout(WAIT, attached.receiver.recv())
                .await
                .expect("receiver close timed out"),
            None
        );
        drop(attached);

        // Re-acquiring snapshot and receiver together recovers: the new
        // snapshot covers every record the overflow discarded.
        let rearmed = session.attach().await.unwrap();
        assert_eq!(rearmed.snapshot.through, 1 + flood as u64);
        assert_eq!(rearmed.snapshot.phase, Phase::Preparing);
        drop(rearmed);

        for _ in 0..flood {
            let request = next_append(&mut store_rx).await;
            let pos = request.record.pos;
            request.reply.send(Ok(pos)).unwrap();
        }
        assert_eq!(turn.end_step(StepEnd::Answer).await, Ok(Next::Closed));
        assert_eq!(
            tokio::time::timeout(WAIT, session.shutdown())
                .await
                .expect("shutdown timed out"),
            Ok(())
        );
    }

    #[tokio::test]
    async fn page_validates_session_cursor_and_limit_and_includes_pending() {
        let (store, mut store_rx) = controlled_store();
        let (session, mut event_rx) = test_session(store);
        let (turn_id, _, turn) = session.submit("page me".into()).await.unwrap();
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(1))
        );
        let request = next_append(&mut store_rx).await;
        request.reply.send(Ok(1)).unwrap();
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Confirmed(1))
        );
        for pos in [2, 3] {
            record_confirmed(
                &turn,
                &mut store_rx,
                &mut event_rx,
                turn_id,
                Entry::Extension(ExtensionEntry {
                    owner: "test".into(),
                    kind: "note".into(),
                    payload: serde_json::json!({ "pos": pos }),
                }),
                pos,
            )
            .await;
        }

        let page = session.page(None, 3, 1, 2).await.unwrap();
        assert_eq!(
            page.records
                .iter()
                .map(|record| record.pos)
                .collect::<Vec<_>>(),
            vec![1, 2]
        );
        assert_eq!(page.next, Some(3));
        let page = session.page(None, 3, 3, 2).await.unwrap();
        assert_eq!(page.records.len(), 1);
        assert_eq!(page.records[0].pos, 3);
        assert_eq!(page.next, None);
        let page = session.page(None, 3, 4, 2).await.unwrap();
        assert!(page.records.is_empty());
        assert_eq!(page.next, None);
        assert!(matches!(
            session.page(None, 3, 5, 2).await,
            Err(Fault::Invalid(_))
        ));
        assert!(matches!(
            session.page(None, 3, 0, 2).await,
            Err(Fault::Invalid(_))
        ));
        assert!(matches!(
            session.page(None, 3, 1, 0).await,
            Err(Fault::Invalid(_))
        ));
        assert!(matches!(
            session.page(Some("other-session".into()), 3, 1, 2).await,
            Err(Fault::Invalid(_))
        ));
        // Through clamps to the accepted maximum and the limit clamps
        // to the page bound.
        let page = session.page(None, 999, 1, 1000).await.unwrap();
        assert_eq!(page.records.len(), 3);
        assert_eq!(page.next, None);

        // An accepted but unconfirmed record is part of the page.
        let pending = Entry::Extension(ExtensionEntry {
            owner: "test".into(),
            kind: "note".into(),
            payload: serde_json::json!({ "pos": 4 }),
        });
        assert_eq!(recorded(&turn, pending.clone()).await, Ok(4));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(4))
        );
        let page = session.page(None, 4, 4, 10).await.unwrap();
        assert_eq!(page.records.len(), 1);
        assert_eq!(page.records[0].entry, pending);

        let request = next_append(&mut store_rx).await;
        request.reply.send(Ok(4)).unwrap();
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Confirmed(4))
        );
        assert_eq!(turn.end_step(StepEnd::Answer).await, Ok(Next::Closed));
        assert_eq!(
            tokio::time::timeout(WAIT, session.shutdown())
                .await
                .expect("shutdown timed out"),
            Ok(())
        );
    }

    struct RecordingHandler {
        calls: Arc<Mutex<Vec<(String, Vec<String>)>>>,
    }

    impl CommandHandler for RecordingHandler {
        fn invoke(&self, name: &str, arguments: &[String]) -> Pending<'_, ResultOf<InvokeOutcome>> {
            self.calls
                .lock()
                .unwrap()
                .push((name.to_string(), arguments.to_vec()));
            let outcome = match name {
                "need-args" => Ok(InvokeOutcome::MissingArgs),
                "boom" => Err(Fault::Invalid("handler failed".into())),
                _ => Ok(InvokeOutcome::Handled),
            };
            Box::pin(async move { outcome })
        }
    }

    #[tokio::test]
    async fn invoke_defaults_unavailable_and_delegates_to_installed_handler() {
        let (store, _store_rx) = controlled_store();
        let (session, _event_rx) = test_session(store);
        assert_eq!(
            session.invoke("compact", Vec::new()).await,
            Ok(InvokeOutcome::Unavailable)
        );
        let calls = Arc::new(Mutex::new(Vec::new()));
        session.set_command_handler(Arc::new(RecordingHandler {
            calls: Arc::clone(&calls),
        }));
        assert_eq!(
            session.invoke("compact", vec!["2".into()]).await,
            Ok(InvokeOutcome::Handled)
        );
        assert_eq!(
            session.invoke("need-args", Vec::new()).await,
            Ok(InvokeOutcome::MissingArgs)
        );
        assert_eq!(
            session.invoke("boom", Vec::new()).await,
            Err(Fault::Invalid("handler failed".into()))
        );
        assert_eq!(
            *calls.lock().unwrap(),
            vec![
                ("compact".to_string(), vec!["2".to_string()]),
                ("need-args".to_string(), Vec::new()),
                ("boom".to_string(), Vec::new()),
            ]
        );
        assert_eq!(
            tokio::time::timeout(WAIT, session.shutdown())
                .await
                .expect("shutdown timed out"),
            Ok(())
        );
    }

    struct PanicStore;

    impl Store for PanicStore {
        fn append(&self, _record: Record) -> Pending<'_, ResultOf<Pos>> {
            panic!("simulated writer loss");
        }
    }

    #[tokio::test]
    async fn writer_loss_unblocks_save_waiter_and_held_answer() {
        let (session, mut event_rx) = test_session(Arc::new(PanicStore));
        let (turn_id, _, turn) = session.submit("first".into()).await.unwrap();
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(1))
        );

        let fault = tokio::time::timeout(WAIT, session.save_failure())
            .await
            .expect("save failure was not signaled");
        assert_eq!(fault, Fault::Save("session writer stopped".into()));
        assert_eq!(
            tokio::time::timeout(WAIT, next_event(&mut event_rx))
                .await
                .expect("failure event was not published"),
            (turn_id, Event::Failed(fault.clone()))
        );
        assert_eq!(turn.check_active().await, Err(fault.clone()));
        assert_eq!(turn.end_step(StepEnd::Answer).await, Err(fault.clone()));

        assert!(matches!(
            tokio::time::timeout(WAIT, session.shutdown())
                .await
                .expect("shutdown timed out"),
            Err(Fault::Save(_))
        ));
    }

    /// The turns announced and the records accepted, up to the end of `turn`.
    async fn starts_and_records(receiver: &mut LiveReceiver, turn: TurnId) -> Vec<String> {
        let mut seen = Vec::new();
        loop {
            match next_live(receiver).await {
                LiveEvent::Started { turn, cause } => seen.push(format!("{turn} {cause:?}")),
                LiveEvent::Accepted { turn, record } => {
                    seen.push(format!("{turn} {}", entry_kind(&record.entry)));
                }
                LiveEvent::Completed { turn: done, .. }
                | LiveEvent::Interrupted { turn: done, .. }
                    if done == turn =>
                {
                    return seen;
                }
                _ => {}
            }
        }
    }

    #[tokio::test]
    async fn every_turn_is_announced_once_before_its_records() {
        let (store, mut store_rx) = controlled_store();
        let (session, _event_rx) = test_session(store);
        tokio::spawn(async move {
            while let Some(append) = store_rx.recv().await {
                let pos = append.record.pos;
                let _ = append.reply.send(Ok(pos));
            }
        });
        let mut attached = session.attach().await.unwrap();
        let receiver = &mut attached.receiver;

        // A prompt, a correction to it and a follow-up of its own.
        let (turn_id, _, turn) = session.submit("first".into()).await.unwrap();
        session.follow_up("second".into()).await.unwrap();
        session.steer(turn_id, "shorter".into()).await.unwrap();
        turn.record(answer("one")).await.unwrap();
        assert!(matches!(
            turn.end_step(StepEnd::Answer).await,
            Ok(Next::Continue(_))
        ));
        turn.record(answer("one, shorter")).await.unwrap();
        turn.end_step(StepEnd::Answer).await.unwrap();
        assert_eq!(
            starts_and_records(receiver, 1).await,
            ["1 Prompt", "1 user", "1 assistant", "1 user", "1 assistant"]
        );
        let followed = session.take_next_turn().await.unwrap().unwrap();
        followed
            .handle
            .end_step(StepEnd::Interrupted)
            .await
            .unwrap();
        assert_eq!(
            starts_and_records(receiver, 2).await,
            ["2 Prompt", "2 user"]
        );

        // A retry adds no record.
        let (_, _, turn) = session.retry_turn().await.unwrap();
        turn.end_step(StepEnd::Interrupted).await.unwrap();
        assert_eq!(starts_and_records(receiver, 3).await, ["3 Retry"]);

        let message = AgentMessage {
            from: "tests".into(),
            text: "news".into(),
            display: None,
        };
        session.message(message, true).await.unwrap();
        let woken = session.take_next_turn().await.unwrap().unwrap();
        woken.handle.end_step(StepEnd::Interrupted).await.unwrap();
        assert_eq!(
            starts_and_records(receiver, 4).await,
            ["4 Message", "4 message"]
        );
    }

    /// An inbox whose writer is gone, which it learns when it hands over a
    /// record. The sender of reports has to outlive it.
    fn inbox_without_writer() -> (
        mpsc::UnboundedSender<Command>,
        mpsc::UnboundedSender<Report>,
        Arc<AtomicBool>,
    ) {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (writer_tx, _) = mpsc::unbounded_channel();
        let (report_tx, report_rx) = mpsc::unbounded_channel();
        let (_, save_rx) = watch::channel(None);
        let active = Arc::new(AtomicBool::new(false));
        let state = InboxState::new(
            Arc::new(Mutex::new(AcceptedHistory::new(1))),
            Arc::default(),
            Arc::new(|_, _| {}),
            None,
            0,
            false,
            None,
            None,
            Arc::clone(&active),
            Arc::default(),
            Arc::default(),
            watch::Sender::new(0),
            save_rx.clone(),
            tracing::Span::none(),
        );
        tokio::spawn(inbox_task(
            state,
            cmd_rx,
            writer_tx,
            report_rx,
            save_rx,
            cmd_tx.downgrade(),
        ));
        (cmd_tx, report_tx, active)
    }

    async fn ask<T>(
        inbox: &mpsc::UnboundedSender<Command>,
        command: impl FnOnce(oneshot::Sender<T>) -> Command,
    ) -> T {
        let (reply, answer) = oneshot::channel();
        assert!(inbox.send(command(reply)).is_ok(), "the inbox is gone");
        tokio::time::timeout(WAIT, answer).await.unwrap().unwrap()
    }

    /// The turn was announced, so it has to end, once.
    #[tokio::test]
    async fn a_turn_whose_first_record_is_refused_ends_once() {
        for queued in [false, true] {
            let (inbox, _reports, active) = inbox_without_writer();
            let mut attached = ask(&inbox, |reply| Command::Attach { reply })
                .await
                .unwrap();
            if queued {
                ask(&inbox, |reply| Command::FollowUp {
                    text: "go".into(),
                    reply,
                })
                .await
                .unwrap();
                let next = ask(&inbox, |reply| Command::TakeNextTurn { reply }).await;
                assert!(matches!(next, Ok(None)));
            } else {
                let turn_tx = inbox.clone();
                let refused = ask(&inbox, |reply| Command::Submit {
                    text: "go".into(),
                    reply,
                    turn_tx,
                })
                .await;
                assert!(matches!(refused, Err(Fault::Save(_))));
            }
            assert!(!active.load(Ordering::SeqCst), "queued: {queued}");
            ask(&inbox, |reply| Command::Shutdown { reply }).await;
            let mut seen = Vec::new();
            while let Some(event) = attached.receiver.recv().await {
                match event {
                    LiveEvent::PendingInput { .. } => {}
                    LiveEvent::Started { turn, .. } => seen.push(format!("{turn} started")),
                    LiveEvent::Failed { turn, .. } => seen.push(format!("{turn} failed")),
                    other => panic!("unexpected {other:?}"),
                }
            }
            assert_eq!(seen, ["1 started", "1 failed"], "queued: {queued}");
        }
    }

    async fn submit_confirmed(
        session: &Session,
        store_rx: &mut mpsc::UnboundedReceiver<AppendRequest>,
        event_rx: &mut mpsc::UnboundedReceiver<TurnEvent>,
        text: &str,
    ) -> (TurnId, Arc<dyn ActiveTurn>) {
        let (turn_id, pos, turn) = session.submit(text.into()).await.unwrap();
        assert_eq!(pos, 1);
        assert_eq!(next_event(event_rx).await, (turn_id, Event::Accepted(1)));
        let request = next_append(store_rx).await;
        request.reply.send(Ok(1)).unwrap();
        assert_eq!(next_event(event_rx).await, (turn_id, Event::Confirmed(1)));
        (turn_id, turn)
    }

    fn call_activity(id: &str, parent: Option<&str>) -> CallActivity {
        CallActivity {
            id: id.into(),
            name: "read".into(),
            parent: parent.map(Into::into),
            state: CallState::Accepted,
            preview: None,
        }
    }

    fn ids(calls: &[&CallActivity]) -> Vec<String> {
        calls.iter().map(|call| call.id.clone()).collect()
    }

    /// A chain `r <- n0 <- n1 <- ... <- n{len-1}`.
    fn deep_chain(len: usize) -> Vec<CallActivity> {
        (0..len)
            .map(|i| {
                let parent = if i == 0 {
                    "r".to_string()
                } else {
                    format!("n{}", i - 1)
                };
                call_activity(&format!("n{i}"), Some(&parent))
            })
            .collect()
    }

    /// `len` direct children of `r`.
    fn wide_tree(len: usize) -> Vec<CallActivity> {
        (0..len)
            .map(|i| call_activity(&format!("w{i}"), Some("r")))
            .collect()
    }

    #[test]
    fn descendants_keep_first_report_order_and_skip_unrelated_calls() {
        let calls = [
            call_activity("g", Some("c")),
            call_activity("unrelated", Some("elsewhere")),
            call_activity("c", Some("root")),
            call_activity("d", Some("root")),
            call_activity("root", None),
        ];
        let found = descendants(calls.iter(), "root");
        assert_eq!(ids(&found), ["g", "c", "d"]);
        // The root has no parent link back to itself, so it is not
        // its own descendant.
        assert!(found.iter().all(|call| call.id != "root"));
    }

    #[test]
    fn descendants_terminate_on_cycles_and_self_parents() {
        // a and b parent each other: the root is reached again.
        let calls = [call_activity("b", Some("a")), call_activity("a", Some("b"))];
        assert_eq!(ids(&descendants(calls.iter(), "a")), ["b", "a"]);

        // A call that parents itself is its own descendant.
        let calls = [call_activity("s", Some("s"))];
        assert_eq!(ids(&descendants(calls.iter(), "s")), ["s"]);

        // A cycle that does not reach the root leaves the root out.
        let calls = [
            call_activity("x", Some("y")),
            call_activity("y", Some("x")),
            call_activity("root", None),
        ];
        assert_eq!(
            ids(&descendants(calls.iter(), "root")),
            Vec::<String>::new()
        );
    }

    #[test]
    fn descendants_of_a_deep_chain_and_wide_tree_are_complete() {
        const LEN: usize = 50_000;
        let chain = deep_chain(LEN);
        let found = descendants(chain.iter(), "r");
        assert_eq!(found.len(), LEN);
        assert_eq!(found.first().map(|call| call.id.as_str()), Some("n0"));
        assert_eq!(
            found.last().map(|call| call.id.as_str()),
            Some(format!("n{}", LEN - 1).as_str())
        );

        let wide = wide_tree(LEN);
        let found = descendants(wide.iter(), "r");
        assert_eq!(found.len(), LEN);
        assert_eq!(found.last().map(|call| call.id.as_str()), Some("w49999"));
    }

    #[test]
    fn descendants_visit_each_call_exactly_twice() {
        const LEN: usize = 50_000;
        for calls in [deep_chain(LEN), wide_tree(LEN)] {
            let visits = std::cell::Cell::new(0usize);
            let found = descendants(calls.iter().inspect(|_| visits.set(visits.get() + 1)), "r");
            assert_eq!(found.len(), LEN);
            assert_eq!(visits.get(), 2 * calls.len());
        }
    }

    fn report_provisional(turn: &Arc<dyn ActiveTurn>, id: &str, parent: &str) {
        turn.report_call(CallReport::Provisional {
            id: id.into(),
            name: "read".into(),
            parent: Some(parent.into()),
            preview: String::new(),
        });
    }

    #[tokio::test]
    async fn child_records_follow_first_report_order_through_grandchildren() {
        let (store, mut store_rx) = controlled_store();
        let (session, mut event_rx) = test_session(store);
        let (turn_id, turn) =
            submit_confirmed(&session, &mut store_rx, &mut event_rx, "fix it").await;
        // The grandchild is reported before its parent; unrelated
        // calls are not attached.
        report_provisional(&turn, "c1:2", "c1:1");
        report_provisional(&turn, "c1:1", "c1");
        report_provisional(&turn, "other:1", "other");
        assert_eq!(recorded(&turn, tool_outcome("c1")).await, Ok(2));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(2))
        );
        let request = next_append(&mut store_rx).await;
        let mut expected = tool_outcome("c1");
        if let Entry::Tool(outcome) = &mut expected {
            outcome.children.push(ChildCallRecord::new(
                "c1:2",
                "read",
                "c1:1",
                Status::Unresolved,
            ));
            outcome.children.push(ChildCallRecord::new(
                "c1:1",
                "read",
                "c1",
                Status::Unresolved,
            ));
        }
        assert_eq!(
            request.record,
            Record {
                pos: 2,
                entry: expected
            }
        );
        request.reply.send(Ok(2)).unwrap();
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Confirmed(2))
        );
    }

    #[tokio::test]
    async fn child_records_terminate_on_cycles_and_self_parents() {
        let (store, mut store_rx) = controlled_store();
        let (session, mut event_rx) = test_session(store);
        let (turn_id, turn) =
            submit_confirmed(&session, &mut store_rx, &mut event_rx, "fix it").await;
        // a and b parent each other: the root is reached again through
        // the cycle, so it is attached too. s parents itself.
        report_provisional(&turn, "b", "a");
        report_provisional(&turn, "a", "b");
        report_provisional(&turn, "s", "s");
        assert_eq!(recorded(&turn, tool_outcome("a")).await, Ok(2));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(2))
        );
        let request = next_append(&mut store_rx).await;
        let mut expected = tool_outcome("a");
        if let Entry::Tool(outcome) = &mut expected {
            outcome
                .children
                .push(ChildCallRecord::new("b", "read", "a", Status::Unresolved));
            outcome
                .children
                .push(ChildCallRecord::new("a", "read", "b", Status::Unresolved));
        }
        assert_eq!(
            request.record,
            Record {
                pos: 2,
                entry: expected
            }
        );
        request.reply.send(Ok(2)).unwrap();
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Confirmed(2))
        );

        assert_eq!(recorded(&turn, tool_outcome("s")).await, Ok(3));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(3))
        );
        let request = next_append(&mut store_rx).await;
        let mut expected = tool_outcome("s");
        if let Entry::Tool(outcome) = &mut expected {
            outcome
                .children
                .push(ChildCallRecord::new("s", "read", "s", Status::Unresolved));
        }
        assert_eq!(
            request.record,
            Record {
                pos: 3,
                entry: expected
            }
        );
        request.reply.send(Ok(3)).unwrap();
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Confirmed(3))
        );
    }

    fn answer(text: &str) -> Entry {
        Entry::Assistant(Reply {
            thinking: String::new(),
            sources: Vec::new(),
            effort: None,
            replay: None,

            usage: None,
            metadata: None,
            text: text.to_string(),
            calls: Vec::new(),
        })
    }

    #[tokio::test]
    async fn steering_held_until_batch_end_delivered_once() {
        let (store, mut store_rx) = controlled_store();
        let (session, mut event_rx) = test_session(store);
        let (turn_id, turn) =
            submit_confirmed(&session, &mut store_rx, &mut event_rx, "fix it").await;
        record_confirmed(
            &turn,
            &mut store_rx,
            &mut event_rx,
            turn_id,
            assistant_call("e1", "edit"),
            2,
        )
        .await;

        assert_eq!(
            session.steer(turn_id, "use the other file".into()).await,
            Ok(ControlReply::Queued(turn_id))
        );
        // Nothing is appended for the steering while the batch runs.
        assert!(matches!(
            store_rx.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));

        record_confirmed(
            &turn,
            &mut store_rx,
            &mut event_rx,
            turn_id,
            tool_outcome("e1"),
            3,
        )
        .await;
        let mut attachment = session.attach().await.unwrap();
        assert_eq!(
            unnumbered(attachment.snapshot.pending_input.clone()),
            vec![steering("use the other file")]
        );
        assert_eq!(turn.end_step(StepEnd::Tools).await, Ok(Next::Continue(4)));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(4))
        );
        assert_eq!(
            next_live(&mut attachment.receiver).await,
            LiveEvent::Accepted {
                turn: turn_id,
                record: Record {
                    pos: 4,
                    entry: Entry::User("use the other file".into()),
                },
            }
        );
        assert_eq!(
            next_live(&mut attachment.receiver).await,
            LiveEvent::PendingInput {
                pending_input: Vec::new()
            }
        );
        let request = next_append(&mut store_rx).await;
        assert_eq!(
            request.record.entry,
            Entry::User("use the other file".into())
        );
        request.reply.send(Ok(4)).unwrap();
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Confirmed(4))
        );
        // No duplicate delivery at the following (answer) boundary.
        record_confirmed(
            &turn,
            &mut store_rx,
            &mut event_rx,
            turn_id,
            answer("done"),
            5,
        )
        .await;
        assert_eq!(turn.end_step(StepEnd::Answer).await, Ok(Next::Closed));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Completed(5))
        );
        assert!(matches!(
            store_rx.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        assert_eq!(session.shutdown().await, Ok(()));
    }

    /// Steering typed while the final answer streams must not be lost: the
    /// turn takes it as input and continues instead of completing.
    #[tokio::test]
    async fn steering_at_the_answer_boundary_continues_the_turn() {
        let (store, mut store_rx) = controlled_store();
        let (session, mut event_rx) = test_session(store);
        let (turn_id, turn) =
            submit_confirmed(&session, &mut store_rx, &mut event_rx, "fix it").await;
        record_confirmed(
            &turn,
            &mut store_rx,
            &mut event_rx,
            turn_id,
            answer("done"),
            2,
        )
        .await;
        assert_eq!(
            session.steer(turn_id, "also the tests".into()).await,
            Ok(ControlReply::Queued(turn_id))
        );
        assert_eq!(turn.end_step(StepEnd::Answer).await, Ok(Next::Continue(3)));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(3))
        );
        let request = next_append(&mut store_rx).await;
        assert_eq!(request.record.entry, Entry::User("also the tests".into()));
        request.reply.send(Ok(3)).unwrap();
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Confirmed(3))
        );
        assert!(
            session
                .attach()
                .await
                .unwrap()
                .snapshot
                .pending_input
                .is_empty()
        );

        record_confirmed(
            &turn,
            &mut store_rx,
            &mut event_rx,
            turn_id,
            answer("both"),
            4,
        )
        .await;
        assert_eq!(turn.end_step(StepEnd::Answer).await, Ok(Next::Closed));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Completed(4))
        );
        assert_eq!(session.shutdown().await, Ok(()));
    }

    /// Whatever the loop was about to do, a stopping turn ends interrupted,
    /// records nothing more and accepts no steering it would then drop.
    #[tokio::test]
    async fn stopping_turn_ends_interrupted_at_any_boundary_and_refuses_steering() {
        let feedback = crate::contracts::Feedback {
            owner: "reviewer".into(),
            source: "lint".into(),
            text: "keep going".into(),
        };
        for reason in [
            StepEnd::Tools,
            StepEnd::Answer,
            StepEnd::Workflow(vec![feedback]),
        ] {
            let (store, mut store_rx) = controlled_store();
            let (session, mut event_rx) = test_session(store);
            let (turn_id, turn) =
                submit_confirmed(&session, &mut store_rx, &mut event_rx, "go").await;
            assert_eq!(
                session.steer(turn_id, "before the stop".into()).await,
                Ok(ControlReply::Queued(turn_id))
            );
            assert_eq!(
                session.cancel(turn_id).await,
                Ok(ControlReply::Stopping(turn_id))
            );
            assert_eq!(
                session.steer(turn_id, "too late".into()).await,
                Err(Fault::StaleTurn)
            );
            assert_eq!(turn.end_step(reason).await, Ok(Next::Closed));
            assert_eq!(
                next_event(&mut event_rx).await,
                (turn_id, Event::Interrupted(1))
            );
            assert!(matches!(
                store_rx.try_recv(),
                Err(mpsc::error::TryRecvError::Empty)
            ));
            assert_eq!(session.shutdown().await, Ok(()));
        }
    }

    /// Resuming follow-ups while the turn is still stopping takes effect once
    /// the interruption is final, not before.
    #[tokio::test]
    async fn follow_ups_resumed_while_stopping_start_after_the_interruption() {
        let (store, mut store_rx) = controlled_store();
        let (session, mut event_rx) = test_session(store);
        let (turn_id, turn) = submit_confirmed(&session, &mut store_rx, &mut event_rx, "go").await;
        session.follow_up("later".into()).await.unwrap();
        session.cancel(turn_id).await.unwrap();
        assert!(session.resume_follow_ups().await.unwrap().is_none());
        assert!(matches!(
            event_rx.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));

        assert_eq!(turn.end_step(StepEnd::Interrupted).await, Ok(Next::Closed));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Interrupted(1))
        );
        let pending = session
            .take_next_turn()
            .await
            .unwrap()
            .expect("resumed follow-up starts");
        assert_eq!((pending.turn, pending.through), (2, 2));
        let request = next_append(&mut store_rx).await;
        assert_eq!(request.record.entry, Entry::User("later".into()));
        request.reply.send(Ok(2)).unwrap();
        assert_eq!(
            pending.handle.end_step(StepEnd::Interrupted).await,
            Ok(Next::Closed)
        );
        assert_eq!(session.shutdown().await, Ok(()));
    }

    #[tokio::test]
    async fn follow_up_starts_next_turn_only_after_confirmed_completion() {
        let (store, mut store_rx) = controlled_store();
        let (session, mut event_rx) = test_session(store);
        let (turn_id, turn) =
            submit_confirmed(&session, &mut store_rx, &mut event_rx, "first").await;
        assert_eq!(
            session.follow_up("later".into()).await,
            Ok(ControlReply::QueuedForLater)
        );
        assert_eq!(recorded(&turn, answer("done")).await, Ok(2));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(2))
        );
        let request = next_append(&mut store_rx).await;
        let mut end = Box::pin(turn.end_step(StepEnd::Answer));
        tokio::select! {
            biased;
            _ = &mut end => panic!("end step completed before save confirmation"),
            _ = turn.check_active() => {}
        }
        // Held final saving: the follow-up turn is not started yet.
        assert!(matches!(session.take_next_turn().await, Ok(None)));
        request.reply.send(Ok(2)).unwrap();
        assert_eq!(end.await, Ok(Next::Closed));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Confirmed(2))
        );
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Completed(2))
        );
        // The follow-up was accepted as the next turn's user entry.
        assert_eq!(next_event(&mut event_rx).await, (2, Event::Accepted(3)));
        let request = next_append(&mut store_rx).await;
        assert_eq!(request.record.entry, Entry::User("later".into()));
        request.reply.send(Ok(3)).unwrap();
        assert_eq!(next_event(&mut event_rx).await, (2, Event::Confirmed(3)));

        let pending = session
            .take_next_turn()
            .await
            .unwrap()
            .expect("next turn ready");
        assert_eq!((pending.turn, pending.through), (2, 3));
        let snapshot = session.attach().await.unwrap().snapshot;
        assert_eq!(snapshot.turn, Some(2));
        assert_eq!(snapshot.phase, Phase::Preparing);
        assert!(snapshot.pending_input.is_empty());
        assert_eq!(turn.check_active().await, Err(Fault::StaleTurn));

        record_confirmed(
            &pending.handle,
            &mut store_rx,
            &mut event_rx,
            2,
            answer("second done"),
            4,
        )
        .await;
        assert_eq!(
            pending.handle.end_step(StepEnd::Answer).await,
            Ok(Next::Closed)
        );
        assert_eq!(next_event(&mut event_rx).await, (2, Event::Completed(4)));
        assert_eq!(session.shutdown().await, Ok(()));
    }

    #[tokio::test]
    async fn cancel_between_edits_interrupted_after_save_confirm_pauses_followups() {
        let (store, mut store_rx) = controlled_store();
        let (session, mut event_rx) = test_session(store);
        let (turn_id, turn) =
            submit_confirmed(&session, &mut store_rx, &mut event_rx, "edit both").await;
        let two_edits = Entry::Assistant(Reply {
            thinking: String::new(),
            sources: Vec::new(),
            effort: None,
            replay: None,

            usage: None,
            metadata: None,
            text: String::new(),
            calls: vec![
                Call {
                    id: "e1".into(),
                    name: "edit".into(),
                    args: "{}".into(),
                },
                Call {
                    id: "e2".into(),
                    name: "edit".into(),
                    args: "{}".into(),
                },
            ],
        });
        record_confirmed(&turn, &mut store_rx, &mut event_rx, turn_id, two_edits, 2).await;
        record_confirmed(
            &turn,
            &mut store_rx,
            &mut event_rx,
            turn_id,
            tool_outcome("e1"),
            3,
        )
        .await;
        assert_eq!(
            session.follow_up("later".into()).await,
            Ok(ControlReply::QueuedForLater)
        );
        assert_eq!(
            session.cancel(turn_id).await,
            Ok(ControlReply::Stopping(turn_id))
        );
        assert!(turn.cancel_token().is_cancelled());
        let snapshot = session.attach().await.unwrap().snapshot;
        assert_eq!(snapshot.phase, Phase::Cancelling);
        assert_eq!(
            unnumbered(snapshot.pending_input),
            vec![follow_up("later", false)]
        );
        assert_eq!(turn.check_active().await, Err(Fault::Cancelled));

        // The undispatched second edit gets its single synthetic
        // outcome, recorded before the interruption is published.
        let skipped = Entry::Tool(Outcome {
            children: Vec::new(),
            images: Vec::new(),
            id: "e2".into(),
            status: Status::Cancelled,
            content: "cancelled before dispatch: the tool did not run".into(),
        });
        assert_eq!(recorded(&turn, skipped.clone()).await, Ok(4));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(4))
        );
        let request = next_append(&mut store_rx).await;
        assert_eq!(request.record.entry, skipped);
        let mut end = Box::pin(turn.end_step(StepEnd::Interrupted));
        tokio::select! {
            biased;
            _ = &mut end => panic!("interruption published before save confirmation"),
            _ = turn.check_active() => {}
        }
        assert!(matches!(
            event_rx.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        let mut attachment = session.attach().await.unwrap();
        request.reply.send(Ok(4)).unwrap();
        assert_eq!(end.await, Ok(Next::Closed));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Confirmed(4))
        );
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Interrupted(4))
        );
        assert_eq!(
            next_live(&mut attachment.receiver).await,
            LiveEvent::Confirmed {
                turn: turn_id,
                through: 4
            }
        );
        assert_eq!(
            next_live(&mut attachment.receiver).await,
            LiveEvent::Interrupted {
                turn: turn_id,
                through: 4,
                undelivered: None,
            }
        );
        // Late records from the interrupted turn never land.
        assert_eq!(turn.record(tool_outcome("e2")).await, Err(Fault::StaleTurn));
        assert_eq!(turn.end_step(StepEnd::Tools).await, Err(Fault::StaleTurn));
        // Follow-ups are paused: no automatic next turn.
        assert!(matches!(session.take_next_turn().await, Ok(None)));
        let snapshot = session.attach().await.unwrap().snapshot;
        assert_eq!(
            unnumbered(snapshot.pending_input),
            vec![follow_up("later", true)]
        );
        let pending = session
            .resume_follow_ups()
            .await
            .unwrap()
            .expect("resumed follow-up turn");
        assert_eq!((pending.turn, pending.through), (2, 5));
        assert_eq!(next_event(&mut event_rx).await, (2, Event::Accepted(5)));
        let request = next_append(&mut store_rx).await;
        assert_eq!(request.record.entry, Entry::User("later".into()));
        request.reply.send(Ok(5)).unwrap();
        assert_eq!(next_event(&mut event_rx).await, (2, Event::Confirmed(5)));
        assert_eq!(turn.record(tool_outcome("e2")).await, Err(Fault::StaleTurn));
        record_confirmed(
            &pending.handle,
            &mut store_rx,
            &mut event_rx,
            2,
            answer("resumed done"),
            6,
        )
        .await;
        assert_eq!(
            pending.handle.end_step(StepEnd::Answer).await,
            Ok(Next::Closed)
        );
        assert_eq!(next_event(&mut event_rx).await, (2, Event::Completed(6)));
        assert_eq!(session.shutdown().await, Ok(()));
    }

    #[tokio::test]
    async fn cancel_ignored_once_final_saving_begins() {
        let (store, mut store_rx) = controlled_store();
        let (session, mut event_rx) = test_session(store);
        let (turn_id, turn) =
            submit_confirmed(&session, &mut store_rx, &mut event_rx, "keep").await;
        assert_eq!(recorded(&turn, answer("done")).await, Ok(2));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(2))
        );
        let request = next_append(&mut store_rx).await;
        let mut end = Box::pin(turn.end_step(StepEnd::Answer));
        tokio::select! {
            biased;
            _ = &mut end => panic!("end step completed before save confirmation"),
            _ = turn.check_active() => {}
        }
        assert_eq!(session.cancel(turn_id).await, Err(Fault::Busy));
        assert_eq!(
            session.steer(turn_id, "one more thing".into()).await,
            Err(Fault::StaleTurn)
        );
        assert!(!turn.cancel_token().is_cancelled());
        request.reply.send(Ok(2)).unwrap();
        assert_eq!(end.await, Ok(Next::Closed));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Confirmed(2))
        );
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Completed(2))
        );
        assert!(matches!(
            event_rx.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        assert_eq!(session.cancel(turn_id).await, Err(Fault::StaleTurn));
        assert_eq!(session.shutdown().await, Ok(()));
    }

    #[tokio::test]
    async fn failed_save_with_queued_followup_starts_no_next_turn() {
        let (store, mut store_rx) = controlled_store();
        let (session, mut event_rx) = test_session(store);
        let (turn_id, turn) =
            submit_confirmed(&session, &mut store_rx, &mut event_rx, "first").await;
        assert_eq!(
            session.follow_up("later".into()).await,
            Ok(ControlReply::QueuedForLater)
        );
        assert_eq!(recorded(&turn, answer("done")).await, Ok(2));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(2))
        );
        let request = next_append(&mut store_rx).await;
        let mut end = Box::pin(turn.end_step(StepEnd::Answer));
        tokio::select! {
            biased;
            _ = &mut end => panic!("end step completed before save confirmation"),
            _ = turn.check_active() => {}
        }
        let fault = Fault::Save("disk full".into());
        request.reply.send(Err(fault.clone())).unwrap();
        assert_eq!(end.await, Err(fault.clone()));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Failed(fault.clone()))
        );
        assert!(matches!(
            event_rx.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        assert_eq!(session.take_next_turn().await.err(), Some(fault.clone()));
        assert_eq!(
            session.submit("again".into()).await.err(),
            Some(fault.clone())
        );
        // Attach is rejected after a fatal save failure.
        assert_eq!(session.attach().await.err(), Some(fault.clone()));
        assert_eq!(session.shutdown().await, Err(fault));
    }

    /// Steering the turn never delivered comes back at its end, in send
    /// order, each message whole. Queued follow-ups stay held.
    #[tokio::test]
    async fn interrupt_returns_undelivered_steering_in_send_order() {
        let (store, mut store_rx) = controlled_store();
        let (session, mut event_rx) = test_session(store);
        let (turn_id, turn) = submit_confirmed(&session, &mut store_rx, &mut event_rx, "go").await;
        let mut attachment = session.attach().await.unwrap();
        assert_eq!(
            session.steer(turn_id, "first".into()).await,
            Ok(ControlReply::Queued(turn_id))
        );
        assert_eq!(
            session.steer(turn_id, "second  line\n  two".into()).await,
            Ok(ControlReply::Queued(turn_id))
        );
        assert_eq!(
            session.follow_up("later".into()).await,
            Ok(ControlReply::QueuedForLater)
        );
        assert_eq!(
            session.cancel(turn_id).await,
            Ok(ControlReply::Stopping(turn_id))
        );
        assert_eq!(turn.end_step(StepEnd::Interrupted).await, Ok(Next::Closed));
        let undelivered = loop {
            match next_live(&mut attachment.receiver).await {
                LiveEvent::PendingInput { .. } => {}
                LiveEvent::Interrupted {
                    turn,
                    through: 1,
                    undelivered,
                } => {
                    assert_eq!(turn, turn_id);
                    break undelivered;
                }
                other => panic!("unexpected live event {other:?}"),
            }
        };
        assert_eq!(
            undelivered.map(|batch| batch.texts),
            Some(vec!["first".to_string(), "second  line\n  two".to_string()])
        );
        let snapshot = session.attach().await.unwrap().snapshot;
        assert_eq!(
            unnumbered(snapshot.pending_input),
            vec![follow_up("later", true)]
        );
        assert_eq!(session.shutdown().await, Ok(()));
    }

    /// The undelivered steering of an ended turn stays in the snapshot until
    /// the next turn starts, so a frontend that missed the terminal event can
    /// restore it.
    #[tokio::test]
    async fn ended_turn_undelivered_is_kept_in_snapshot_until_next_turn() {
        let (store, mut store_rx) = controlled_store();
        let (session, mut event_rx) = test_session(store);
        let (turn_id, turn) = submit_confirmed(&session, &mut store_rx, &mut event_rx, "go").await;
        assert_eq!(
            session.steer(turn_id, "kept".into()).await,
            Ok(ControlReply::Queued(turn_id))
        );
        assert_eq!(
            session.cancel(turn_id).await,
            Ok(ControlReply::Stopping(turn_id))
        );
        assert_eq!(turn.end_step(StepEnd::Interrupted).await, Ok(Next::Closed));
        let snapshot = session.attach().await.unwrap().snapshot;
        assert_eq!(
            snapshot.ended_undelivered.map(|batch| batch.texts),
            Some(vec!["kept".to_string()])
        );
        let (next_id, pos, _next) = session.submit("again".into()).await.unwrap();
        assert_eq!(pos, 2);
        // The first turn's Interrupted event may still be queued: skip to ours.
        while next_event(&mut event_rx).await != (next_id, Event::Accepted(2)) {}
        let request = next_append(&mut store_rx).await;
        request.reply.send(Ok(2)).unwrap();
        while next_event(&mut event_rx).await != (next_id, Event::Confirmed(2)) {}
        let snapshot = session.attach().await.unwrap().snapshot;
        assert_eq!(snapshot.ended_undelivered, None);
        assert_eq!(session.shutdown().await, Ok(()));
    }

    /// Steering that a step boundary already recorded is delivered, so an
    /// interrupt after it returns only the steering still waiting.
    #[tokio::test]
    async fn steering_delivered_before_an_interrupt_is_not_returned() {
        let (store, mut store_rx) = controlled_store();
        let (session, mut event_rx) = test_session(store);
        let (turn_id, turn) =
            submit_confirmed(&session, &mut store_rx, &mut event_rx, "fix it").await;
        record_confirmed(
            &turn,
            &mut store_rx,
            &mut event_rx,
            turn_id,
            assistant_call("e1", "edit"),
            2,
        )
        .await;
        assert_eq!(
            session.steer(turn_id, "delivered".into()).await,
            Ok(ControlReply::Queued(turn_id))
        );
        record_confirmed(
            &turn,
            &mut store_rx,
            &mut event_rx,
            turn_id,
            tool_outcome("e1"),
            3,
        )
        .await;
        assert_eq!(turn.end_step(StepEnd::Tools).await, Ok(Next::Continue(4)));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(4))
        );
        next_append(&mut store_rx).await.reply.send(Ok(4)).unwrap();
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Confirmed(4))
        );
        assert_eq!(
            session.steer(turn_id, "still waiting".into()).await,
            Ok(ControlReply::Queued(turn_id))
        );
        let mut attachment = session.attach().await.unwrap();
        assert_eq!(
            session.cancel(turn_id).await,
            Ok(ControlReply::Stopping(turn_id))
        );
        assert_eq!(turn.end_step(StepEnd::Interrupted).await, Ok(Next::Closed));
        let undelivered = loop {
            match next_live(&mut attachment.receiver).await {
                LiveEvent::PendingInput { .. } => {}
                LiveEvent::Interrupted { undelivered, .. } => break undelivered,
                other => panic!("unexpected live event {other:?}"),
            }
        };
        assert_eq!(
            undelivered.map(|batch| batch.texts),
            Some(vec!["still waiting".to_string()])
        );
        assert!(matches!(
            store_rx.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        assert_eq!(session.shutdown().await, Ok(()));
    }

    /// A retry keeps steering waiting. When the retried attempt fails, the
    /// steering comes back, and the older follow-up stays held until resumed.
    #[tokio::test]
    async fn failed_turn_returns_steering_and_holds_older_followups() {
        let (store, mut store_rx) = controlled_store();
        let (session, mut event_rx) = test_session(store);
        let (turn_id, turn) =
            submit_confirmed(&session, &mut store_rx, &mut event_rx, "fail it").await;
        let mut attachment = session.attach().await.unwrap();
        assert_eq!(
            session.steer(turn_id, "kept after retry".into()).await,
            Ok(ControlReply::Queued(turn_id))
        );
        assert_eq!(
            session.follow_up("old".into()).await,
            Ok(ControlReply::QueuedForLater)
        );
        turn.retrying(None);
        let fault = Fault::Invalid("provider failed".to_string());
        assert_eq!(
            turn.end_step(StepEnd::Failed(fault.clone())).await,
            Err(fault.clone())
        );
        let undelivered = loop {
            match next_live(&mut attachment.receiver).await {
                LiveEvent::PendingInput { .. } | LiveEvent::Retrying { .. } => {}
                LiveEvent::Failed {
                    turn,
                    fault: got,
                    undelivered,
                } => {
                    assert_eq!((turn, got), (turn_id, fault.clone()));
                    break undelivered;
                }
                other => panic!("unexpected live event {other:?}"),
            }
        };
        assert_eq!(
            undelivered.map(|batch| batch.texts),
            Some(vec!["kept after retry".to_string()])
        );
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Retrying(None))
        );
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Failed(fault.clone()))
        );
        // The failed turn paused the queue: nothing starts by itself.
        assert!(matches!(session.take_next_turn().await, Ok(None)));
        assert_eq!(
            session.follow_up("new".into()).await,
            Ok(ControlReply::QueuedForLater)
        );
        assert!(matches!(session.take_next_turn().await, Ok(None)));
        let snapshot = session.attach().await.unwrap().snapshot;
        assert_eq!(
            unnumbered(snapshot.pending_input),
            vec![follow_up("old", true), follow_up("new", true)]
        );
        let resumed = session
            .resume_follow_ups()
            .await
            .unwrap()
            .expect("resuming starts the oldest held follow-up");
        assert_eq!(resumed.turn, 2);
        let request = next_append(&mut store_rx).await;
        assert_eq!(request.record.entry, Entry::User("old".into()));
        request.reply.send(Ok(request.record.pos)).unwrap();
        assert_eq!(session.shutdown().await, Ok(()));
    }

    /// A follow-up queued after an interrupt, with nothing held, starts as
    /// soon as the session is idle. The pause only holds older work.
    #[tokio::test]
    async fn followup_after_interrupt_starts_when_nothing_is_held() {
        let (store, mut store_rx) = controlled_store();
        let (session, mut event_rx) = test_session(store);
        let (turn_id, turn) =
            submit_confirmed(&session, &mut store_rx, &mut event_rx, "stop me").await;
        assert_eq!(
            session.cancel(turn_id).await,
            Ok(ControlReply::Stopping(turn_id))
        );
        assert_eq!(turn.end_step(StepEnd::Interrupted).await, Ok(Next::Closed));
        assert!(matches!(session.take_next_turn().await, Ok(None)));
        assert_eq!(
            session.follow_up("fresh".into()).await,
            Ok(ControlReply::QueuedForLater)
        );
        let started = session
            .take_next_turn()
            .await
            .unwrap()
            .expect("nothing is held, so the new follow-up starts");
        assert_eq!(started.turn, 2);
        let request = next_append(&mut store_rx).await;
        assert_eq!(request.record.entry, Entry::User("fresh".into()));
        request.reply.send(Ok(request.record.pos)).unwrap();
        assert_eq!(session.shutdown().await, Ok(()));
    }

    /// A save fault ends the turn and returns the steering it never
    /// delivered. No queued work starts.
    #[tokio::test]
    async fn save_fault_returns_undelivered_steering_and_starts_nothing() {
        let (store, mut store_rx) = controlled_store();
        let (session, mut event_rx) = test_session(store);
        let (turn_id, turn) =
            submit_confirmed(&session, &mut store_rx, &mut event_rx, "first").await;
        let mut attachment = session.attach().await.unwrap();
        assert_eq!(recorded(&turn, answer("done")).await, Ok(2));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(2))
        );
        let request = next_append(&mut store_rx).await;
        assert_eq!(
            session.steer(turn_id, "unsaved correction".into()).await,
            Ok(ControlReply::Queued(turn_id))
        );
        assert_eq!(
            session.follow_up("later".into()).await,
            Ok(ControlReply::QueuedForLater)
        );
        let fault = Fault::Save("disk full".into());
        request.reply.send(Err(fault.clone())).unwrap();
        let undelivered = loop {
            match next_live(&mut attachment.receiver).await {
                LiveEvent::PendingInput { .. } | LiveEvent::Accepted { .. } => {}
                LiveEvent::Failed {
                    turn,
                    fault: got,
                    undelivered,
                } => {
                    assert_eq!((turn, got), (turn_id, fault.clone()));
                    break undelivered;
                }
                other => panic!("unexpected live event {other:?}"),
            }
        };
        assert_eq!(
            undelivered.map(|batch| batch.texts),
            Some(vec!["unsaved correction".to_string()])
        );
        assert_eq!(session.take_next_turn().await.err(), Some(fault.clone()));
        assert_eq!(session.shutdown().await, Err(fault));
    }

    fn saved_notice() -> serde_json::Value {
        serde_json::json!({"text": "heads up", "level": "info", "owner": "fixture"})
    }

    fn notice_entry() -> Entry {
        Entry::Extension(ExtensionEntry {
            owner: NOTICE_OWNER.to_string(),
            kind: NOTICE_KIND.to_string(),
            payload: saved_notice(),
        })
    }

    /// Take the next append, check it and confirm it.
    async fn confirm(
        store_rx: &mut mpsc::UnboundedReceiver<AppendRequest>,
        pos: Pos,
        entry: Entry,
    ) {
        let request = next_append(store_rx).await;
        assert_eq!(request.record, Record { pos, entry });
        request.reply.send(Ok(pos)).expect("send ack");
    }

    #[tokio::test]
    async fn a_notice_is_recorded_between_a_call_and_its_outcome() {
        let (store, mut store_rx) = controlled_store();
        let (session, mut event_rx) = test_session(store);
        let (turn_id, turn) = submit_confirmed(&session, &mut store_rx, &mut event_rx, "go").await;
        let mut attachment = session.attach().await.unwrap();
        record_confirmed(
            &turn,
            &mut store_rx,
            &mut event_rx,
            turn_id,
            assistant_call("r1", "read"),
            2,
        )
        .await;

        assert_eq!(session.record_notice(saved_notice()).await, Ok(3));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(3))
        );
        // The live stream gives it to the running turn.
        loop {
            if let LiveEvent::Accepted { turn, record } = next_live(&mut attachment.receiver).await
                && record.pos == 3
            {
                assert_eq!((turn, record.entry), (turn_id, notice_entry()));
                break;
            }
        }
        // Only notices are let in: every other append from outside waits.
        assert_eq!(session.append_entry(notice_entry()).await, Err(Fault::Busy));

        confirm(&mut store_rx, 3, notice_entry()).await;
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Confirmed(3))
        );
        record_confirmed(
            &turn,
            &mut store_rx,
            &mut event_rx,
            turn_id,
            tool_outcome("r1"),
            4,
        )
        .await;
        assert_eq!(session.shutdown().await, Ok(()));
    }

    #[tokio::test]
    async fn a_notice_recorded_while_the_end_is_held_does_not_move_it() {
        let (store, mut store_rx) = controlled_store();
        let (session, mut event_rx) = test_session(store);
        let (turn_id, turn) = submit_confirmed(&session, &mut store_rx, &mut event_rx, "go").await;
        assert_eq!(recorded(&turn, answer("done")).await, Ok(2));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(2))
        );
        let request = next_append(&mut store_rx).await;
        let mut end = Box::pin(turn.end_step(StepEnd::Answer));
        tokio::select! {
            biased;
            _ = &mut end => panic!("end step completed before save confirmation"),
            _ = turn.check_active() => {}
        }

        assert_eq!(session.record_notice(saved_notice()).await, Ok(3));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(3))
        );
        // The turn ends once its own last record is saved.
        request.reply.send(Ok(2)).unwrap();
        assert_eq!(end.await, Ok(Next::Closed));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Confirmed(2))
        );
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Completed(2))
        );
        confirm(&mut store_rx, 3, notice_entry()).await;
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Confirmed(3))
        );
        assert_eq!(session.shutdown().await, Ok(()));
    }

    #[tokio::test]
    async fn a_notice_is_recorded_while_a_turn_is_cancelling() {
        let (store, mut store_rx) = controlled_store();
        let (session, mut event_rx) = test_session(store);
        let (turn_id, turn) = submit_confirmed(&session, &mut store_rx, &mut event_rx, "go").await;
        assert_eq!(
            session.cancel(turn_id).await,
            Ok(ControlReply::Stopping(turn_id))
        );
        assert_eq!(session.record_notice(saved_notice()).await, Ok(2));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(2))
        );
        confirm(&mut store_rx, 2, notice_entry()).await;
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Confirmed(2))
        );
        assert_eq!(turn.end_step(StepEnd::Interrupted).await, Ok(Next::Closed));
        assert_eq!(session.shutdown().await, Ok(()));
    }

    #[tokio::test]
    async fn a_notice_is_refused_with_the_save_fault() {
        let (store, mut store_rx) = controlled_store();
        let (session, mut event_rx) = test_session(store);
        let (turn_id, turn) = submit_confirmed(&session, &mut store_rx, &mut event_rx, "go").await;
        assert_eq!(recorded(&turn, answer("done")).await, Ok(2));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(2))
        );
        let fault = Fault::Save("disk full".into());
        let request = next_append(&mut store_rx).await;
        request.reply.send(Err(fault.clone())).unwrap();
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Failed(fault.clone()))
        );
        assert_eq!(
            session.record_notice(saved_notice()).await,
            Err(fault.clone())
        );
        assert_eq!(session.shutdown().await, Err(fault));
    }

    /// What waits: steering as `+text`, held follow-ups as `(text)`.
    fn waiting(session: &Session) -> Vec<String> {
        let shown = |item: PendingInput| match item.kind {
            PendingKind::Steering => format!("+{}", item.text),
            PendingKind::FollowUp { held: true } => format!("({})", item.text),
            PendingKind::FollowUp { held: false } => item.text,
        };
        session.queue().into_iter().map(shown).collect()
    }

    fn id_of(session: &Session, text: &str) -> QueueId {
        let queue = session.queue();
        queue.iter().find(|item| item.text == text).unwrap().id
    }

    async fn queue_all(session: &Session, texts: &[&str]) {
        for text in texts {
            let queued = session.follow_up((*text).into()).await;
            assert_eq!(queued, Ok(ControlReply::QueuedForLater));
        }
    }

    #[tokio::test]
    async fn queued_messages_are_steered_moved_and_taken_by_id() {
        let (store, _store_rx) = controlled_store();
        let (session, _event_rx) = test_session(store);
        let (turn_id, _, _turn) = session.submit("go".into()).await.unwrap();
        queue_all(&session, &["a", "b", "c", "d"]).await;
        session.steer(turn_id, "now".into()).await.unwrap();
        let id = |text: &str| id_of(&session, text);
        let (a, b, c, d) = (id("a"), id("b"), id("c"), id("d"));

        // In queue order, whatever order the ids come in.
        let steer = QueueChange::Steer { ids: vec![c, b] };
        assert!(session.change_queue(steer.clone()).await.is_ok());
        assert_eq!(waiting(&session), ["+now", "+b", "+c", "a", "d"]);
        assert!(session.change_queue(steer).await.is_ok(), "already there");
        assert_eq!(waiting(&session), ["+now", "+b", "+c", "a", "d"]);

        let first = QueueChange::Move { id: d, to: 0 };
        assert!(session.change_queue(first).await.is_ok());
        assert_eq!(waiting(&session), ["+now", "+b", "+c", "d", "a"]);
        let last = QueueChange::Move { id: d, to: 9 };
        assert!(session.change_queue(last).await.is_ok());
        assert_eq!(waiting(&session), ["+now", "+b", "+c", "a", "d"]);

        let take = QueueChange::Take { ids: vec![d, b] };
        let (texts, turn) = session.change_queue(take).await.unwrap();
        assert_eq!((texts.concat().as_str(), turn.is_none()), ("bd", true));
        assert_eq!(waiting(&session), ["+now", "+c", "a"]);

        // One message that is gone refuses the whole change.
        for change in [
            QueueChange::Take { ids: vec![a, b] },
            QueueChange::Steer { ids: vec![a, b] },
            QueueChange::Send { ids: vec![a, b] },
            QueueChange::Move { id: b, to: 0 },
            QueueChange::Move { id: c, to: 0 },
        ] {
            let refused = session.change_queue(change.clone()).await;
            assert!(matches!(refused, Err(Fault::Invalid(_))), "{change:?}");
        }
        assert_eq!(waiting(&session), ["+now", "+c", "a"]);
        let seen = session.attach().await.unwrap().snapshot;
        assert_eq!(seen.pending_input, session.queue());
        assert_eq!(seen.phase, Phase::Preparing, "the turn was not stopped");
    }

    #[tokio::test]
    async fn sending_queued_messages_stops_the_turn_and_goes_first() {
        let (store, mut store_rx) = controlled_store();
        let (session, mut event_rx) = test_session(store);
        let (turn_id, turn) = submit_confirmed(&session, &mut store_rx, &mut event_rx, "go").await;
        queue_all(&session, &["a", "b"]).await;
        session.steer(turn_id, "now".into()).await.unwrap();
        let ids = vec![id_of(&session, "b"), id_of(&session, "now")];
        let (_, started) = session
            .change_queue(QueueChange::Send { ids })
            .await
            .unwrap();
        assert!(started.is_none(), "the turn has to stop first");
        assert!(turn.cancel_token().is_cancelled());
        assert_eq!(waiting(&session), ["now\n\nb", "a"]);
        assert_eq!(turn.end_step(StepEnd::Interrupted).await, Ok(Next::Closed));
        assert_eq!(waiting(&session), ["now\n\nb", "a"], "nothing is held");
        let next = session.take_next_turn().await.unwrap().unwrap();
        assert_eq!(
            next_append(&mut store_rx).await.record.entry,
            Entry::User("now\n\nb".into())
        );
        assert_ne!(next.turn, turn_id);
        assert_eq!(waiting(&session), ["a"]);
    }

    #[tokio::test]
    async fn sending_while_idle_starts_a_turn_and_ends_a_pause() {
        let (store, mut store_rx) = controlled_store();
        let (session, mut event_rx) = test_session(store);
        let (turn_id, turn) = submit_confirmed(&session, &mut store_rx, &mut event_rx, "go").await;
        queue_all(&session, &["a", "b", "c"]).await;
        session.cancel(turn_id).await.unwrap();
        assert_eq!(turn.end_step(StepEnd::Interrupted).await, Ok(Next::Closed));
        assert_eq!(waiting(&session), ["(a)", "(b)", "(c)"]);
        let idle = QueueChange::Steer {
            ids: vec![id_of(&session, "a")],
        };
        assert!(session.change_queue(idle).await.is_err(), "no turn runs");

        let ids = vec![id_of(&session, "b")];
        let (texts, started) = session
            .change_queue(QueueChange::Send { ids })
            .await
            .unwrap();
        assert!(texts.is_empty() && started.is_some());
        assert_eq!(
            next_append(&mut store_rx).await.record.entry,
            Entry::User("b".into())
        );
        assert_eq!(waiting(&session), ["a", "c"]);
    }

    #[tokio::test]
    async fn unmatched_controls_error() {
        let (store, _store_rx) = controlled_store();
        let (session, _event_rx) = test_session(store);
        assert_eq!(session.steer(99, "x".into()).await, Err(Fault::StaleTurn));
        assert_eq!(session.cancel(99).await, Err(Fault::StaleTurn));
        assert_eq!(session.shutdown().await, Ok(()));
    }

    #[tokio::test]
    async fn backend_persisted_followup_hands_off_next_turn() {
        let (append_tx, mut store_rx) = mpsc::unbounded_channel();
        let backend = Arc::new(FakeBackend {
            records: Arc::new(Mutex::new(Vec::new())),
            reads: Arc::new(Mutex::new(Vec::new())),
            append_tx,
            read_gate: None,
        });
        let opened = backend.open("s1").await.unwrap();
        let (event_tx, mut event_rx) = mpsc::unbounded_channel();
        let observe: Observe = Arc::new(move |turn, event| {
            let _ = event_tx.send((turn, event));
        });
        let session = start_backend(backend.clone(), "s1", opened, observe, None);
        let (turn_id, turn) =
            submit_confirmed(&session, &mut store_rx, &mut event_rx, "persist me").await;
        assert_eq!(
            session.follow_up("next persisted".into()).await,
            Ok(ControlReply::QueuedForLater)
        );
        assert_eq!(recorded(&turn, answer("done")).await, Ok(2));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(2))
        );
        let request = next_append(&mut store_rx).await;
        let mut end = Box::pin(turn.end_step(StepEnd::Answer));
        tokio::select! {
            biased;
            _ = &mut end => panic!("end step completed before save confirmation"),
            _ = turn.check_active() => {}
        }
        request.reply.send(Ok(2)).unwrap();
        assert_eq!(end.await, Ok(Next::Closed));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Confirmed(2))
        );
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Completed(2))
        );
        assert_eq!(next_event(&mut event_rx).await, (2, Event::Accepted(3)));
        let request = next_append(&mut store_rx).await;
        assert_eq!(request.record.entry, Entry::User("next persisted".into()));
        request.reply.send(Ok(3)).unwrap();
        assert_eq!(next_event(&mut event_rx).await, (2, Event::Confirmed(3)));
        // The follow-up entry is persisted in the backend by handoff.
        {
            let records = backend.records.lock().unwrap();
            assert_eq!(records.len(), 3);
            assert_eq!(records[2].entry, Entry::User("next persisted".into()));
        }
        let pending = session
            .take_next_turn()
            .await
            .unwrap()
            .expect("next turn ready");
        assert_eq!((pending.turn, pending.through), (2, 3));
        record_confirmed(
            &pending.handle,
            &mut store_rx,
            &mut event_rx,
            2,
            answer("persisted done"),
            4,
        )
        .await;
        assert_eq!(
            pending.handle.end_step(StepEnd::Answer).await,
            Ok(Next::Closed)
        );
        assert_eq!(next_event(&mut event_rx).await, (2, Event::Completed(4)));
        assert_eq!(session.shutdown().await, Ok(()));
    }

    #[tokio::test]
    async fn idle_external_append_uses_turn_zero_on_live_stream() {
        let (store, mut store_rx) = controlled_store();
        let (session, mut event_rx) = test_session(store);
        let (turn_id, turn) =
            submit_confirmed(&session, &mut store_rx, &mut event_rx, "first").await;
        record_confirmed(
            &turn,
            &mut store_rx,
            &mut event_rx,
            turn_id,
            answer("done"),
            2,
        )
        .await;
        assert_eq!(turn.end_step(StepEnd::Answer).await, Ok(Next::Closed));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Completed(2))
        );

        let mut attached = session.attach().await.unwrap();
        assert_eq!(attached.snapshot.turn, None);
        assert_eq!(attached.snapshot.phase, Phase::Idle);

        let pos = session
            .append_entry(Entry::User("manual compaction note".into()))
            .await
            .unwrap();
        assert_eq!(pos, 3);
        // Reliable observe stream keeps the last turn id.
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(3))
        );
        // Live stream uses the turn 0 sentinel for idle appends.
        match next_live(&mut attached.receiver).await {
            LiveEvent::Accepted { turn, record } => {
                assert_eq!(turn, 0);
                assert_eq!(record.pos, 3);
                assert!(matches!(record.entry, Entry::User(_)));
            }
            other => panic!("expected idle Accepted, got {other:?}"),
        }
        let request = next_append(&mut store_rx).await;
        assert_eq!(request.record.pos, 3);
        request.reply.send(Ok(3)).unwrap();
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Confirmed(3))
        );
        match next_live(&mut attached.receiver).await {
            LiveEvent::Confirmed { turn, through } => {
                assert_eq!(turn, 0);
                assert_eq!(through, 3);
            }
            other => panic!("expected idle Confirmed, got {other:?}"),
        }
        assert_eq!(session.shutdown().await, Ok(()));
    }

    #[tokio::test]
    async fn idle_save_failure_broadcasts_failed_turn_zero_and_rejects_attach() {
        let (store, mut store_rx) = controlled_store();
        let (session, mut event_rx) = test_session(store);
        let (turn_id, turn) =
            submit_confirmed(&session, &mut store_rx, &mut event_rx, "first").await;
        record_confirmed(
            &turn,
            &mut store_rx,
            &mut event_rx,
            turn_id,
            answer("done"),
            2,
        )
        .await;
        assert_eq!(turn.end_step(StepEnd::Answer).await, Ok(Next::Closed));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Completed(2))
        );

        let mut attached = session.attach().await.unwrap();
        let pos = session
            .append_entry(Entry::User("manual note".into()))
            .await
            .unwrap();
        assert_eq!(pos, 3);
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(3))
        );
        match next_live(&mut attached.receiver).await {
            LiveEvent::Accepted { turn, .. } => assert_eq!(turn, 0),
            other => panic!("expected idle Accepted, got {other:?}"),
        }
        let request = next_append(&mut store_rx).await;
        let fault = Fault::Save("disk full".into());
        request.reply.send(Err(fault.clone())).unwrap();
        // Idle save failure: exactly one live Failed under turn 0,
        // and no observe Failed against the finished turn.
        match next_live(&mut attached.receiver).await {
            LiveEvent::Failed {
                turn, fault: got, ..
            } => {
                assert_eq!(turn, 0);
                assert_eq!(got, fault);
            }
            other => panic!("expected idle Failed, got {other:?}"),
        }
        assert!(matches!(
            event_rx.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        // Attach after the fatal save is rejected with the fault.
        assert_eq!(session.attach().await.err(), Some(fault.clone()));
        assert_eq!(
            session
                .append_entry(Entry::User("late note".into()))
                .await
                .err(),
            Some(fault.clone())
        );
        assert_eq!(session.shutdown().await, Err(fault));
    }

    #[tokio::test]
    async fn dropping_last_owner_on_failed_save_delivers_failed_before_close() {
        let (store, mut store_rx) = controlled_store();
        let (session, mut event_rx) = test_session(store);
        let (turn_id, turn) =
            submit_confirmed(&session, &mut store_rx, &mut event_rx, "first").await;
        let mut attached = session.attach().await.unwrap();
        assert_eq!(recorded(&turn, answer("unsaveable")).await, Ok(2));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(2))
        );
        // The writer is now blocked inside the store append for
        // pos 2: still running, outcome unknown.
        let request = next_append(&mut store_rx).await;
        assert_eq!(request.record.pos, 2);
        // Drop the last owners (session + turn handle) while the
        // writer is still running, as a caller that observed the
        // failure on the watch channel would.
        drop(turn);
        drop(session);
        let fault = Fault::Save("disk full".into());
        request.reply.send(Err(fault.clone())).unwrap();
        // The failure is broadcast reliably before the receiver
        // closes, even though every command sender is gone.
        match next_live(&mut attached.receiver).await {
            LiveEvent::Accepted { turn, record } => {
                assert_eq!(turn, turn_id);
                assert_eq!(record.pos, 2);
            }
            other => panic!("expected Accepted for pos 2, got {other:?}"),
        }
        match next_live(&mut attached.receiver).await {
            LiveEvent::Failed {
                turn, fault: got, ..
            } => {
                assert_eq!(turn, turn_id);
                assert_eq!(got, fault);
            }
            other => panic!("expected Failed after owner drop, got {other:?}"),
        }
        assert_eq!(
            tokio::time::timeout(WAIT, attached.receiver.recv()).await,
            Ok(None)
        );
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Failed(fault))
        );
    }

    #[tokio::test]
    async fn shutdown_with_save_failing_in_running_writer_delivers_failed() {
        let (store, mut store_rx) = controlled_store();
        let (session, mut event_rx) = test_session(store);
        let (turn_id, turn) =
            submit_confirmed(&session, &mut store_rx, &mut event_rx, "first").await;
        let mut attached = session.attach().await.unwrap();
        assert_eq!(recorded(&turn, answer("unsaveable")).await, Ok(2));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(2))
        );
        let request = next_append(&mut store_rx).await;
        assert_eq!(request.record.pos, 2);
        // Shut down while the writer is blocked in the pos 2
        // append; the failure lands afterwards.
        let shutdown = tokio::spawn(async move { session.shutdown().await });
        let fault = Fault::Save("disk full".into());
        request.reply.send(Err(fault.clone())).unwrap();
        match next_live(&mut attached.receiver).await {
            LiveEvent::Accepted { turn, record } => {
                assert_eq!(turn, turn_id);
                assert_eq!(record.pos, 2);
            }
            other => panic!("expected Accepted for pos 2, got {other:?}"),
        }
        match next_live(&mut attached.receiver).await {
            LiveEvent::Failed {
                turn, fault: got, ..
            } => {
                assert_eq!(turn, turn_id);
                assert_eq!(got, fault);
            }
            other => panic!("expected Failed during shutdown, got {other:?}"),
        }
        let joined = tokio::time::timeout(WAIT, shutdown)
            .await
            .expect("shutdown timed out")
            .expect("shutdown task panicked");
        assert_eq!(joined, Err(fault));
        drop(turn);
    }
}
