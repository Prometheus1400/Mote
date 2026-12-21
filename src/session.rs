use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::{JoinError, JoinHandle};

use crate::contracts::FEEDBACK_KIND;
use crate::contracts::{
    ActiveTurn, Entry, Event, ExtensionEntry, Fault, HistoryView, JsonValue, Next, Observe,
    OpenedSession, Outcome, Page, Pending, Pos, Preview, Record, ResultOf, SessionBackend,
    SessionId, Status, StepEnd, Store, TurnId,
};
use crate::store::BackendWriter;

type Submitted = (TurnId, Pos, Arc<dyn ActiveTurn>);

enum Command {
    Submit {
        text: String,
        reply: oneshot::Sender<ResultOf<Submitted>>,
        turn_tx: mpsc::UnboundedSender<Command>,
    },
    Record {
        turn: TurnId,
        entry: Entry,
        reply: oneshot::Sender<ResultOf<Pos>>,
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
    },
    ExternalAppend {
        entry: Entry,
        reply: oneshot::Sender<ResultOf<Pos>>,
    },
    Shutdown {
        reply: oneshot::Sender<()>,
    },
}

enum Report {
    Confirmed(Pos),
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
}

impl HeldEnd {
    fn through(&self) -> Pos {
        match self {
            HeldEnd::Answer { through, .. } | HeldEnd::Failed { through, .. } => *through,
        }
    }

    fn reply(self) -> oneshot::Sender<ResultOf<Next>> {
        match self {
            HeldEnd::Answer { reply, .. } | HeldEnd::Failed { reply, .. } => reply,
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
}

/// In-memory session: accepted entries stay in the local window and reads
/// are served entirely from it (the [`Store`] here is append-only).
pub fn start(store: Arc<dyn Store>, observe: Observe) -> Session {
    start_inner(
        store,
        observe,
        AcceptedHistory::new(1),
        0,
        false,
        None,
        None,
    )
}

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
) -> Session {
    let session_id: SessionId = id.into();
    let confirmed = opened.descriptor.confirmed;
    let store: Arc<dyn Store> = Arc::new(BackendWriter::new(Arc::clone(&backend)));
    start_inner(
        store,
        observe,
        AcceptedHistory::new(confirmed + 1),
        confirmed,
        true,
        Some(backend),
        Some(session_id),
    )
}

#[allow(clippy::too_many_arguments)]
fn start_inner(
    store: Arc<dyn Store>,
    observe: Observe,
    history_init: AcceptedHistory,
    start_confirmed: Pos,
    release_on_ack: bool,
    backend: Option<Arc<dyn SessionBackend>>,
    session_id: Option<SessionId>,
) -> Session {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (writer_tx, writer_rx) = mpsc::unbounded_channel::<Record>();
    let (report_tx, report_rx) = mpsc::unbounded_channel::<Report>();
    let (save_tx, save_rx) = watch::channel(None);
    let (confirmed_tx, confirmed_rx) = watch::channel(start_confirmed);
    let history = Arc::new(Mutex::new(history_init));

    let confirmed = Arc::new(AtomicU64::new(start_confirmed));
    let active = Arc::new(AtomicBool::new(false));
    let state = InboxState::new(
        Arc::clone(&history),
        Arc::clone(&confirmed),
        observe,
        start_confirmed,
        release_on_ack,
        backend.clone(),
        session_id.clone(),
        Arc::clone(&active),
        confirmed_tx,
    );
    let inbox = tokio::spawn(inbox_task(
        state,
        cmd_rx,
        writer_tx,
        report_rx,
        save_rx.clone(),
    ));
    let writer = tokio::spawn(writer_task(store, writer_rx, report_tx, save_tx));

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
    }
}

