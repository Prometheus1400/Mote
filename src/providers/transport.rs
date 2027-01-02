//! Byte-stream transport beneath the provider client.
//!
//! The production transport (Phase 4E) is a reqwest client configured
//! with rustls streaming, mapped onto this trait; Phase 4A provides only
//! the trait and a strict fixture implementation for offline tests. No
//! implementation in this module performs network I/O.

use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use futures_util::{Stream, StreamExt};

use crate::contracts::{CancelToken, ModelError, Pending, READ_TIMEOUT_CODE, Stop};
use crate::providers::catalog::{
    API_KEY_CONNECTION_ID, CHATGPT_CONNECTION_ID, OPENCODE_GO_CONNECTION_ID,
};
use crate::providers::endpoints::Endpoints;
#[cfg(test)]
use crate::providers::opencode_go::CHAT_COMPLETIONS_ENDPOINT;
use crate::providers::opencode_go::is_allowed_go_route;

/// Response body as a stream of byte chunks. Chunk boundaries carry no
/// meaning; decoders buffer partial frames themselves.
pub type ByteStream = Pin<Box<dyn Stream<Item = Result<Vec<u8>, TransportError>> + Send>>;

/// One outbound provider request. Header *values* may include the
/// `authorization` credential: they travel only inside this struct and
/// are never logged, recorded, or exposed on errors.
pub struct TransportRequest {
    pub connection_id: String,
    pub route: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub cancel: CancelToken,
}

impl std::fmt::Debug for TransportRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TransportRequest")
            .field("connection_id", &self.connection_id)
            .field("route", &self.route)
            .field(
                "header_names",
                &self
                    .headers
                    .iter()
                    .map(|(name, _)| name.as_str())
                    .collect::<Vec<_>>(),
            )
            .field("body_len", &self.body.len())
            .finish()
    }
}

pub struct TransportResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    /// Streamed body. On a non-2xx status the client reads a bounded
    /// prefix, stops reading once it is full (or at end of stream), and
    /// hands the prefix to the decoder's HTTP-error mapping.
    pub body: ByteStream,
}

/// Transport-level failure, classified for the shared client. Production
/// transports (reqwest in 4E) map connect/DNS/TLS/timeout/abort failures
/// onto the transient variant and request-construction failures onto
/// the failed variant; messages must never contain header values.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum TransportError {
    #[error("cancelled")]
    Cancelled,
    #[error("{message}")]
    Transient {
        code: Option<String>,
        message: String,
    },
    #[error("{message}")]
    Failed {
        code: Option<String>,
        message: String,
    },
}

impl TransportError {
    pub fn transient(code: impl Into<String>, message: impl Into<String>) -> TransportError {
        TransportError::Transient {
            code: Some(code.into()),
            message: message.into(),
        }
    }

    pub fn failed(code: impl Into<String>, message: impl Into<String>) -> TransportError {
        TransportError::Failed {
            code: Some(code.into()),
            message: message.into(),
        }
    }

    pub fn into_model_error(self) -> ModelError {
        let (stop, code, message) = match self {
            TransportError::Cancelled => (Stop::Cancelled, None, String::new()),
            TransportError::Transient { code, message } => (Stop::Transient, code, message),
            TransportError::Failed { code, message } => (Stop::Failed, code, message),
        };
        let mut error = ModelError::new(stop);
        if let Some(code) = code {
            error = error.with_raw_code(code);
        }
        if !message.is_empty() {
            error = error.with_message(message);
        }
        error
    }
}

/// Sends one encoded request on one connection and streams the response.
///
/// Implementations must honour `request.cancel`: when the token fires the
/// send future and any in-flight body stream must complete promptly
/// (dropping them is also observed by the client race). The client races
/// every await against the same token, so a transport that ignores it
/// still cannot hang a turn.
pub trait Transport: Send + Sync {
    fn send(&self, req: TransportRequest)
    -> Pending<'_, Result<TransportResponse, TransportError>>;
}

// ---------------------------------------------------------------------------
// Strict fixture transport for offline tests (reused by Phases 4B/4E).
// ---------------------------------------------------------------------------

