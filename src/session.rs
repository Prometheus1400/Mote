use std::sync::{Arc, Mutex};

use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::{JoinError, JoinHandle};

use crate::contracts::{
    ActiveTurn, Entry, Event, Fault, HistoryView, Next, Observe, Pending, Pos, Preview, Record,
    ResultOf, StepEnd, Store, TurnId,
};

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
}

pub fn start(store: Arc<dyn Store>, observe: Observe) -> Session {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (writer_tx, writer_rx) = mpsc::unbounded_channel::<Record>();
    let (report_tx, report_rx) = mpsc::unbounded_channel::<Report>();
    let (save_tx, save_rx) = watch::channel(None);
    let records = Arc::new(Mutex::new(Vec::new()));

    let state = InboxState::new(Arc::clone(&records), observe);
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
    records: Arc<Mutex<Vec<Record>>>,
}

impl ActiveTurn for TurnHandle {
    fn view(&self, through: Pos) -> Arc<dyn HistoryView> {
        let accepted = self
            .records
            .lock()
            .expect("accepted records lock poisoned")
            .len() as u64;
        Arc::new(BoundView {
            records: Arc::clone(&self.records),
            through: through.min(accepted),
        })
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

struct BoundView {
    records: Arc<Mutex<Vec<Record>>>,
    through: Pos,
}

impl HistoryView for BoundView {
    fn read(&self, first: Pos, last: Pos) -> Pending<'_, ResultOf<Vec<Record>>> {
        Box::pin(async move {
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
            let end = usize::try_from(last).map_err(|_| {
                Fault::Read(format!(
                    "history range {first}..={last} exceeds addressable history"
                ))
            })?;
            let from = usize::try_from(first - 1).map_err(|_| {
                Fault::Read(format!(
                    "history range {first}..={last} exceeds addressable history"
                ))
            })?;
            let records = self
                .records
                .lock()
                .map_err(|_| Fault::Read("history view poisoned".into()))?;
            if records.len() < end {
                return Err(Fault::Read(format!(
                    "history range {first}..={last} exceeds accepted history {}",
                    records.len()
                )));
            }
            Ok(records[from..end].to_vec())
        })
    }
}

struct InboxState {
    records: Arc<Mutex<Vec<Record>>>,
    observe: Observe,
    next_pos: Pos,
    next_turn_id: TurnId,
    last_turn_id: TurnId,
    active: Option<TurnId>,
    held: Option<HeldEnd>,
    confirmed_through: Pos,
    save_fault: Option<Fault>,
}

impl InboxState {
    fn new(records: Arc<Mutex<Vec<Record>>>, observe: Observe) -> InboxState {
        InboxState {
            records,
            observe,
            next_pos: 1,
            next_turn_id: 1,
            last_turn_id: 0,
            active: None,
            held: None,
            confirmed_through: 0,
            save_fault: None,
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
        self.records
            .lock()
            .expect("accepted records lock poisoned")
            .push(record.clone());
        if writer_tx.send(record).is_err() {
            self.records
                .lock()
                .expect("accepted records lock poisoned")
                .pop();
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
        (self.observe)(turn, Event::Completed(through));
        let _ = reply.send(Ok(Next::Closed));
    }

    fn finish_failed(&mut self, fault: Fault, reply: oneshot::Sender<ResultOf<Next>>) {
        let Some(turn) = self.active.take() else {
            let _ = reply.send(Err(Fault::StaleTurn));
            return;
        };
        self.last_turn_id = turn;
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
                        match state.accept(id, Entry::User(text), &writer_tx) {
                            Ok(pos) => {
                                let handle = Arc::new(TurnHandle {
                                    turn: id,
                                    tx: turn_tx,
                                    records: Arc::clone(&state.records),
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