impl Session {
    pub async fn submit(&self, text: String) -> ResultOf<(TurnId, Pos, Arc<dyn ActiveTurn>)> {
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

    /// A view bounded by the current accepted maximum, which grows as
    /// entries are accepted. For trusted callback paths (tool checks,
    /// listeners) that must see in-turn entries; ordinary preparation
    /// uses fixed [`Session::view`] bounds instead.
    pub fn live_view(&self) -> Arc<dyn HistoryView> {
        bound_view(
            Arc::clone(&self.history),
            Arc::clone(&self.confirmed),
            self.backend.clone(),
            self.session_id.clone(),
            Pos::MAX,
        )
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
        let mut resolved: std::collections::HashSet<String> = std::collections::HashSet::new();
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
                        resolved.insert(outcome.id.clone());
                    }
                    Entry::Assistant(reply) if !reply.calls.is_empty() => {
                        missing = reply
                            .calls
                            .iter()
                            .filter(|call| !resolved.contains(&call.id))
                            .cloned()
                            .collect();
                        break 'scan;
                    }
                    Entry::Assistant(_) | Entry::User(_) => break 'scan,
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
        let mut confirmed_rx = self.confirmed_rx.clone();
        let mut save_rx = self.save_rx.clone();
        loop {
            if *confirmed_rx.borrow() >= pos && self.confirmed_through() >= pos {
                return Ok(());
            }
            if let Some(fault) = save_rx.borrow().clone() {
                return Err(fault);
            }
            let mut confirmed_changed = Box::pin(confirmed_rx.changed());
            let mut save_changed = Box::pin(save_rx.changed());
            tokio::select! {
                changed = &mut confirmed_changed => {
                    if changed.is_err() && self.confirmed_through() < pos {
                        return Err(Fault::Save("session writer stopped".into()));
                    }
                }
                _ = &mut save_changed => {}
            }
        }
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
        let current = self.save_rx.borrow().clone();
        current.unwrap_or(Fault::StaleTurn)
    }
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
    backend: Option<Arc<dyn SessionBackend>>,
    session_id: Option<SessionId>,
}

impl ActiveTurn for TurnHandle {
    fn view(&self, through: Pos) -> Arc<dyn HistoryView> {
        bound_view(
            Arc::clone(&self.history),
            Arc::clone(&self.confirmed),
            self.backend.clone(),
            self.session_id.clone(),
            through,
        )
    }

    fn record(&self, entry: Entry) -> Pending<'_, ResultOf<Pos>> {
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