/// The scripted response for one expected request.
#[derive(Clone, Debug)]
pub enum FixtureResponse {
    /// Respond with `status` and stream `chunks` in order, then EOF.
    Stream { status: u16, chunks: Vec<Vec<u8>> },
    /// Respond with an error `status`, these headers and no body.
    Refused {
        status: u16,
        headers: Vec<(String, String)>,
    },
    /// Never produce a chunk: the stream stays pending until the caller
    /// cancels (dropping it) — used to prove cancellation propagation.
    Held,
    /// Respond with `status` and `headers`, stream `chunks`, then stay
    /// pending until the caller drops the body. Proves that a reader
    /// stops on its own before the stream ends.
    HeldAfter {
        status: u16,
        headers: Vec<(String, String)>,
        chunks: Vec<Vec<u8>>,
    },
}

/// One expected outbound request and its scripted response. Connection,
/// route and body must match exactly; a mismatch is a recorded violation
/// and fails [`FixtureTransport::check`].
#[derive(Clone, Debug)]
pub struct ExpectedRequest {
    pub connection_id: String,
    pub route: String,
    pub body: Vec<u8>,
    pub response: FixtureResponse,
}

impl ExpectedRequest {
    pub fn stream(
        connection_id: impl Into<String>,
        route: impl Into<String>,
        body: impl Into<Vec<u8>>,
        status: u16,
        chunks: Vec<Vec<u8>>,
    ) -> ExpectedRequest {
        ExpectedRequest {
            connection_id: connection_id.into(),
            route: route.into(),
            body: body.into(),
            response: FixtureResponse::Stream { status, chunks },
        }
    }

    /// Byte chunks from literals, for terse expectations.
    pub fn chunks(
        connection_id: impl Into<String>,
        route: impl Into<String>,
        body: impl Into<Vec<u8>>,
        status: u16,
        chunks: &[&[u8]],
    ) -> ExpectedRequest {
        ExpectedRequest::stream(
            connection_id,
            route,
            body,
            status,
            chunks.iter().map(|chunk| chunk.to_vec()).collect(),
        )
    }

    pub fn held(
        connection_id: impl Into<String>,
        route: impl Into<String>,
        body: impl Into<Vec<u8>>,
    ) -> ExpectedRequest {
        ExpectedRequest {
            connection_id: connection_id.into(),
            route: route.into(),
            body: body.into(),
            response: FixtureResponse::Held,
        }
    }
}

/// A request the transport actually saw. Header values are deliberately
/// not retained — only names — so a recorded fixture can never leak a
/// credential into a test failure message.
#[derive(Clone, Debug, PartialEq)]
pub struct SeenRequest {
    pub connection_id: String,
    pub route: String,
    pub header_names: Vec<String>,
    pub body: Vec<u8>,
}

struct FixtureState {
    expected: VecDeque<ExpectedRequest>,
    seen: Vec<SeenRequest>,
    violation: Option<String>,
    outstanding: usize,
}

/// Deterministic transport over a queue of expectations.
///
/// Strict in both directions: an unexpected or mismatching request is a
/// violation (and returns a failed transport error, never a fallback
/// response), and [`FixtureTransport::check`] fails when expectations
/// were never consumed or a held stream is still outstanding.
pub struct FixtureTransport {
    state: Arc<Mutex<FixtureState>>,
}

impl FixtureTransport {
    pub fn new() -> FixtureTransport {
        FixtureTransport {
            state: Arc::new(Mutex::new(FixtureState {
                expected: VecDeque::new(),
                seen: Vec::new(),
                violation: None,
                outstanding: 0,
            })),
        }
    }

    /// Queue one expected request.
    pub fn expect(&self, expected: ExpectedRequest) {
        self.state
            .lock()
            .expect("fixture lock poisoned")
            .expected
            .push_back(expected);
    }

    /// Requests observed so far, in order (header names only).
    pub fn seen(&self) -> Vec<SeenRequest> {
        self.state
            .lock()
            .expect("fixture lock poisoned")
            .seen
            .clone()
    }

    /// Held streams started but not yet dropped.
    pub fn held_outstanding(&self) -> usize {
        self.state
            .lock()
            .expect("fixture lock poisoned")
            .outstanding
    }

