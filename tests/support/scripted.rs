//! The scripted model of the offline tests: a strict queue of attempts.
//!
//! No provider, network or credential is involved (ADR 0080). A request with
//! nothing queued fails and is recorded, so it still fails the test when a
//! background task swallows the error. [`Scripted`] checks that when the test
//! ends: nothing unexpected was asked, nothing queued is left, and no attempt
//! was dropped unless the test said it would be.

use std::{
    collections::VecDeque,
    ops::Deref,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use mote::contracts::{
    Call, CancelToken, Model, ModelAddress, ModelError, ModelResolver, Pending, Preview, Reply,
    Request, ResultOf, Stop,
};

/// The address of the scripted model, whatever is asked for.
pub struct Resolver;

impl ModelResolver for Resolver {
    fn resolve(&self, _alias: Option<&str>) -> ResultOf<ModelAddress> {
        Ok(ModelAddress {
            model: "scripted".into(),
            connection: "scripted".into(),
        })
    }
}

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
        loop {
            let notified = self.notify.notified();
            if self.released.load(Ordering::SeqCst) {
                return;
            }
            notified.await;
        }
    }

    pub fn release(&self) {
        self.released.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }
}

/// A reply with text and calls, and nothing else.
pub fn reply(text: &str, calls: Vec<Call>) -> Reply {
    Reply {
        thinking: String::new(),
        sources: Vec::new(),
        effort: None,
        replay: None,
        usage: None,
        metadata: None,
        text: text.to_string(),
        calls,
    }
}

/// What the model does with one request.
pub struct Attempt {
    result: Result<Reply, ModelError>,
    previews: Vec<Preview>,
    hold: Option<Arc<Gate>>,
    paced: Option<Arc<tokio::sync::Semaphore>>,
    cut_off: bool,
}

impl Attempt {
    pub fn reply(reply: Reply) -> Attempt {
        Attempt {
            result: Ok(reply),
            previews: Vec::new(),
            hold: None,
            paced: None,
            cut_off: false,
        }
    }

    pub fn fail(error: impl Into<ModelError>) -> Attempt {
        Attempt {
            result: Err(error.into()),
            previews: Vec::new(),
            hold: None,
            paced: None,
            cut_off: false,
        }
    }

    /// Stream these before the hold, if there is one, and the result.
    pub fn previews(mut self, previews: impl IntoIterator<Item = Preview>) -> Attempt {
        self.previews.extend(previews);
        self
    }

    /// Wait after each preview for a permit of `steps`. The session keeps
    /// only the newest preview that nothing has read, so a burst drops some.
    pub fn paced(mut self, steps: &Arc<tokio::sync::Semaphore>) -> Attempt {
        self.paced = Some(Arc::clone(steps));
        self
    }

    /// Wait for `gate` before the result.
    pub fn hold(mut self, gate: &Arc<Gate>) -> Attempt {
        self.hold = Some(Arc::clone(gate));
        self
    }

    /// The test stops the turn during this attempt. Returning fails the test,
    /// as does dropping an attempt without this.
    pub fn cut_off(mut self) -> Attempt {
        self.cut_off = true;
        self
    }
}

/// Which attempts wait on a gate.
enum Hold {
    None,
    Attempt(usize, Arc<Gate>),
    Every(Arc<Gate>),
}

#[derive(Default)]
struct State {
    queue: VecDeque<Attempt>,
    searches: VecDeque<Attempt>,
    captured: Vec<Request>,
    running: usize,
    problems: Vec<String>,
}

pub struct QueueModel {
    state: Arc<Mutex<State>>,
    hold: Hold,
}

/// The test's handle to its model. Checks it when the test ends, or earlier
/// with [`QueueModel::check_exhausted`].
pub struct Scripted(Arc<QueueModel>, AtomicBool);

impl Scripted {
    /// The caller runs [`QueueModel::check`] itself, because it drops this where
    /// a panic would abort.
    pub fn check_by_hand(&self) {
        self.1.store(true, Ordering::SeqCst);
    }
}

impl Deref for Scripted {
    type Target = Arc<QueueModel>;

    fn deref(&self) -> &Arc<QueueModel> {
        &self.0
    }
}

impl Drop for Scripted {
    fn drop(&mut self) {
        // A second panic would abort and hide the first.
        if !std::thread::panicking() && !self.1.load(Ordering::SeqCst) {
            self.0.check_exhausted();
        }
    }
}

