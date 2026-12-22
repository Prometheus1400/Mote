use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

use mote::contracts::{
    Call, CancelToken, Model, ModelError, Pending, Preview, Reply, Request, Stop,
};

use super::gate::{Gate, GateOpener};

/// Build a [`Call`] by serializing its JSON arguments into `Call::args`.
pub fn call(id: &str, name: &str, args: serde_json::Value) -> Call {
    Call {
        id: id.to_owned(),
        name: name.to_owned(),
        args: serde_json::to_string(&args).expect("fixture call args serialize"),
    }
}

/// One expected model attempt: an exact request and the scripted outcome.
pub struct ExpectedAttempt {
    request: Request,
    previews: Vec<Preview>,
    result: Result<Reply, ModelError>,
    started: Option<GateOpener>,
    hold: Option<Gate>,
}

impl ExpectedAttempt {
    /// Expect a reply for `request`.
    pub fn reply(request: Request, reply: Reply) -> Self {
        Self {
            request,
            previews: Vec::new(),
            result: Ok(reply),
            started: None,
            hold: None,
        }
    }

    /// Expect `request` to produce a model stop instead of a reply.
    pub fn stop(request: Request, stop: Stop) -> Self {
        Self {
            request,
            previews: Vec::new(),
            result: Err(stop.into()),
            started: None,
            hold: None,
        }
    }

    /// Emit these previews after any hold gate opens and before returning.
    pub fn previews(mut self, previews: impl IntoIterator<Item = Preview>) -> Self {
        self.previews = previews.into_iter().collect();
        self
    }

    /// Open `opener` as soon as the matching attempt begins.
    pub fn signal_started(mut self, opener: GateOpener) -> Self {
        self.started = Some(opener);
        self
    }

    /// Pause the attempt on `gate` before emitting previews or returning.
    pub fn hold_until(mut self, gate: Gate) -> Self {
        self.hold = Some(gate);
        self
    }
}

struct ModelState {
    expected: VecDeque<ExpectedAttempt>,
    captured: Vec<Request>,
    outstanding: usize,
    violation: Option<String>,
}

/// A deterministic [`Model`] that checks every attempt against a strict queue.
///
/// An attempt reserves the next expectation as soon as it starts, so an extra
/// attempt is rejected even while an earlier attempt is held. Dropping an
/// attempt future before it returns leaves the reservation outstanding, and
/// [`ScriptedModel::check`] reports it. A mismatch or extra attempt returns
/// [`Stop::Failed`], records a violation, and never falls back.
pub struct ScriptedModel {
    state: Mutex<ModelState>,
}

impl ScriptedModel {
    pub fn new(expected: Vec<ExpectedAttempt>) -> Self {
        Self {
            state: Mutex::new(ModelState {
                expected: expected.into(),
                captured: Vec::new(),
                outstanding: 0,
                violation: None,
            }),
        }
    }

    /// Requests observed by `attempt`, in call order, including bad attempts.
    pub fn requests(&self) -> Vec<Request> {
        self.state.lock().unwrap().captured.clone()
    }

    /// Fail on a violation or on any scripted response that was never consumed.
    pub fn check(&self) -> Result<(), String> {
        let state = self.state.lock().unwrap();
        if let Some(violation) = &state.violation {
            return Err(violation.clone());
        }
        if !state.expected.is_empty() {
            let unused: Vec<String> = state
                .expected
                .iter()
                .map(|attempt| format!("{:?}", attempt.request))
                .collect();
            return Err(format!(
                "{} unused model response(s): {}",
                unused.len(),
                unused.join("; ")
            ));
        }
        if state.outstanding > 0 {
            return Err(format!(
                "{} model attempt(s) dropped before returning a response",
                state.outstanding
            ));
        }
        Ok(())
    }
}

impl Model for ScriptedModel {
    fn attempt(
        &self,
        req: Arc<Request>,
        _cancel: CancelToken,
        emit: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        Box::pin(async move {
            let (previews, hold, result) = {
                let mut state = self.state.lock().unwrap();
                state.captured.push((*req).clone());
                let Some(expected) = state.expected.pop_front() else {
                    record_violation(
                        &mut state.violation,
                        format!("extra model attempt with request {req:?}"),
                    );
                    return Err(Stop::Failed.into());
                };
                if expected.request != *req {
                    record_violation(
                        &mut state.violation,
                        format!(
                            "model request mismatch:\nexpected: {:?}\nactual:   {:?}",
                            expected.request, req
                        ),
                    );
                    return Err(Stop::Failed.into());
                }
                if let Some(started) = &expected.started {
                    started.open();
                }
                state.outstanding += 1;
                (
                    expected.previews.clone(),
                    expected.hold.clone(),
                    expected.result.clone(),
                )
            };

            if let Some(gate) = hold {
                gate.wait().await;
            }
            for preview in previews {
                emit(preview);
            }

            self.state.lock().unwrap().outstanding -= 1;
            result.map_err(ModelError::from)
        })
    }
}

fn record_violation(slot: &mut Option<String>, message: String) {
    if slot.is_none() {
        *slot = Some(message);
    }
}