    /// Fail on any violation, unconsumed expectation, or still-open
    /// held stream. Call at the end of every offline provider test.
    pub fn check(&self) -> anyhow::Result<()> {
        let state = self.state.lock().expect("fixture lock poisoned");
        if let Some(violation) = &state.violation {
            anyhow::bail!("{violation}");
        }
        if !state.expected.is_empty() {
            let unused: Vec<String> = state
                .expected
                .iter()
                .map(|e| format!("{} {} ({} bytes)", e.connection_id, e.route, e.body.len()))
                .collect();
            anyhow::bail!(
                "{} expected transport request(s) never sent: {}",
                unused.len(),
                unused.join("; ")
            );
        }
        if state.outstanding > 0 {
            anyhow::bail!(
                "{} held transport stream(s) still outstanding",
                state.outstanding
            );
        }
        Ok(())
    }
}

impl Default for FixtureTransport {
    fn default() -> FixtureTransport {
        FixtureTransport::new()
    }
}

/// Decrements the outstanding count on drop, so a cancelled held stream
/// is accounted exactly when its future is dropped.
struct OutstandingGuard(Arc<Mutex<FixtureState>>);

impl Drop for OutstandingGuard {
    fn drop(&mut self) {
        if let Ok(mut state) = self.0.lock() {
            state.outstanding = state.outstanding.saturating_sub(1);
        }
    }
}

struct HeldStream {
    _guard: OutstandingGuard,
}

impl Stream for HeldStream {
    type Item = Result<Vec<u8>, TransportError>;

    fn poll_next(self: Pin<&mut Self>, _ctx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Poll::Pending
    }
}

impl FixtureTransport {
    fn held_stream(&self) -> HeldStream {
        HeldStream {
            _guard: OutstandingGuard(Arc::clone(&self.state)),
        }
    }
}

impl Transport for FixtureTransport {
    fn send(
        &self,
        req: TransportRequest,
    ) -> Pending<'_, Result<TransportResponse, TransportError>> {
        let header_names: Vec<String> = req.headers.iter().map(|(name, _)| name.clone()).collect();
        enum Prepared {
            Stream {
                status: u16,
                headers: Vec<(String, String)>,
                chunks: Vec<Vec<u8>>,
            },
            Held {
                status: u16,
                headers: Vec<(String, String)>,
                chunks: Vec<Vec<u8>>,
                stream: HeldStream,
            },
            Failed(TransportError),
        }
        let prepared = {
            let mut state = self.state.lock().expect("fixture lock poisoned");
            state.seen.push(SeenRequest {
                connection_id: req.connection_id.clone(),
                route: req.route.clone(),
                header_names,
                body: req.body.clone(),
            });
            match state.expected.pop_front() {
                None => {
                    if state.violation.is_none() {
                        state.violation = Some(format!(
                            "unexpected transport request {} {}",
                            req.connection_id, req.route
                        ));
                    }
                    Err(TransportError::failed(
                        "fixture_unexpected",
                        "no scripted transport expectation for this request",
                    ))
                }
                Some(expected)
                    if expected.connection_id != req.connection_id
                        || expected.route != req.route
                        || expected.body != req.body =>
                {
                    if state.violation.is_none() {
                        state.violation = Some(format!(
                            "transport request mismatch:\nexpected: {} {} ({} bytes)\nactual:   {} {} ({} bytes)",
                            expected.connection_id,
                            expected.route,
                            expected.body.len(),
                            req.connection_id,
                            req.route,
                            req.body.len(),
                        ));
                    }
                    Err(TransportError::failed(
                        "fixture_mismatch",
                        "transport request did not match the scripted expectation",
                    ))
                }
                Some(expected) => match expected.response {
                    FixtureResponse::Stream { status, chunks } => Ok(Prepared::Stream {
                        status,
                        headers: Vec::new(),
                        chunks,
                    }),
                    FixtureResponse::Refused { status, headers } => Ok(Prepared::Stream {
                        status,
                        headers,
                        chunks: Vec::new(),
                    }),
                    FixtureResponse::Held => {
                        state.outstanding += 1;
                        Ok(Prepared::Held {
                            status: 200,
                            headers: Vec::new(),
                            chunks: Vec::new(),
                            stream: self.held_stream(),
                        })
                    }
                    FixtureResponse::HeldAfter {
                        status,
                        headers,
                        chunks,
                    } => {
                        state.outstanding += 1;
                        Ok(Prepared::Held {
                            status,
                            headers,
                            chunks,
                            stream: self.held_stream(),
                        })
                    }
                },
            }
        };