impl QueueModel {
    /// Answers each queued reply in order and never blocks.
    #[expect(
        clippy::new_ret_no_self,
        reason = "it returns the scripted session with its handles"
    )]
    pub fn new() -> Scripted {
        Self::with_hold(Hold::None)
    }

    /// Blocks only the zero-based attempt `hold_attempt` on `gate`.
    pub fn gated(gate: Arc<Gate>, hold_attempt: usize) -> Scripted {
        Self::with_hold(Hold::Attempt(hold_attempt, gate))
    }

    /// Blocks every attempt on `gate`.
    pub fn gated_every(gate: Arc<Gate>) -> Scripted {
        Self::with_hold(Hold::Every(gate))
    }

    fn with_hold(hold: Hold) -> Scripted {
        Scripted(
            Arc::new(QueueModel {
                state: Arc::default(),
                hold,
            }),
            AtomicBool::new(false),
        )
    }

    /// Queues a plain text reply with the given tool calls.
    pub fn reply(&self, text: &str, calls: Vec<Call>) {
        self.push(reply(text, calls));
    }

    /// Queues a reply that waits for `gate`.
    pub fn reply_held(&self, text: &str, gate: &Arc<Gate>) {
        self.attempt_with(Attempt::reply(reply(text, Vec::new())).hold(gate));
    }

    /// Queues a reply that never comes: the test stops the turn instead.
    pub fn never_answer(&self) {
        let never = reply("the turn was not stopped", Vec::new());
        self.attempt_with(Attempt::reply(never).hold(&Gate::new()).cut_off());
    }

    /// Queues an attempt that fails.
    pub fn fail(&self, error: impl Into<ModelError>) {
        self.attempt_with(Attempt::fail(error));
    }

    /// Queues a fully built reply for the next attempt.
    pub fn push(&self, reply: Reply) {
        self.attempt_with(Attempt::reply(reply));
    }

    pub fn attempt_with(&self, attempt: Attempt) {
        self.state.lock().unwrap().queue.push_back(attempt);
    }

    /// Queues what the next request with a web search gets.
    pub fn search(&self, attempt: Attempt) {
        self.state.lock().unwrap().searches.push_back(attempt);
    }

    pub fn requests(&self) -> Vec<Request> {
        self.state.lock().unwrap().captured.clone()
    }

    /// How many requests there were, expected or not.
    pub fn attempts(&self) -> usize {
        self.state.lock().unwrap().captured.len()
    }

    /// What went wrong so far, or is left over.
    pub fn check(&self) -> Result<(), String> {
        let state = self.state.lock().unwrap();
        let mut problems = state.problems.clone();
        for (kind, left) in [
            ("attempt", state.queue.len()),
            ("search", state.searches.len()),
        ] {
            if left > 0 {
                problems.push(format!("{left} scripted {kind}(s) never used"));
            }
        }
        if state.running > 0 {
            problems.push(format!("{} attempt(s) still running", state.running));
        }
        match problems.is_empty() {
            true => Ok(()),
            false => Err(problems.join("\n")),
        }
    }

    pub fn check_exhausted(&self) {
        if let Err(problems) = self.check() {
            panic!("the scripted model:\n{problems}");
        }
    }
}

/// An attempt that has started. Notices when its future is dropped.
struct Running {
    state: Arc<Mutex<State>>,
    number: usize,
    cut_off: bool,
    returned: bool,
}

impl Running {
    fn returns(mut self) {
        self.returned = true;
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let mut state = self.state.lock().unwrap();
        state.running -= 1;
        let number = self.number;
        match (self.cut_off, self.returned) {
            (false, false) => state
                .problems
                .push(format!("attempt {number} was dropped before it returned")),
            (true, true) => state
                .problems
                .push(format!("attempt {number} returned, but was to be cut off")),
            _ => {}
        }
    }
}

impl Model for QueueModel {
    fn attempt(
        &self,
        req: Arc<Request>,
        cancel: CancelToken,
        emit: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        let mut state = self.state.lock().unwrap();
        let number = state.captured.len();
        state.captured.push((*req).clone());
        let next = match req.web_search {
            true => state.searches.pop_front(),
            false => state.queue.pop_front(),
        };
        let Some(attempt) = next else {
            let newest = req.input.last();
            state.problems.push(format!(
                "unexpected attempt {number}, whose newest message is {newest:?}"
            ));
            return Box::pin(async { Err(Stop::Failed.into()) });
        };
        state.running += 1;
        let running = Running {
            state: Arc::clone(&self.state),
            number,
            cut_off: attempt.cut_off,
            returned: false,
        };
        let hold = attempt.hold.or_else(|| match &self.hold {
            Hold::Attempt(held, gate) if *held == number => Some(Arc::clone(gate)),
            Hold::Every(gate) => Some(Arc::clone(gate)),
            _ => None,
        });
        Box::pin(async move {
            for preview in attempt.previews {
                emit(preview);
                if let Some(steps) = &attempt.paced {
                    steps.acquire().await.unwrap().forget();
                }
            }
            if let Some(gate) = hold {
                tokio::select! {
                    _ = gate.wait() => {}
                    _ = cancel.cancelled(), if attempt.cut_off => {
                        return Err(Stop::Cancelled.into());
                    }
                }
            }
            running.returns();
            attempt.result
        })
    }
}