    fn retrying(&self) {
        let _ = self.tx.send(Command::Retrying { turn: self.turn });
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
                let mut end = self.through.min(window_first.saturating_sub(1));
                while end >= 1 {
                    let start = end.saturating_sub(63).max(1);
                    let page = backend.read(id, start, end).await.map_err(|err| {
                        Fault::Read(format!("backend read {start}..={end} failed: {err:?}"))
                    })?;
                    if let Some(record) = page.records.iter().rev().find(|r| matches(r)) {
                        return Ok(Some(record.clone()));
                    }
                    if start == 1 {
                        break;
                    }
                    end = start - 1;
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
    next_pos: Pos,
    next_turn_id: TurnId,
    last_turn_id: TurnId,
    active: Option<TurnId>,
    held: Option<HeldEnd>,
    confirmed_through: Pos,
    save_fault: Option<Fault>,
    active_flag: Arc<AtomicBool>,
    confirmed_tx: watch::Sender<Pos>,
}

impl InboxState {
    fn new(
        history: Arc<Mutex<AcceptedHistory>>,
        confirmed: Arc<AtomicU64>,
        observe: Observe,
        start_confirmed: Pos,
        release_on_ack: bool,
        backend: Option<Arc<dyn SessionBackend>>,
        session_id: Option<SessionId>,
        active_flag: Arc<AtomicBool>,
        confirmed_tx: watch::Sender<Pos>,
    ) -> InboxState {
        InboxState {
            history,
            confirmed,
            backend,
            session_id,
            release_on_ack,
            observe,
            next_pos: start_confirmed + 1,
            next_turn_id: 1,
            last_turn_id: 0,
            active: None,
            held: None,
            confirmed_through: start_confirmed,
            save_fault: None,
            active_flag,
            confirmed_tx,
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

    fn sync_active_flag(&self) {
        self.active_flag.store(
            self.active.is_some() || self.held.is_some(),
            Ordering::SeqCst,
        );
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
        if let Some(held) = self.held.take() {
            let _ = held.reply().send(Err(fault.clone()));
        }
        let turn = self.active_turn_id();
        if turn != 0 {
            (self.observe)(turn, Event::Failed(fault));
        }
    }

    fn accept(
        &mut self,
        turn: TurnId,
        entry: Entry,
        writer_tx: &mpsc::UnboundedSender<Record>,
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
        if writer_tx.send(record).is_err() {
            self.history
                .lock()
                .expect("accepted records lock poisoned")
                .pop_last();
            let fault = Fault::Save("session writer is unavailable".into());
            self.handle_save_fault(fault.clone());
            return Err(fault);
        }
        self.next_pos += 1;
        (self.observe)(turn, Event::Accepted(pos));
        Ok(pos)
    }

    fn resolve_held(&mut self) {
        let Some(through) = self.held.as_ref().map(HeldEnd::through) else {
            return;
        };
        if self.confirmed_through < through {
            return;
        }
        let held = self.held.take().expect("held end present");
        match held {
            HeldEnd::Answer { through, reply } => self.finish_answer(through, reply),
            HeldEnd::Failed { fault, reply, .. } => self.finish_failed(fault, reply),
        }
    }

    fn finish_answer(&mut self, through: Pos, reply: oneshot::Sender<ResultOf<Next>>) {
        let Some(turn) = self.active.take() else {
            let _ = reply.send(Err(Fault::StaleTurn));
            return;
        };
        self.last_turn_id = turn;
        self.sync_active_flag();
        (self.observe)(turn, Event::Completed(through));
        let _ = reply.send(Ok(Next::Closed));
    }

    fn finish_failed(&mut self, fault: Fault, reply: oneshot::Sender<ResultOf<Next>>) {
        let Some(turn) = self.active.take() else {
            let _ = reply.send(Err(Fault::StaleTurn));
            return;
        };
        self.last_turn_id = turn;
        self.sync_active_flag();
        (self.observe)(turn, Event::Failed(fault.clone()));
        let _ = reply.send(Err(fault));
    }
}

async fn inbox_task(
    mut state: InboxState,
    mut cmd_rx: mpsc::UnboundedReceiver<Command>,
    writer_tx: mpsc::UnboundedSender<Record>,
    mut report_rx: mpsc::UnboundedReceiver<Report>,
    save_rx: watch::Receiver<Option<Fault>>,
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
                        let id = state.next_turn_id;
                        state.next_turn_id += 1;
                        state.last_turn_id = id;
                        state.active = Some(id);
                        state.sync_active_flag();
                        match state.accept(id, Entry::User(text), &writer_tx) {
                            Ok(pos) => {
                                let handle = Arc::new(TurnHandle {
                                    turn: id,
                                    tx: turn_tx,
                                    history: Arc::clone(&state.history),
                                    confirmed: Arc::clone(&state.confirmed),
                                    backend: state.backend.clone(),
                                    session_id: state.session_id.clone(),
                                });
                                let _ = reply.send(Ok((id, pos, handle as Arc<dyn ActiveTurn>)));
                            }
                            Err(fault) => {
                                state.active = None;
                                let _ = reply.send(Err(fault));
                            }
                        }
                    }
                    Command::Record { turn, entry, reply } => {
                        let result = if let Some(fault) = state.save_fault.clone() {
                            Err(fault)
                        } else if !state.is_active(turn) {
                            Err(Fault::StaleTurn)
                        } else if state.held.is_some() {
                            Err(Fault::Busy)
                        } else {
                            state.accept(turn, entry, &writer_tx)
                        };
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
                        match reason {
                            StepEnd::Tools => {
                                let through = state.accepted_max();
                                let _ = reply.send(Ok(Next::Continue(through)));
                            }
                            StepEnd::Answer => {
                                let through = state.accepted_max();
                                if state.confirmed_through >= through {
                                    state.finish_answer(through, reply);
                                } else {
                                    state.held = Some(HeldEnd::Answer { through, reply });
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
                                    match state.accept(turn, entry, &writer_tx) {
                                        Ok(_) => result = Ok(Next::Continue(state.accepted_max())),
                                        Err(fault) => {
                                            result = Err(fault);
                                            break;
                                        }
                                    }
                                }
                                match result {
                                    Ok(next) => {
                                        let _ = reply.send(Ok(next));
                                    }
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
                        (state.observe)(turn, Event::Preview(preview));
                    }
                    Command::Retrying { turn } => {
                        if state.save_fault.is_some()
                            || state.held.is_some()
                            || !state.is_active(turn)
                        {
                            continue;
                        }
                        (state.observe)(turn, Event::Retrying);
                    }
                    Command::ExternalAppend { entry, reply } => {
                        let result = if let Some(fault) = state.save_fault.clone() {
                            Err(fault)
                        } else if state.active.is_some() || state.held.is_some() {
                            Err(Fault::Busy)
                        } else {
                            let turn = state.active_turn_id();
                            state.accept(turn, entry, &writer_tx)
                        };
                        let _ = reply.send(result);
                    }
                    Command::Shutdown { reply } => {
                        if state.save_fault.is_none()
                            && let Some(held) = state.held.take()
                        {
                            let _ = held.reply().send(Err(Fault::StaleTurn));
                        }
                        drop(writer_tx);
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
                    Report::Confirmed(ack) => {
                        if state.save_fault.is_some() {
                            continue;
                        }
                        if ack > state.confirmed_through {
                            state.confirmed_through = ack;
                            state.confirmed.store(ack, Ordering::SeqCst);
                            let _ = state.confirmed_tx.send(ack);
                            if state.release_on_ack {
                                state
                                    .history
                                    .lock()
                                    .expect("accepted records lock poisoned")
                                    .drop_through(ack);
                            }
                            let turn = state.active_turn_id();
                            (state.observe)(turn, Event::Confirmed(ack));
                            state.resolve_held();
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

async fn writer_task(
    store: Arc<dyn Store>,
    mut rx: mpsc::UnboundedReceiver<Record>,
    report_tx: mpsc::UnboundedSender<Report>,
    save_tx: watch::Sender<Option<Fault>>,
) -> ResultOf<()> {
    while let Some(record) = rx.recv().await {
        let expected = record.pos;
        let result = match store.append(record).await {
            Ok(confirmed) if confirmed == expected => Ok(confirmed),
            Ok(confirmed) => Err(Fault::Save(format!(
                "store acknowledged position {confirmed} for record {expected}"
            ))),
            Err(Fault::Save(message)) => Err(Fault::Save(message)),
            Err(other) => Err(Fault::Save(format!("store append failed: {other:?}"))),
        };
        match result {
            Ok(confirmed) => {
                let _ = report_tx.send(Report::Confirmed(confirmed));
            }
            Err(fault) => {
                save_tx.send_replace(Some(fault.clone()));
                let _ = report_tx.send(Report::Failed(fault.clone()));
                return Err(fault);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    use crate::contracts::{Call, Outcome, Reply, Status, Stop};

    const WAIT: Duration = Duration::from_secs(5);

    type TurnEvent = (TurnId, Event);

    struct AppendRequest {
        record: Record,
        reply: oneshot::Sender<ResultOf<Pos>>,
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

    fn controlled_store() -> (Arc<dyn Store>, mpsc::UnboundedReceiver<AppendRequest>) {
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

    async fn next_append(rx: &mut mpsc::UnboundedReceiver<AppendRequest>) -> AppendRequest {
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
        assert_eq!(turn.record(entry.clone()).await, Ok(pos));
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
        assert_eq!(turn.record(entry5.clone()).await, Ok(5));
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
            text: "Changed recieve to receive.".into(),
            calls: Vec::new(),
        });
        assert_eq!(turn.record(entry6.clone()).await, Ok(6));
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
        turn.retrying();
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
        assert_eq!(future_view.read(1, 1).await.unwrap().len(), 1);
        assert!(matches!(future_view.read(1, 2).await, Err(Fault::Read(_))));
        assert_eq!(turn.view(2).read(2, 2).await.unwrap()[0].pos, 2);

        turn.progress(Preview::Text("live".into()));
        assert_eq!(turn.check_active().await, Ok(()));
        assert_eq!(
            next_event(&mut event_rx).await,
            (1, Event::Preview(Preview::Text("live".into())))
        );
        turn.retrying();
        assert_eq!(turn.check_active().await, Ok(()));
        assert_eq!(next_event(&mut event_rx).await, (1, Event::Retrying));

        assert_eq!(turn.end_step(StepEnd::Answer).await, Ok(Next::Closed));
        assert_eq!(next_event(&mut event_rx).await, (1, Event::Completed(2)));

        assert_eq!(turn.check_active().await, Err(Fault::StaleTurn));
        assert_eq!(
            turn.record(Entry::User("late".into())).await,
            Err(Fault::StaleTurn)
        );
        assert_eq!(turn.end_step(StepEnd::Tools).await, Err(Fault::StaleTurn));
        turn.progress(Preview::Text("late".into()));
        turn.retrying();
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
        assert_eq!(turn.record(entry2.clone()).await, Ok(2));
        assert_eq!(next_event(&mut event_rx).await, (1, Event::Accepted(2)));
        let held_request = next_append(&mut store_rx).await;
        assert_eq!(
            held_request.record,
            Record {
                pos: 2,
                entry: entry2
            }
        );

        let fault = Fault::Model(Stop::Failed);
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
        assert_eq!(turn.record(entry2.clone()).await, Ok(2));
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
        turn.retrying();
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

    #[tokio::test]
    async fn invalid_acknowledgement_does_not_complete_unsaved_answer() {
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

        let entry2 = assistant_call("r1", "read");
        assert_eq!(turn.record(entry2.clone()).await, Ok(2));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(2))
        );
        let held_request = next_append(&mut store_rx).await;
        assert_eq!(
            held_request.record,
            Record {
                pos: 2,
                entry: entry2
            }
        );

        let answer = Entry::Assistant(Reply {
            text: "done".into(),
            calls: Vec::new(),
        });
        assert_eq!(turn.record(answer.clone()).await, Ok(3));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(3))
        );

        let mut end_fut = turn.end_step(StepEnd::Answer);
        tokio::select! {
            biased;
            res = &mut end_fut => panic!("answer closed before confirmation: {res:?}"),
            res = turn.check_active() => assert_eq!(res, Ok(())),
        }
        assert!(matches!(
            event_rx.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));

        // Position 3 is accepted but not yet written; acknowledging it here
        // must not confirm entry 2 or complete the held answer.
        held_request.reply.send(Ok(3)).unwrap();

        let fault = Fault::Save("store acknowledged position 3 for record 2".into());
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

    #[tokio::test]
    async fn stale_acknowledgement_fails_save() {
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

        let entry2 = assistant_call("r1", "read");
        assert_eq!(turn.record(entry2.clone()).await, Ok(2));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Accepted(2))
        );
        let held_request = next_append(&mut store_rx).await;

        let mut end_fut = turn.end_step(StepEnd::Answer);
        tokio::select! {
            biased;
            res = &mut end_fut => panic!("answer closed before confirmation: {res:?}"),
            res = turn.check_active() => assert_eq!(res, Ok(())),
        }

        held_request.reply.send(Ok(1)).unwrap();

        let fault = Fault::Save("store acknowledged position 1 for record 2".into());
        let end = tokio::time::timeout(WAIT, &mut end_fut)
            .await
            .expect("held answer timed out");
        assert_eq!(end, Err(fault.clone()));
        assert_eq!(
            next_event(&mut event_rx).await,
            (turn_id, Event::Failed(fault.clone()))
        );
        assert_eq!(
            tokio::time::timeout(WAIT, session.shutdown())
                .await
                .expect("shutdown timed out"),
            Err(fault)
        );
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
        turn.retrying();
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
        assert_eq!(next_event(&mut event_rx).await, (turn_id, Event::Retrying));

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

    struct FakeBackend {
        records: Arc<Mutex<Vec<Record>>>,
        reads: Arc<Mutex<Vec<(Pos, Pos)>>>,
        append_tx: mpsc::UnboundedSender<AppendRequest>,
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
            let records = self
                .records
                .lock()
                .unwrap()
                .iter()
                .filter(|record| record.pos >= first && record.pos <= last)
                .cloned()
                .collect();
            Box::pin(async move {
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
                    text: "earlier".into(),
                    calls: Vec::new(),
                }),
            },
        ];
        let backend = Arc::new(FakeBackend {
            records: Arc::new(Mutex::new(persisted)),
            reads: reads.clone(),
            append_tx,
        });
        let opened = backend.open("s1").await.unwrap();
        assert_eq!(opened.descriptor.confirmed, 2);

        let (event_tx, mut event_rx) = mpsc::unbounded_channel();
        let observe: Observe = Arc::new(move |turn, event| {
            let _ = event_tx.send((turn, event));
        });
        let session = start_backend(backend.clone(), "s1", opened, observe);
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
        assert_eq!(turn.record(summary).await, Ok(4));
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
}