        let prepared = match prepared {
            Ok(prepared) => prepared,
            Err(error) => Prepared::Failed(error),
        };
        Box::pin(async move {
            match prepared {
                Prepared::Failed(error) => Err(error),
                Prepared::Stream {
                    status,
                    headers,
                    chunks,
                } => Ok(TransportResponse {
                    status,
                    headers,
                    body: Box::pin(futures_util::stream::iter(chunks.into_iter().map(Ok)))
                        as ByteStream,
                }),
                Prepared::Held {
                    status,
                    headers,
                    chunks,
                    stream,
                } => Ok(TransportResponse {
                    status,
                    headers,
                    body: Box::pin(
                        futures_util::stream::iter(chunks.into_iter().map(Ok)).chain(stream),
                    ) as ByteStream,
                }),
            }
        })
    }
}

// ---------------------------------------------------------------------------
// Production transport (Phase 4E): reqwest + rustls, streaming.
//
// Deliberately narrow. The permitted POST destinations are
// `/v1/responses` on the fixed OpenAI origin for the `api-key` and
// `chatgpt` connections, the exact Go Chat Completions endpoint for the
// `opencode-go` connection, and the one URL of each endpoint the user
// configured, for that connection only. No redirects, no retries (the agent
// loop owns transient retries against the immutable step
// address), no other destinations, and no logging of headers, bodies,
// or error chains — every failure is flattened to a stable code +
// generic message. The transport is only ever instantiated through the
// explicit [`ReqwestTransport::new`] constructor; there is no `Default`
// and no global/lazy instance.
// ---------------------------------------------------------------------------

/// Fixed OpenAI production origin for the `api-key` and `chatgpt`
/// connections. The transport never dials anywhere else for those
/// connections.
pub const PRODUCTION_ORIGIN: &str = "https://api.openai.com";
/// The only route permitted on the OpenAI production origin, for the
/// `api-key` and `chatgpt` connections.
pub const PRODUCTION_ROUTE: &str = "/v1/responses";

/// Longest silence accepted from a hosted provider.
pub const PROVIDER_READ_TIMEOUT: Duration = Duration::from_secs(60);
/// Longest silence accepted from a configured endpoint. A local model can
/// spend minutes reading a long prompt before its first token.
pub const ENDPOINT_READ_TIMEOUT: Duration = Duration::from_secs(600);

/// HTTP client policy shared by every provider route. Redirects are
/// refused outright, connect attempts time out, and a stalled read times
/// out per read so a silent peer cannot hold a turn forever.
pub fn http_client(read_timeout: Duration) -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        // Explicit, not the default: reqwest's default policy retries
        // protocol errors, and a retried POST could double-submit a model
        // request. The agent loop owns retries of transient failures against
        // the immutable address.
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(read_timeout)
        .build()
}

/// Production [`Transport`] over rustls reqwest clients.
pub struct ReqwestTransport {
    client: reqwest::Client,
    endpoint_client: reqwest::Client,
    endpoints: Arc<Endpoints>,
}

impl ReqwestTransport {
    /// Explicit constructor: builds the clients under the shared
    /// [`http_client`] policy. No network I/O happens here, and
    /// cancellation still wins over every timeout.
    pub fn new(endpoints: Arc<Endpoints>) -> Result<ReqwestTransport, TransportError> {
        let build = |read_timeout| {
            http_client(read_timeout).map_err(|_| {
                TransportError::failed("http_client_failed", "failed to build the HTTP client")
            })
        };
        Ok(ReqwestTransport {
            client: build(PROVIDER_READ_TIMEOUT)?,
            endpoint_client: build(ENDPOINT_READ_TIMEOUT)?,
            endpoints,
        })
    }

    fn client_for(&self, connection_id: &str) -> &reqwest::Client {
        match self.endpoints.get(connection_id) {
            Some(_) => &self.endpoint_client,
            None => &self.client,
        }
    }

