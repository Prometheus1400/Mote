//! Convenience wrapper over [`FixtureTransport`] for the Phase 4E
//! integration tests in `tests/provider_tools.rs`.
//!
//! Strictness — ordered matching by connection id and route,
//! seen-request recording (header names only), violation failures,
//! and held-stream accounting — lives in
//! `mote::providers::transport::FixtureTransport`, while this
//! wrapper owns the outer expectation queue and fails `check` on
//! any expectation still queued there. It only queues expectations
//! in the shapes these tests use
//! (a whole SSE body, a body cut off mid-stream, or a held stream)
//! and translates each onto the inner fixture at send time, pinning
//! the exact request body the inner fixture then matches against.
//! A body cut off mid-stream becomes a plain EOF stream: the client
//! maps that to the same transient `early_eof` failure a disconnect
//! produces, which is what the retry row exercises.
//!
//! This module is included from `tests/provider_tools.rs` with a
//! `#[path]` attribute; it is not part of the shared `support`
//! module tree.

use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use futures_util::Stream;
use tokio::sync::Notify;

use mote::contracts::Pending;
use mote::providers::transport::{
    ExpectedRequest, FixtureResponse, FixtureTransport, SeenRequest, TransportError,
    TransportRequest, TransportResponse,
};
use mote::providers::{ByteStream, Transport};

/// Byte-chunk width for scripted SSE bodies: deliberately awkward so
/// frames split at arbitrary points and decoders must buffer.
const SSE_CHUNK: usize = 13;

/// The scripted response for one expected request.
#[derive(Clone, Debug)]
pub enum ScriptedResponse {
    /// A complete SSE body, streamed in [`SSE_CHUNK`]-byte chunks.
    Sse { chunks: Vec<Vec<u8>> },
    /// Chunks then EOF with no completion — a disconnect after
    /// whatever previews those chunks made.
    Disconnect { chunks: Vec<Vec<u8>> },
    /// Never produce a chunk or an error: the stream stays pending
    /// until it is dropped (cancellation).
    Held,
}

impl ScriptedResponse {
    pub fn sse(body: &str) -> ScriptedResponse {
        ScriptedResponse::Sse {
            chunks: split(body.as_bytes()),
        }
    }

    pub fn disconnect(body: &str) -> ScriptedResponse {
        ScriptedResponse::Disconnect {
            chunks: split(body.as_bytes()),
        }
    }

    pub fn held() -> ScriptedResponse {
        ScriptedResponse::Held
    }

    fn into_fixture(self) -> FixtureResponse {
        match self {
            ScriptedResponse::Sse { chunks } | ScriptedResponse::Disconnect { chunks } => {
                FixtureResponse::Stream {
                    status: 200,
                    chunks,
                }
            }
            ScriptedResponse::Held => FixtureResponse::Held,
        }
    }
}

fn split(bytes: &[u8]) -> Vec<Vec<u8>> {
    bytes
        .chunks(SSE_CHUNK)
        .map(|chunk| chunk.to_vec())
        .collect()
}

/// One expected outbound request and its scripted response.
#[derive(Clone, Debug)]
pub struct Expect {
    pub connection_id: String,
    pub route: String,
    pub response: ScriptedResponse,
}

impl Expect {
    pub fn new(
        connection_id: impl Into<String>,
        route: impl Into<String>,
        response: ScriptedResponse,
    ) -> Expect {
        Expect {
            connection_id: connection_id.into(),
            route: route.into(),
            response,
        }
    }
}

/// Ordered fixture transport delegating to [`FixtureTransport`]:
/// queue expectations with [`StrictTransport::expect`], drive the
/// system under test, then call [`StrictTransport::assert_complete`].
pub struct StrictTransport {
    inner: Arc<FixtureTransport>,
    queue: Arc<Mutex<VecDeque<Expect>>>,
    held_started: Arc<Notify>,
    held_dropped: Arc<Notify>,
}

impl Default for StrictTransport {
    fn default() -> StrictTransport {
        StrictTransport::new()
    }
}

impl StrictTransport {
    pub fn new() -> StrictTransport {
        StrictTransport {
            inner: Arc::new(FixtureTransport::new()),
            queue: Arc::new(Mutex::new(VecDeque::new())),
            held_started: Arc::new(Notify::new()),
            held_dropped: Arc::new(Notify::new()),
        }
    }

    /// Queue one expected request, in order.
    pub fn expect(&self, expected: Expect) {
        self.queue
            .lock()
            .expect("strict transport lock poisoned")
            .push_back(expected);
    }

