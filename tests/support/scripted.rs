//! Offline scripted model for the terminal UI tests. Replies are queued in
//! order; an attempt can be held on a [`Gate`] until the test releases it.
//! No provider, network or credential is involved.

#![allow(dead_code)]

use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use mote::contracts::{Call, CancelToken, Model, ModelError, Pending, Preview, Reply, Request};

/// An awaitable latch. Starts closed; [`Gate::release`] opens it for good.
pub struct Gate {
    pub started: AtomicBool,
    released: AtomicBool,
    notify: tokio::sync::Notify,
}

impl Gate {
    pub fn new() -> Arc<Gate> {
        Arc::new(Gate {
            started: AtomicBool::new(false),
            released: AtomicBool::new(false),
            notify: tokio::sync::Notify::new(),
        })
    }

    pub async fn wait(&self) {
        self.started.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
        while !self.released.load(Ordering::SeqCst) {
            self.notify.notified().await;
        }
    }

    pub fn release(&self) {
        self.released.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }
}

/// Which attempts wait on a gate.
enum Hold {
    None,
    Attempt(usize, Arc<Gate>),
    Every(Arc<Gate>),
}

pub struct QueueModel {
    queue: Mutex<VecDeque<Reply>>,
    pub captured: Mutex<Vec<Request>>,
    attempts: AtomicUsize,
    hold: Hold,
}

impl QueueModel {
    /// Answers each queued reply in order and never blocks.
    pub fn new() -> Arc<QueueModel> {
        Self::with_hold(Hold::None)
    }

    /// Blocks only the zero-based attempt `hold_attempt` on `gate`.
    pub fn gated(gate: Arc<Gate>, hold_attempt: usize) -> Arc<QueueModel> {
        Self::with_hold(Hold::Attempt(hold_attempt, gate))
    }

    /// Blocks every attempt on `gate`.
    pub fn gated_every(gate: Arc<Gate>) -> Arc<QueueModel> {
        Self::with_hold(Hold::Every(gate))
    }

    fn with_hold(hold: Hold) -> Arc<QueueModel> {
        Arc::new(QueueModel {
            queue: Mutex::new(VecDeque::new()),
            captured: Mutex::new(Vec::new()),
            attempts: AtomicUsize::new(0),
            hold,
        })
    }

    /// Queues a plain text reply with the given tool calls.
    pub fn reply(&self, text: &str, calls: Vec<Call>) {
        self.push(Reply {
            sources: Vec::new(),
            effort: None,
            replay: None,
            usage: None,
            metadata: None,
            text: text.to_string(),
            calls,
        });
    }

    /// Queues a fully built reply for the next attempt.
    pub fn push(&self, reply: Reply) {
        self.queue.lock().unwrap().push_back(reply);
    }

    pub fn requests(&self) -> Vec<Request> {
        self.captured.lock().unwrap().clone()
    }

    pub fn check_exhausted(&self) {
        let remaining = self.queue.lock().unwrap().len();
        assert_eq!(remaining, 0, "{remaining} scripted attempt(s) never used");
    }
}

impl Model for QueueModel {
    fn attempt(
        &self,
        req: Arc<Request>,
        _cancel: CancelToken,
        _emit: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        let attempt = self.attempts.fetch_add(1, Ordering::SeqCst);
        let reply = self
            .queue
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| panic!("unexpected model attempt: {:?}", req.input));
        self.captured.lock().unwrap().push((*req).clone());
        let gate = match &self.hold {
            Hold::None => None,
            Hold::Attempt(held, gate) if *held == attempt => Some(Arc::clone(gate)),
            Hold::Attempt(..) => None,
            Hold::Every(gate) => Some(Arc::clone(gate)),
        };
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.wait().await;
            }
            Ok(reply)
        })
    }
}