    /// Pure request construction: the only validation network-free
    /// tests exercise. Exactly these connection/route pairs are allowed:
    /// `api-key` or `chatgpt` with [`PRODUCTION_ROUTE`], `opencode-go`
    /// with a route on the OpenCode Go plan (`/inference/go/.../chat/completions`
    /// or `/responses`), and a configured endpoint with its own URL. Every other
    /// connection, route, or combination is rejected without echoing
    /// supplied values (a route could carry caller data). Header
    /// names/values are validated into reqwest types; failures likewise
    /// echo nothing.
    fn build_request(&self, req: &TransportRequest) -> Result<reqwest::Request, TransportError> {
        let url =
            if req.connection_id == OPENCODE_GO_CONNECTION_ID && is_allowed_go_route(&req.route) {
                req.route.clone()
            } else if (req.connection_id == API_KEY_CONNECTION_ID
                || req.connection_id == CHATGPT_CONNECTION_ID)
                && req.route == PRODUCTION_ROUTE
            {
                format!("{PRODUCTION_ORIGIN}{PRODUCTION_ROUTE}")
            } else if let Some(endpoint) = self
                .endpoints
                .get(&req.connection_id)
                .filter(|endpoint| endpoint.url() == req.route)
            {
                endpoint.url().to_string()
            } else {
                return Err(TransportError::failed(
                    "route_rejected",
                    "route is not permitted by the production transport",
                ));
            };
        let mut builder = self.client_for(&req.connection_id).post(url);
        for (name, value) in &req.headers {
            let name = reqwest::header::HeaderName::from_bytes(name.as_bytes()).map_err(|_| {
                TransportError::failed("http_header_failed", "invalid request header")
            })?;
            let value = reqwest::header::HeaderValue::from_str(value).map_err(|_| {
                TransportError::failed("http_header_failed", "invalid request header")
            })?;
            builder = builder.header(name, value);
        }
        builder.body(req.body.clone()).build().map_err(|_| {
            TransportError::failed("http_build_failed", "failed to build HTTP request")
        })
    }
}

/// Whether the server took the connection and then sent nothing until the read
/// timeout. A connect timeout is also a connect error, so it is not this.
pub(crate) fn is_silence(error: &reqwest::Error) -> bool {
    error.is_timeout() && !error.is_connect()
}

/// Flatten a reqwest failure to a safe classification. The underlying
/// error (which may embed URLs or hyper details) is never propagated:
/// only a stable code and a generic message leave this module.
#[expect(
    clippy::needless_pass_by_value,
    reason = "The transport uses this directly in map_err to replace owned request and body errors with safe classifications"
)]
fn classify_http_error(error: reqwest::Error) -> TransportError {
    if is_silence(&error) {
        TransportError::transient(READ_TIMEOUT_CODE, "the server stopped responding")
    } else if error.is_timeout()
        || error.is_connect()
        || error.is_request()
        || error.is_body()
        || error.is_decode()
    {
        TransportError::transient("http_transient", "HTTP transport failed transiently")
    } else if error.is_redirect() {
        TransportError::failed("http_redirect_blocked", "HTTP redirect refused")
    } else if error.is_builder() {
        TransportError::failed("http_build_failed", "failed to build HTTP request")
    } else {
        TransportError::failed("http_failed", "HTTP transport failed")
    }
}

/// Body stream wrapper reporting cancellation promptly even when the
/// peer is silent: the client also races cancellation, and dropping
/// this stream aborts the download, but a direct consumer sees the
/// `Cancelled` error rather than hanging.
struct CancellableBody {
    inner: ByteStream,
    /// Retained owned cancellation future, polled on every
    /// `poll_next` so the current waker is always registered with
    /// the token: cancelling wakes a body stalled on a silent peer
    /// instead of leaving the flag checked-but-unheard.
    cancelled: Pin<Box<dyn std::future::Future<Output = ()> + Send>>,
    done: bool,
}

impl CancellableBody {
    fn new(inner: ByteStream, cancel: CancelToken) -> CancellableBody {
        CancellableBody {
            inner,
            cancelled: Box::pin(async move {
                cancel.cancelled().await;
            }),
            done: false,
        }
    }
}