    /// Requests observed so far, in order (header names only).
    pub fn seen(&self) -> Vec<SeenRequest> {
        self.inner.seen()
    }

    /// Observed requests on one connection.
    pub fn seen_count(&self, connection_id: &str) -> usize {
        self.inner
            .seen()
            .iter()
            .filter(|seen| seen.connection_id == connection_id)
            .count()
    }

    /// Held streams started but not yet dropped.
    pub fn held_outstanding(&self) -> usize {
        self.inner.held_outstanding()
    }

    /// Explicit barrier: resolves once a held stream is first polled
    /// (the request is genuinely in flight), instead of polling
    /// `seen_count`/`held_outstanding`. Callers bound the wait with
    /// their own deadlock guard.
    pub async fn wait_held_started(&self) {
        self.held_started.notified().await;
    }

    /// Explicit barrier: resolves once a held stream is dropped
    /// (cancellation completion), instead of polling
    /// `held_outstanding` down to zero.
    pub async fn wait_held_dropped(&self) {
        self.held_dropped.notified().await;
    }

    /// Human-readable route/count summary for test output.
    pub fn summary(&self) -> String {
        let mut counts: Vec<(String, String, usize)> = Vec::new();
        for seen in self.inner.seen() {
            match counts
                .iter_mut()
                .find(|(conn, route, _)| conn == &seen.connection_id && route == &seen.route)
            {
                Some((_, _, count)) => *count += 1,
                None => counts.push((seen.connection_id, seen.route, 1)),
            }
        }
        counts
            .iter()
            .map(|(conn, route, count)| format!("{conn} {route} x{count}"))
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// Fail on any violation, unconsumed expectation, or still-open
    /// held stream. Expectations still in the outer queue were never
    /// translated onto the inner fixture, so they are reported here
    /// first; everything else delegates to the inner fixture.
    pub fn check(&self) -> Result<(), String> {
        {
            let queue = self.queue.lock().expect("strict transport lock poisoned");
            if !queue.is_empty() {
                let unused: Vec<String> = queue
                    .iter()
                    .map(|e| format!("{} {}", e.connection_id, e.route))
                    .collect();
                return Err(format!(
                    "{} expected transport request(s) never sent: {}",
                    unused.len(),
                    unused.join("; ")
                ));
            }
        }
        self.inner.check().map_err(|error| error.to_string())
    }

    /// [`StrictTransport::check`] as a test assertion.
    pub fn assert_complete(&self) {
        if let Err(message) = self.check() {
            panic!(
                "strict transport incomplete:\n{message}\nseen: {}",
                self.summary()
            );
        }
    }
}

/// Wraps a held response body solely to signal the explicit
/// barriers above: first poll means the held request is in flight,
/// drop means cancellation has released it. Chunk production is
/// untouched (the inner held stream simply stays pending).
struct HeldBarrierStream {
    inner: ByteStream,
    started: Arc<Notify>,
    dropped: Arc<Notify>,
    signalled: bool,
}

impl Stream for HeldBarrierStream {
    type Item = Result<Vec<u8>, TransportError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if !self.signalled {
            self.signalled = true;
            self.started.notify_one();
        }
        self.inner.as_mut().poll_next(cx)
    }
}

impl Drop for HeldBarrierStream {
    fn drop(&mut self) {
        self.dropped.notify_one();
    }
}

impl Transport for StrictTransport {
    fn send(
        &self,
        req: TransportRequest,
    ) -> Pending<'_, Result<TransportResponse, TransportError>> {
        // Translate the next queued expectation onto the inner
        // fixture, pinning this request's exact body so the inner
        // fixture's own matching, recording, and accounting apply.
        // With nothing queued, delegate directly: the inner fixture
        // records the unexpected request and fails the send.
        let expected = self
            .queue
            .lock()
            .expect("strict transport lock poisoned")
            .pop_front();
        let held = matches!(
            expected,
            Some(Expect {
                response: ScriptedResponse::Held,
                ..
            })
        );
        if let Some(expected) = expected {
            self.inner.expect(ExpectedRequest {
                connection_id: expected.connection_id,
                route: expected.route,
                body: req.body.clone(),
                response: expected.response.into_fixture(),
            });
        }
        if !held {
            return self.inner.send(req);
        }
        let inner = Arc::clone(&self.inner);
        let started = Arc::clone(&self.held_started);
        let dropped = Arc::clone(&self.held_dropped);
        Box::pin(async move {
            let mut response = inner.send(req).await?;
            response.body = Box::pin(HeldBarrierStream {
                inner: response.body,
                started,
                dropped,
                signalled: false,
            });
            Ok(response)
        })
    }
}
