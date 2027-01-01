use std::{
    collections::{HashMap, VecDeque},
    sync::Mutex,
};

use mote::contracts::{Fault, Pending, Pos, Record, ResultOf, Store};
use tokio::sync::{oneshot, watch};

enum Decision {
    Ack,
    Fail(String),
}

struct StoreState {
    expected: VecDeque<Record>,
    actual: Vec<Record>,
    pending: HashMap<Pos, oneshot::Sender<Decision>>,
    violation: Option<String>,
}

/// An ordered in-memory [`Store`] whose saves wait for explicit test control.
///
/// Each [`Store::append`] captures the record, compares it with the next
/// expected record, then waits until the test calls [`ControlledStore::ack`] or
/// [`ControlledStore::fail`] for that position. Use [`ControlledStore::received`]
/// or [`ControlledStore::received_pos`] to inspect the captured record first.
pub struct ControlledStore {
    state: Mutex<StoreState>,
    changed: watch::Sender<u64>,
}

impl ControlledStore {
    pub fn new(expected: Vec<Record>) -> Self {
        let (changed, _) = watch::channel(0);
        Self {
            state: Mutex::new(StoreState {
                expected: expected.into(),
                actual: Vec::new(),
                pending: HashMap::new(),
                violation: None,
            }),
            changed,
        }
    }

    /// Records passed to `append`, in arrival order, including rejected ones.
    pub fn records(&self) -> Vec<Record> {
        self.state.lock().unwrap().actual.clone()
    }

    /// Wait until at least `count` records have arrived.
    pub async fn received(&self, count: usize) {
        let mut rx = self.changed.subscribe();
        loop {
            if self.state.lock().unwrap().actual.len() >= count {
                return;
            }
            if rx.changed().await.is_err() {
                return;
            }
        }
    }

    /// Wait for the arrival of the record at `pos` and return it.
    pub async fn received_pos(&self, pos: Pos) -> Record {
        let mut rx = self.changed.subscribe();
        loop {
            let found = self
                .state
                .lock()
                .unwrap()
                .actual
                .iter()
                .find(|record| record.pos == pos)
                .cloned();
            if let Some(record) = found {
                return record;
            }
            if rx.changed().await.is_err() {
                panic!("store closed while waiting for position {pos}");
            }
        }
    }

    /// Acknowledge the pending save at `pos` with success.
    pub fn ack(&self, pos: Pos) {
        self.decide(pos, Decision::Ack);
    }

    /// Fail the pending save at `pos` with [`Fault::Save`].
    pub fn fail(&self, pos: Pos, message: impl Into<String>) {
        self.decide(pos, Decision::Fail(message.into()));
    }

    /// Fail on violations, unconsumed expected records, or unacknowledged saves.
    pub fn check(&self) -> Result<(), String> {
        let state = self.state.lock().unwrap();
        if let Some(violation) = &state.violation {
            return Err(violation.clone());
        }
        if !state.expected.is_empty() {
            return Err(format!(
                "{} expected record(s) never saved: {:?}",
                state.expected.len(),
                state.expected
            ));
        }
        if !state.pending.is_empty() {
            let mut positions: Vec<Pos> = state.pending.keys().copied().collect();
            positions.sort_unstable();
            return Err(format!(
                "save acknowledgement still pending for positions {positions:?}"
            ));
        }
        Ok(())
    }

    fn decide(&self, pos: Pos, decision: Decision) {
        let sender = self.state.lock().unwrap().pending.remove(&pos);
        match sender {
            Some(sender) => {
                let _ = sender.send(decision);
            }
            None => panic!("no pending save for position {pos}"),
        }
    }

    fn bump(&self) {
        let next = *self.changed.borrow() + 1;
        let _ = self.changed.send_replace(next);
    }
}

impl Store for ControlledStore {
    fn append(&self, record: Record) -> Pending<'_, ResultOf<Pos>> {
        Box::pin(async move {
            let (sender, receiver) = oneshot::channel();
            let pos = record.pos;
            {
                let mut state = self.state.lock().unwrap();
                state.actual.push(record.clone());
                if state.expected.is_empty() {
                    let message = format!("extra unexpected record: {record:?}");
                    record_violation(&mut state.violation, message.clone());
                    drop(state);
                    self.bump();
                    return Err(Fault::Save(message));
                }
                let mismatch = {
                    let expected = state.expected.front().unwrap();
                    if *expected != record {
                        Some(format!(
                            "record mismatch:\nexpected: {expected:?}\nactual:   {record:?}"
                        ))
                    } else {
                        None
                    }
                };
                if let Some(message) = mismatch {
                    record_violation(&mut state.violation, message.clone());
                    drop(state);
                    self.bump();
                    return Err(Fault::Save(message));
                }
                state.expected.pop_front();
                state.pending.insert(pos, sender);
            }
            self.bump();

            match receiver.await {
                Ok(Decision::Ack) => Ok(pos),
                Ok(Decision::Fail(message)) => Err(Fault::Save(message)),
                Err(_) => Err(Fault::Save("save decision channel closed".to_owned())),
            }
        })
    }
}

fn record_violation(slot: &mut Option<String>, message: String) {
    if slot.is_none() {
        *slot = Some(message);
    }
}