impl Stream for CancellableBody {
    type Item = Result<Vec<u8>, TransportError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.done {
            return Poll::Ready(None);
        }
        // Poll the retained future first: this registers `cx`'s
        // waker with the token's notify sources, so a later cancel
        // wakes this task even if the inner stream stays pending.
        if self.cancelled.as_mut().poll(cx).is_ready() {
            self.done = true;
            return Poll::Ready(Some(Err(TransportError::Cancelled)));
        }
        match self.inner.as_mut().poll_next(cx) {
            Poll::Ready(Some(result)) => {
                if result.is_err() {
                    self.done = true;
                }
                Poll::Ready(Some(result))
            }
            Poll::Ready(None) => {
                self.done = true;
                Poll::Ready(None)
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

impl Transport for ReqwestTransport {
    fn send(
        &self,
        req: TransportRequest,
    ) -> Pending<'_, Result<TransportResponse, TransportError>> {
        let request = match self.build_request(&req) {
            Ok(request) => request,
            Err(error) => return Box::pin(async move { Err(error) }),
        };
        let cancel = req.cancel.clone();
        let sending = self.client_for(&req.connection_id).execute(request);
        Box::pin(async move {
            let response = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(TransportError::Cancelled),
                result = sending => result.map_err(classify_http_error)?,
            };
            let status = response.status().as_u16();
            // Retain only nonsensitive diagnostic headers; values that
            // are not valid UTF-8 are dropped rather than lossy-kept.
            let headers: Vec<(String, String)> = response
                .headers()
                .iter()
                .filter(|(name, _)| {
                    matches!(
                        name.as_str(),
                        "content-type" | "x-request-id" | "retry-after" | "retry-after-ms"
                    )
                })
                .filter_map(|(name, value)| {
                    value
                        .to_str()
                        .ok()
                        .map(|value| (name.as_str().to_string(), value.to_string()))
                })
                .collect();
            let body = CancellableBody::new(
                Box::pin(response.bytes_stream().map(|result| {
                    result
                        .map(|bytes| bytes.to_vec())
                        .map_err(classify_http_error)
                })),
                cancel,
            );
            Ok(TransportResponse {
                status,
                headers,
                body: Box::pin(body),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request_for(connection_id: &str, route: &str) -> TransportRequest {
        TransportRequest {
            connection_id: connection_id.to_string(),
            route: route.to_string(),
            headers: vec![
                ("authorization".to_string(), "Bearer test-dummy".to_string()),
                ("content-type".to_string(), "application/json".to_string()),
            ],
            body: b"{}".to_vec(),
            cancel: CancelToken::new(),
        }
    }

    fn request(route: &str) -> TransportRequest {
        request_for(API_KEY_CONNECTION_ID, route)
    }

    /// Accept one connection, send `reply` and then nothing, without closing.
    fn silent_server(reply: &'static str) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 4096];
            let _ = stream.read(&mut request);
            stream.write_all(reply.as_bytes()).unwrap();
            // Held open until the client gives up and closes it.
            while stream.read(&mut request).is_ok_and(|read| read > 0) {}
        });
        address.to_string()
    }

    fn code(error: TransportError) -> Option<String> {
        match error {
            TransportError::Transient { code, .. } => code,
            other => panic!("expected a transient failure, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_silent_server_is_told_apart_from_a_connect_timeout() {
        let client = http_client(Duration::from_millis(100)).unwrap();

        let silent = silent_server("");
        let error = client.get(format!("http://{silent}/")).send().await;
        let error = classify_http_error(error.expect_err("no headers came"));
        assert_eq!(code(error).as_deref(), Some(READ_TIMEOUT_CODE));

        let stalled =
            silent_server("HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n2\r\nhi\r\n");
        let response = client.get(format!("http://{stalled}/")).send().await;
        let error = response.expect("headers came").bytes().await;
        let error = classify_http_error(error.expect_err("the body stopped"));
        assert_eq!(code(error).as_deref(), Some(READ_TIMEOUT_CODE));

        // The TLS handshake is part of connecting, and is never answered.
        let connecting = reqwest::Client::builder()
            .connect_timeout(Duration::from_millis(100))
            .build()
            .unwrap();
        let unanswered = silent_server("");
        let error = connecting
            .get(format!("https://{unanswered}/"))
            .send()
            .await;
        let error = error.expect_err("no handshake came");
        assert!(error.is_timeout(), "{error:?}");
        let error = classify_http_error(error);
        assert_eq!(code(error).as_deref(), Some("http_transient"));
    }

    #[test]
    fn builds_exact_allowed_connection_and_route_urls() {
        let transport = ReqwestTransport::new(Arc::default()).unwrap();
        for (connection_id, route, expected_url) in [
            (
                API_KEY_CONNECTION_ID,
                PRODUCTION_ROUTE,
                "https://api.openai.com/v1/responses",
            ),
            (
                CHATGPT_CONNECTION_ID,
                PRODUCTION_ROUTE,
                "https://api.openai.com/v1/responses",
            ),
            (
                OPENCODE_GO_CONNECTION_ID,
                CHAT_COMPLETIONS_ENDPOINT,
                "https://opencode.ai/inference/go/openai/v1/chat/completions",
            ),
            (
                OPENCODE_GO_CONNECTION_ID,
                "https://opencode.ai/inference/go/v1/chat/completions",
                "https://opencode.ai/inference/go/v1/chat/completions",
            ),
            (
                OPENCODE_GO_CONNECTION_ID,
                "https://opencode.ai/inference/go/openai/v1/responses",
                "https://opencode.ai/inference/go/openai/v1/responses",
            ),
        ] {
            let built = transport
                .build_request(&request_for(connection_id, route))
                .unwrap();
            assert_eq!(built.method(), reqwest::Method::POST);
            assert_eq!(built.url().as_str(), expected_url);
            assert!(built.headers().contains_key("authorization"));
            assert_eq!(built.body().and_then(|b| b.as_bytes()), Some(&b"{}"[..]));
        }
    }

    #[test]
    fn rejects_wrong_connection_and_route_combinations() {
        let transport = ReqwestTransport::new(Arc::default()).unwrap();
        for (connection_id, route) in [
            (OPENCODE_GO_CONNECTION_ID, PRODUCTION_ROUTE),
            (API_KEY_CONNECTION_ID, CHAT_COMPLETIONS_ENDPOINT),
            (CHATGPT_CONNECTION_ID, CHAT_COMPLETIONS_ENDPOINT),
            ("unknown", PRODUCTION_ROUTE),
            ("unknown", CHAT_COMPLETIONS_ENDPOINT),
            ("", PRODUCTION_ROUTE),
            (
                OPENCODE_GO_CONNECTION_ID,
                "https://opencode.ai/inference/openai/v1/chat/completions",
            ),
            (
                OPENCODE_GO_CONNECTION_ID,
                "https://opencode.ai/inference/zen/v1/chat/completions",
            ),
            (
                OPENCODE_GO_CONNECTION_ID,
                "https://opencode.ai/inference/go/openai/v1/chat/completions/",
            ),
            (
                OPENCODE_GO_CONNECTION_ID,
                "https://opencode.ai/inference/go/openai/v1/chat/completions?stream=true",
            ),
            (OPENCODE_GO_CONNECTION_ID, "/openai/v1/chat/completions"),
        ] {
            let error = transport
                .build_request(&request_for(connection_id, route))
                .unwrap_err();
            assert_eq!(
                error,
                TransportError::failed(
                    "route_rejected",
                    "route is not permitted by the production transport"
                ),
                "connection {connection_id:?} with route {route:?} must be rejected"
            );
        }
    }

    #[test]
    fn a_configured_endpoint_reaches_its_own_url_and_nothing_else() {
        let endpoints = Endpoints::parse(
            r#"{
                "box": {"api": "openai-chat", "base_url": "http://box.local:8080/v1"},
                "other": {"api": "openai-chat", "base_url": "https://other.example/v1"}
            }"#,
        )
        .unwrap();
        let transport = ReqwestTransport::new(Arc::new(endpoints)).unwrap();
        let url = "http://box.local:8080/v1/chat/completions";
        let built = transport.build_request(&request_for("box", url)).unwrap();
        assert_eq!(built.url().as_str(), url);
        for (connection_id, route) in [
            ("other", url),
            (API_KEY_CONNECTION_ID, url),
            ("box", PRODUCTION_ROUTE),
            ("box", CHAT_COMPLETIONS_ENDPOINT),
            ("box", "http://box.local:8080/v1/models"),
        ] {
            let error = transport
                .build_request(&request_for(connection_id, route))
                .unwrap_err();
            assert_eq!(
                error,
                TransportError::failed(
                    "route_rejected",
                    "route is not permitted by the production transport"
                ),
                "{connection_id} must not reach {route}"
            );
        }
    }

    #[test]
    fn rejects_every_non_production_route() {
        let transport = ReqwestTransport::new(Arc::default()).unwrap();
        for route in [
            "",
            "/v1/chat/completions",
            "/v1/responses/extra",
            "/v1/responses?stream=true",
            "https://api.openai.com/v1/responses",
            "http://api.openai.com/v1/responses",
            "//api.openai.com/v1/responses",
            "/V1/RESPONSES",
        ] {
            let error = transport.build_request(&request(route)).unwrap_err();
            assert_eq!(
                error,
                TransportError::failed(
                    "route_rejected",
                    "route is not permitted by the production transport"
                ),
                "route {route:?} must be rejected"
            );
        }
    }

    #[test]
    fn invalid_header_value_is_rejected_without_echoing_it() {
        let transport = ReqwestTransport::new(Arc::default()).unwrap();
        let mut req = request(PRODUCTION_ROUTE);
        req.headers = vec![(
            "authorization".to_string(),
            "Bearer line1\nline2-secret".to_string(),
        )];
        let error = transport.build_request(&req).unwrap_err();
        assert_eq!(
            error,
            TransportError::failed("http_header_failed", "invalid request header")
        );
        assert!(!format!("{error:?}").contains("line2-secret"));
    }

    #[test]
    fn send_validation_failure_is_immediate() {
        // Route/connection rejection happens before any client
        // execution, so even the async entry point fails without
        // touching the network.
        let transport = ReqwestTransport::new(Arc::default()).unwrap();
        for req in [
            request("https://evil.example/v1/responses"),
            request_for(OPENCODE_GO_CONNECTION_ID, PRODUCTION_ROUTE),
            request_for(API_KEY_CONNECTION_ID, CHAT_COMPLETIONS_ENDPOINT),
        ] {
            let error = futures_util::FutureExt::now_or_never(transport.send(req))
                .expect("validation completes synchronously")
                .err()
                .unwrap();
            assert_eq!(
                error,
                TransportError::failed(
                    "route_rejected",
                    "route is not permitted by the production transport"
                )
            );
        }
    }

    /// Counting waker, to prove a pending body is actually woken by
    /// cancellation rather than merely re-checking a flag on poll.
    struct CountWake(std::sync::atomic::AtomicUsize);

    impl std::task::Wake for CountWake {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    #[test]
    fn cancelled_pending_body_registers_waker_and_wakes_on_cancel() {
        use std::task::Waker;

        let cancel = CancelToken::new();
        let mut body = std::pin::pin!(CancellableBody::new(
            Box::pin(futures_util::stream::pending::<
                Result<Vec<u8>, TransportError>,
            >()),
            cancel.clone(),
        ));
        let wake = Arc::new(CountWake(std::sync::atomic::AtomicUsize::new(0)));
        let waker = Waker::from(Arc::clone(&wake));
        let mut cx = Context::from_waker(&waker);

        // Silent peer: poll is pending, and no wake has fired yet.
        assert!(body.as_mut().poll_next(&mut cx).is_pending());
        assert_eq!(wake.0.load(std::sync::atomic::Ordering::SeqCst), 0);

        // Cancelling must wake the registered waker...
        cancel.cancel();
        assert!(
            wake.0.load(std::sync::atomic::Ordering::SeqCst) > 0,
            "cancel must wake the waker registered by poll_next"
        );

        // ...and the next poll reports Cancelled, then ends.
        assert_eq!(
            body.as_mut().poll_next(&mut cx),
            Poll::Ready(Some(Err(TransportError::Cancelled)))
        );
        assert_eq!(body.as_mut().poll_next(&mut cx), Poll::Ready(None));
    }
}
