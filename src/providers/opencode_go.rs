//! OpenCode Go discovery and native-protocol routing.
//!
//! Models come from the Go model list, with a bundled offline snapshot.
//! Chat Completions and Responses reuse the shared provider client; Messages
//! uses the Anthropic adapter. All routes stay under OpenCode Go billing,
//! carry a stable conversation header, and never fall back to pay-as-you-go.
//! DeepSeek-family chat models keep their thinking and reasoning replay rules.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use anyhow::Context as _;
use futures_util::{Stream, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::contracts::{CancelToken, ModelError, Pending, Request, Stop};
use crate::providers::effort::{EffortLevel, EffortSupport, NativeEffort};
use crate::providers::{
    ConnectionKind, DecodeSession, EncodedRequest, ProviderDecoder, RequestAuth, ResolvedModel,
    catalog::{OPENCODE_GO_CONNECTION_ID, OPENCODE_GO_PROVIDER},
    chat_completions::{
        ChatCompletionsDecoder, ChatSession, Dialect, EncodedHistory, encode_messages, encode_tools,
    },
    encode_json,
    endpoints::{Endpoint, EndpointDecoder},
    model_sizes,
};

/// Provider identity stamped onto replies and errors for this adapter.
pub const PROVIDER: &str = OPENCODE_GO_PROVIDER;

/// Catalog connection identity for the OpenCode Go subscription.
pub const CONNECTION_ID: &str = OPENCODE_GO_CONNECTION_ID;

/// The verified direct API model id for DeepSeek V4.1 Flash 1214 on
/// OpenCode Go's Chat Completions endpoint.
pub const DEEPSEEK_V4_1_FLASH_MODEL_ID: &str = "deepseek-v4.1-flash";

/// Exact Go-plan Chat Completions endpoint from the Console harness and
/// Go documentation. The pay-as-you-go endpoint is a different billing
/// plan and must not be substituted.
pub const CHAT_COMPLETIONS_ENDPOINT: &str =
    "https://opencode.ai/inference/go/openai/v1/chat/completions";

/// Required per-conversation session header. The value must remain
/// stable across every request in one conversation.
pub const SESSION_HEADER: &str = "x-opencode-session";

/// Default User-Agent; the Go docs require the calling agent to
/// identify itself rather than use a generic HTTP/SDK user agent.
pub const USER_AGENT: &str = concat!("mote/", env!("CARGO_PKG_VERSION"));

fn go_chat_headers(session_id: &str, user_agent: &str) -> Vec<(String, String)> {
    vec![
        ("content-type".to_string(), "application/json".to_string()),
        ("accept".to_string(), "text/event-stream".to_string()),
        (SESSION_HEADER.to_string(), session_id.to_string()),
        ("user-agent".to_string(), user_agent.to_string()),
    ]
}

/// Chat Completions body with DeepSeek `thinking` semantics. Used for every
/// DeepSeek-family model on OpenCode Go (`family` starting with `deepseek`).
fn deepseek_chat_body(
    resolved: &ResolvedModel,
    req: &Request,
) -> Result<Map<String, Value>, ModelError> {
    super::chat_completions::no_web_search(req)?;
    let model = resolved.model_id.clone();
    let tools = encode_tools(&req.tools)?;
    let native = &req.effort.native;
    let history = encode_messages(&req.input, resolved, fills_reasoning(native));
    let thinking = thinking_for(native, !tools.is_empty(), &history)?;

    let mut body = Map::new();
    body.insert("model".to_string(), Value::String(model));
    body.insert("stream".to_string(), Value::Bool(true));
    body.insert(
        "stream_options".to_string(),
        json!({ "include_usage": true }),
    );
    body.insert("messages".to_string(), Value::Array(history.messages));
    if !tools.is_empty() {
        body.insert("tools".to_string(), Value::Array(tools));
        body.insert("tool_choice".to_string(), Value::String("auto".into()));
    }
    if let Some(thinking) = thinking {
        body.insert("thinking".to_string(), thinking.body);
        if let Some(level) = thinking.reasoning_effort {
            body.insert(
                "reasoning_effort".to_string(),
                Value::String(level.to_string()),
            );
        }
    }
    Ok(body)
}

fn validate_session_id(value: &str) -> Result<(), ModelError> {
    if value.is_empty() || !value.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return Err(ModelError::with_code(
            Stop::Failed,
            "invalid_session_id",
            "OpenCode Go session id must be a non-empty visible ASCII token",
        ));
    }
    Ok(())
}

fn validate_user_agent(value: &str) -> Result<(), ModelError> {
    if value.trim().is_empty() || !value.bytes().all(|b| (0x20..=0x7e).contains(&b)) {
        return Err(ModelError::with_code(
            Stop::Failed,
            "invalid_user_agent",
            "OpenCode Go User-Agent must be non-empty visible ASCII",
        ));
    }
    Ok(())
}

/// The `thinking` body value and optional `reasoning_effort` for one request.
struct Thinking {
    body: Value,
    reasoning_effort: Option<&'static str>,
}

/// Whether this native effort sends thinking enabled, so every emitted
/// assistant turn must carry `reasoning_content` (filled with `""` when no
/// valid replay exists).
fn fills_reasoning(native: &NativeEffort) -> bool {
    match native {
        NativeEffort::Boolean(true) => true,
        NativeEffort::Level(level) => *level != EffortLevel::Off,
        NativeEffort::Omitted | NativeEffort::Boolean(false) | NativeEffort::Budget(_) => false,
    }
}

/// Decide the `thinking` field for one request.
///
/// * `Boolean(false)` and `Level(Off)`: thinking disabled.
/// * `Omitted`: tool-bearing requests keep the historical disabled mode
///   unless the history is safe for thinking; other requests send no field.
/// * `Level(_)` and `Boolean(true)`: thinking enabled. Turns without valid
///   replay were already filled with `""`, so the effort is never dropped.
/// * `Budget(_)` is not a DeepSeek control and is rejected.
fn thinking_for(
    native: &NativeEffort,
    tool_bearing: bool,
    history: &EncodedHistory,
) -> Result<Option<Thinking>, ModelError> {
    let disabled = Some(Thinking {
        body: json!({ "type": "disabled" }),
        reasoning_effort: None,
    });
    match native {
        NativeEffort::Omitted => {
            let safe = history.complete && history.replayed > 0;
            if tool_bearing && !safe {
                Ok(disabled)
            } else {
                Ok(None)
            }
        }
        NativeEffort::Boolean(false) | NativeEffort::Level(EffortLevel::Off) => Ok(disabled),
        NativeEffort::Boolean(true) => Ok(Some(Thinking {
            body: json!({ "type": "enabled" }),
            reasoning_effort: None,
        })),
        NativeEffort::Level(level) => Ok(Some(Thinking {
            body: json!({ "type": "enabled" }),
            reasoning_effort: Some(deepseek_effort(*level)),
        })),
        NativeEffort::Budget(_) => Err(ModelError::with_code(
            Stop::Failed,
            "unsupported_effort",
            "OpenCode Go accepts only off, low, high or max effort",
        )),
    }
}

/// DeepSeek's documented mapping: minimal aliases low; medium and xhigh
/// alias high.
fn deepseek_effort(level: EffortLevel) -> &'static str {
    match level {
        EffortLevel::Minimal | EffortLevel::Low => "low",
        EffortLevel::Medium | EffortLevel::High | EffortLevel::XHigh => "high",
        EffortLevel::Max => "max",
        // `Off` is handled by the caller; keep the mapping total.
        EffortLevel::Off => "low",
    }
}

// ---------------------------------------------------------------------------
// Discovery, catalog and per-model routing.
// ---------------------------------------------------------------------------

/// OpenCode Go's discovery endpoint (OpenAI-style model list).
pub const MODELS_ENDPOINT: &str = "https://opencode.ai/inference/go/v1/models";

const OPENAI_GO_BASE_URL: &str = "https://opencode.ai/inference/go/openai/v1";
const GO_URL_PREFIX: &str = "/inference/go/";

/// Wire protocol a Go model speaks natively.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GoProtocol {
    ChatCompletions,
    Responses,
    Messages,
}

impl GoProtocol {
    /// Every protocol Mote speaks, in the order used when a model does not
    /// name a usable recommendation.
    const ORDERED: [GoProtocol; 3] = [
        GoProtocol::ChatCompletions,
        GoProtocol::Responses,
        GoProtocol::Messages,
    ];

    /// The key of this protocol in a discovery item's `api` object.
    fn discovery_key(self) -> &'static str {
        match self {
            GoProtocol::ChatCompletions => "chat-completions",
            GoProtocol::Responses => "responses",
            GoProtocol::Messages => "messages",
        }
    }
}

/// Effort behavior of one Go model on its native protocol.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoEffortSpec {
    pub support: EffortSupport,
    /// Use DeepSeek's `thinking` object and `reasoning_content` pass-back.
    pub deepseek_thinking: bool,
}

/// One OpenCode Go chat model from discovery, cache, or the bundled snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoModelSpec {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub family: Option<String>,
    pub protocol: GoProtocol,
    pub base_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    pub images: bool,
    pub effort: GoEffortSpec,
}

fn level_from_api(value: &str) -> Option<EffortLevel> {
    match value {
        "none" => Some(EffortLevel::Off),
        "minimal" => Some(EffortLevel::Minimal),
        "low" => Some(EffortLevel::Low),
        "medium" => Some(EffortLevel::Medium),
        "high" => Some(EffortLevel::High),
        "xhigh" => Some(EffortLevel::XHigh),
        "max" => Some(EffortLevel::Max),
        _ => None,
    }
}

fn ordered_unique(levels: impl IntoIterator<Item = EffortLevel>) -> Vec<EffortLevel> {
    let present: Vec<EffortLevel> = levels.into_iter().collect();
    EffortLevel::ORDERED
        .into_iter()
        .filter(|level| present.contains(level))
        .collect()
}

fn support_of(levels: impl IntoIterator<Item = EffortLevel>) -> EffortSupport {
    EffortSupport::validated(ordered_unique(levels)).unwrap_or(EffortSupport::Unknown)
}

impl GoModelSpec {
    /// Normalize one `/v1/models` item, or `None` when it is not a chat model
    /// or speaks none of Mote's native protocols on the Go plan route.
    pub fn from_discovery(item: &Value) -> Option<GoModelSpec> {
        if item.get("type").and_then(Value::as_str) != Some("chat") {
            return None;
        }
        let apis = item.get("api")?.as_object()?;
        let offered = |protocol: &GoProtocol| apis.contains_key(protocol.discovery_key());
        let recommended = item
            .get("recommended_api")
            .and_then(Value::as_str)
            .and_then(|rec| {
                GoProtocol::ORDERED
                    .into_iter()
                    .find(|p| p.discovery_key() == rec)
            })
            .filter(offered);
        let protocol = recommended.or_else(|| GoProtocol::ORDERED.into_iter().find(offered))?;
        let key = protocol.discovery_key();
        if protocol == GoProtocol::ChatCompletions
            && apis
                .get(key)?
                .get("compatibility")
                .and_then(|value| value.get("reasoning_field"))
                .and_then(Value::as_str)
                .is_some_and(|field| !["reasoning_content", "reasoning"].contains(&field))
        {
            return None;
        }
        let base_url = apis.get(key)?.get("base_url")?.as_str()?;
        validate_go_base_url(base_url).ok()?;
        let base_url = base_url.trim_end_matches('/').to_string();

        let limit = item.get("limit").and_then(Value::as_object);
        let context_window = limit
            .and_then(|limit| limit.get("context"))
            .and_then(Value::as_u64)
            .and_then(|v| usize::try_from(v).ok())
            .filter(|window| *window > 0);
        let max_output_tokens = limit
            .and_then(|limit| limit.get("output"))
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .filter(|output| {
                *output > 0 && context_window.is_none_or(|window| (*output as usize) < window)
            });
        let images = item
            .get("modalities")
            .and_then(|m| m.get("input"))
            .and_then(Value::as_array)
            .is_some_and(|inputs| {
                inputs
                    .iter()
                    .filter_map(Value::as_str)
                    .any(|input| input == "image" || input.starts_with("image/"))
            });

        let reasoning = item
            .get("capabilities")
            .and_then(|c| c.get("reasoning"))
            .cloned()
            .unwrap_or(Value::Null);
        let family = item
            .get("family")
            .and_then(Value::as_str)
            .map(str::to_string);
        let family_prefix = family.as_deref().unwrap_or("");
        let deepseek_thinking =
            protocol == GoProtocol::ChatCompletions && family_prefix.starts_with("deepseek");
        let raw_effort: Vec<String> = reasoning
            .get("effort")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let mapped = ordered_unique(raw_effort.iter().filter_map(|s| level_from_api(s)));
        let has_none = raw_effort.iter().any(|s| s == "none");
        let toggle = reasoning.get("toggle").and_then(Value::as_bool) == Some(true);

        let support = if reasoning.get("supported").and_then(Value::as_bool) == Some(false) {
            EffortSupport::Unsupported
        } else {
            match protocol {
                GoProtocol::ChatCompletions if deepseek_thinking => {
                    let rest: Vec<_> = mapped
                        .into_iter()
                        .filter(|l| *l != EffortLevel::Off)
                        .collect();
                    support_of(std::iter::once(EffortLevel::Off).chain(rest))
                }
                GoProtocol::ChatCompletions | GoProtocol::Responses => {
                    // `Off` is only offered when the model accepts `reasoning_effort: "none"`.
                    let levels: Vec<_> = mapped
                        .into_iter()
                        .filter(|l| *l != EffortLevel::Off || has_none)
                        .collect();
                    support_of(levels)
                }
                GoProtocol::Messages => {
                    // `endpoint_effort`/`budget` never sends `minimal` on Anthropic.
                    let non_minimal: Vec<_> = mapped
                        .into_iter()
                        .filter(|l| *l != EffortLevel::Minimal)
                        .collect();
                    if non_minimal.is_empty() {
                        EffortSupport::Unknown
                    } else if toggle || non_minimal.contains(&EffortLevel::Off) {
                        let rest: Vec<_> = non_minimal
                            .into_iter()
                            .filter(|l| *l != EffortLevel::Off)
                            .collect();
                        support_of(std::iter::once(EffortLevel::Off).chain(rest))
                    } else {
                        support_of(non_minimal)
                    }
                }
            }
        };

        let spec = GoModelSpec {
            id: item.get("id")?.as_str()?.to_string(),
            family,
            protocol,
            base_url,
            context_window,
            max_output_tokens,
            images,
            effort: GoEffortSpec {
                support,
                deepseek_thinking,
            },
        };
        spec.is_valid_base().then_some(spec)
    }

    /// Fallback spec for an `opencode-go:MODEL_ID` the catalog cache missed:
    /// OpenAI Chat Completions, provider-default effort, known size if any.
    pub fn unlisted(model_id: &str) -> GoModelSpec {
        Self {
            id: model_id.to_string(),
            family: None,
            protocol: GoProtocol::ChatCompletions,
            base_url: OPENAI_GO_BASE_URL.to_string(),
            context_window: model_sizes::window_for(CONNECTION_ID, model_id),
            max_output_tokens: None,
            images: false,
            effort: GoEffortSpec {
                support: EffortSupport::Unknown,
                deepseek_thinking: false,
            },
        }
    }

    pub(crate) fn is_valid_base(&self) -> bool {
        !self.id.is_empty()
            && !self.id.contains(char::is_whitespace)
            && validate_go_base_url(&self.base_url).is_ok()
            && self.context_window.is_none_or(|window| window > 0)
            && self.max_output_tokens.is_none_or(|output| {
                output > 0
                    && self
                        .context_window
                        .is_none_or(|window| (output as usize) < window)
            })
    }
}

fn parse_models_value(value: &Value) -> Vec<GoModelSpec> {
    let list = value
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| value.as_array());
    let mut by_id: BTreeMap<String, GoModelSpec> = BTreeMap::new();
    if let Some(list) = list {
        for item in list {
            if let Some(spec) = GoModelSpec::from_discovery(item) {
                by_id.entry(spec.id.clone()).or_insert(spec);
            }
        }
    }
    by_id.into_values().collect()
}

fn parse_models_text(text: &[u8]) -> anyhow::Result<Vec<GoModelSpec>> {
    let value: Value = serde_json::from_slice(text).context("parsing OpenCode Go model list")?;
    Ok(parse_models_value(&value))
}

fn bundled_specs() -> Vec<GoModelSpec> {
    let specs: Vec<GoModelSpec> = serde_json::from_str(include_str!("opencode_go_models.json"))
        .expect("bundled opencode_go_models.json is valid");
    specs.into_iter().filter(|s| s.is_valid_base()).collect()
}

fn specs_map(specs: Vec<GoModelSpec>) -> BTreeMap<String, GoModelSpec> {
    specs.into_iter().map(|s| (s.id.clone(), s)).collect()
}

/// Shared OpenCode Go model catalog: bundled offline baseline, optionally
/// backed by a cached discovery snapshot that refreshes replace. Clones
/// share the same state, so every holder of an `Endpoints` sees updates.
#[derive(Clone)]
pub struct GoCatalog {
    models: Arc<RwLock<BTreeMap<String, GoModelSpec>>>,
}

impl Default for GoCatalog {
    fn default() -> Self {
        Self::bundled()
    }
}

impl std::fmt::Debug for GoCatalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GoCatalog")
            .field("models", &self.specs().len())
            .finish_non_exhaustive()
    }
}

impl PartialEq for GoCatalog {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.models, &other.models) || self.specs() == other.specs()
    }
}

impl Eq for GoCatalog {}

impl GoCatalog {
    pub fn bundled() -> GoCatalog {
        Self::from_specs(bundled_specs())
    }

    /// An independent catalog snapshot, used to pin a prepared route's effort.
    pub fn from_specs(specs: Vec<GoModelSpec>) -> GoCatalog {
        GoCatalog {
            models: Arc::new(RwLock::new(specs_map(
                specs
                    .into_iter()
                    .filter(GoModelSpec::is_valid_base)
                    .collect(),
            ))),
        }
    }

    pub fn lookup(&self, model_id: &str) -> Option<GoModelSpec> {
        self.models.read().unwrap().get(model_id).cloned()
    }

    /// Every known Go model, sorted by ID.
    pub fn specs(&self) -> Vec<GoModelSpec> {
        self.models.read().unwrap().values().cloned().collect()
    }

    pub fn spec_or_unlisted(&self, model_id: &str) -> GoModelSpec {
        self.lookup(model_id)
            .unwrap_or_else(|| GoModelSpec::unlisted(model_id))
    }

    /// Install the persisted discovery catalog, or the bundled snapshot
    /// when no usable cache is present. Persistence and generation checks
    /// belong to `ProviderSettings`' shared catalog refresh lifecycle.
    pub(crate) fn replace(&self, specs: Vec<GoModelSpec>) {
        let valid: Vec<_> = specs
            .into_iter()
            .filter(GoModelSpec::is_valid_base)
            .collect();
        *self.models.write().unwrap() = specs_map(if valid.is_empty() {
            bundled_specs()
        } else {
            valid
        });
    }
}

/// Source of OpenCode Go's chat model list (injected in tests; HTTP in
/// production so offline tests never contact `opencode.ai`).
pub trait GoModelDiscovery: Send + Sync {
    fn fetch<'a>(
        &'a self,
        key: Option<String>,
        cancel: CancelToken,
    ) -> Pending<'a, anyhow::Result<Vec<GoModelSpec>>>;
}

/// Discovery stub that performs no I/O and returns an empty list (offline tests).
pub struct NoopGoDiscovery;

impl GoModelDiscovery for NoopGoDiscovery {
    fn fetch<'a>(
        &'a self,
        _key: Option<String>,
        _cancel: CancelToken,
    ) -> Pending<'a, anyhow::Result<Vec<GoModelSpec>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

/// Largest model list accepted, in bytes. A longer body is refused, not cut.
const MODEL_LIST_LIMIT: usize = 16 * 1024 * 1024;

/// Collects a model list body, refusing it once it is known to be over
/// `limit`: from the declared length before any chunk is read, or as soon
/// as a chunk would take the collected bytes past it. A refused body is
/// never parsed, so a truncated list cannot replace the bundled one.
async fn read_model_list<B, E, S>(
    declared: Option<u64>,
    chunks: S,
    limit: usize,
) -> anyhow::Result<Vec<u8>>
where
    B: AsRef<[u8]>,
    E: std::error::Error + Send + Sync + 'static,
    S: Stream<Item = Result<B, E>>,
{
    anyhow::ensure!(
        !declared.is_some_and(|len| len > limit as u64),
        "OpenCode Go model list too large"
    );
    let mut chunks = std::pin::pin!(chunks);
    let mut collected = Vec::new();
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk.context("reading OpenCode Go model list")?;
        let chunk = chunk.as_ref();
        anyhow::ensure!(
            collected.len() + chunk.len() <= limit,
            "OpenCode Go model list too large"
        );
        collected.extend_from_slice(chunk);
    }
    Ok(collected)
}

/// Production discovery against `https://opencode.ai/inference/go/v1/models`.
pub struct HttpGoDiscovery;

impl GoModelDiscovery for HttpGoDiscovery {
    fn fetch<'a>(
        &'a self,
        key: Option<String>,
        cancel: CancelToken,
    ) -> Pending<'a, anyhow::Result<Vec<GoModelSpec>>> {
        Box::pin(async move {
            let client = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(std::time::Duration::from_secs(30))
                .build()?;
            let fetch = async move {
                let mut request = client
                    .get(MODELS_ENDPOINT)
                    .header("user-agent", USER_AGENT)
                    .header("accept", "application/json");
                if let Some(key) = key.as_deref().map(str::trim).filter(|key| !key.is_empty()) {
                    request = request.bearer_auth(key);
                }
                let response = request
                    .send()
                    .await
                    .context("requesting OpenCode Go models")?
                    .error_for_status()
                    .context("OpenCode Go model list returned an error status")?;
                let declared = response.content_length();
                let bytes =
                    read_model_list(declared, response.bytes_stream(), MODEL_LIST_LIMIT).await?;
                parse_models_text(&bytes)
            };
            tokio::select! {
                biased;
                _ = cancel.cancelled() => Err(anyhow::anyhow!("cancelled")),
                result = fetch => result,
            }
        })
    }
}

/// Strict billing boundary for a Go base URL: `https://opencode.ai` on
/// default port, no credentials/query/fragment, path (after URL
/// normalization, so `/inference/go/../v1` fails) under `/inference/go/`.
pub fn validate_go_base_url(raw: &str) -> anyhow::Result<reqwest::Url> {
    let url = reqwest::Url::parse(raw).context("base_url is not a valid URL")?;
    anyhow::ensure!(url.scheme() == "https", "Go base_url must use https");
    anyhow::ensure!(
        url.host_str() == Some("opencode.ai"),
        "Go base_url host must be opencode.ai"
    );
    anyhow::ensure!(
        url.port().is_none(),
        "Go base_url must use the default port"
    );
    anyhow::ensure!(
        url.username().is_empty() && url.password().is_none(),
        "Go base_url must not carry credentials"
    );
    anyhow::ensure!(
        url.query().is_none() && url.fragment().is_none(),
        "Go base_url must not carry a query or fragment"
    );
    anyhow::ensure!(
        !url.path().contains('%'),
        "Go base_url must not contain escaped path segments"
    );
    anyhow::ensure!(
        url.path().starts_with(GO_URL_PREFIX),
        "Go base_url must be under /inference/go/"
    );
    Ok(url)
}

/// Whether a full request route is a permitted OpenCode Go chat/responses URL.
pub fn is_allowed_go_route(raw: &str) -> bool {
    let Ok(url) = validate_go_base_url(raw) else {
        return false;
    };
    url.path().ends_with("/chat/completions") || url.path().ends_with("/responses")
}

fn validate_go_connection(resolved: &ResolvedModel) -> Result<(), ModelError> {
    if resolved.provider != PROVIDER {
        return Err(ModelError::with_code(
            Stop::Failed,
            "unsupported_provider",
            "OpenCode Go adapter requires the opencode-go provider",
        ));
    }
    if resolved.connection_id != CONNECTION_ID {
        return Err(ModelError::with_code(
            Stop::Failed,
            "unsupported_connection",
            "OpenCode Go adapter requires the opencode-go connection",
        ));
    }
    if resolved.kind != ConnectionKind::ApiKey {
        return Err(ModelError::with_code(
            Stop::Failed,
            "unsupported_connection_kind",
            "OpenCode Go requires an API-key connection",
        ));
    }
    Ok(())
}

fn invalid_go_route_error() -> ModelError {
    ModelError::with_code(
        Stop::Failed,
        "unsupported_route",
        "route is not an OpenCode Go plan endpoint",
    )
}

/// Decoder for OpenCode Go's `chat-completions` and `responses` models,
/// chosen per model from the [`GoCatalog`]. (`messages` models use
/// `AnthropicGenaiModel` instead.) DeepSeek-family chat models keep
/// DeepSeek thinking semantics; other chat models send `reasoning_effort`
/// and use the compatible Chat Completions stream dialect.
#[derive(Clone, Debug)]
pub struct OpenCodeGoDecoder {
    spec: GoModelSpec,
    session_id: String,
    user_agent: String,
}

impl OpenCodeGoDecoder {
    pub fn new(spec: GoModelSpec, session_id: impl Into<String>) -> OpenCodeGoDecoder {
        OpenCodeGoDecoder {
            spec,
            session_id: session_id.into(),
            user_agent: USER_AGENT.to_string(),
        }
    }

    pub fn with_user_agent(mut self, user_agent: impl Into<String>) -> Self {
        self.user_agent = user_agent.into();
        self
    }
}

impl ProviderDecoder for OpenCodeGoDecoder {
    fn encode(
        &self,
        resolved: &ResolvedModel,
        req: &Request,
    ) -> Result<EncodedRequest, ModelError> {
        validate_go_connection(resolved)?;
        super::chat_completions::no_web_search(req)?;
        validate_session_id(&self.session_id)?;
        validate_user_agent(&self.user_agent)?;
        if resolved.model_id.trim().is_empty() {
            return Err(ModelError::with_code(
                Stop::Failed,
                "invalid_model",
                "resolved model id is empty",
            ));
        }
        if self.spec.id != resolved.model_id {
            return Err(ModelError::with_code(
                Stop::Failed,
                "unsupported_model",
                "selected Go metadata does not match the resolved model",
            ));
        }
        match self.spec.protocol {
            GoProtocol::Responses => {
                let endpoint = Endpoint::for_go(&self.spec, &self.session_id)
                    .map_err(|_| invalid_go_route_error())?;
                EndpointDecoder::new(endpoint).encode(resolved, req)
            }
            GoProtocol::ChatCompletions => {
                let route = format!(
                    "{}/chat/completions",
                    self.spec.base_url.trim_end_matches('/')
                );
                if !is_allowed_go_route(&route) {
                    return Err(invalid_go_route_error());
                }
                let body = if self.spec.effort.deepseek_thinking {
                    let mut body = deepseek_chat_body(resolved, req)?;
                    if let Some(tokens) = self.spec.max_output_tokens {
                        body.insert("max_tokens".to_string(), tokens.into());
                    }
                    body
                } else {
                    ChatCompletionsDecoder::encode_body(resolved, req, self.spec.max_output_tokens)?
                };
                Ok(EncodedRequest {
                    route,
                    headers: go_chat_headers(&self.session_id, &self.user_agent),
                    auth: RequestAuth::Bearer,
                    body: encode_json(body)?,
                })
            }
            GoProtocol::Messages => Err(ModelError::with_code(
                Stop::Failed,
                "unsupported_decoder",
                "OpenCode Go messages models use the Anthropic adapter",
            )),
        }
    }

    fn session(&self, resolved: &ResolvedModel) -> Box<dyn DecodeSession> {
        match self.spec.protocol {
            GoProtocol::Responses => super::openai::OpenAiDecoder::new().session(resolved),
            GoProtocol::ChatCompletions if self.spec.effort.deepseek_thinking => {
                Box::new(ChatSession::new(resolved, Dialect::Strict))
            }
            GoProtocol::ChatCompletions | GoProtocol::Messages => {
                Box::new(ChatSession::new(resolved, Dialect::Compatible))
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Offline tests.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::sync::Arc;

    use serde_json::json;

    use crate::contracts::{
        Availability, Call, CancelToken, Definition, Entry, ExtensionEntry, Limits, Message, Model,
        Outcome, Preview, ProviderReplay, Reply, Status, ToolPreview, Usage,
    };
    use crate::providers::effort::{EffortChoice, ResolvedEffort};
    use crate::providers::{
        Credential, ExpectedRequest, FixtureTransport, ProviderClient, SessionUpdate,
        StaticCatalog, StaticCredentialSource,
    };

    const MODEL_ID: &str = DEEPSEEK_V4_1_FLASH_MODEL_ID;

    mod model_list {
        use super::*;
        use std::cell::Cell;
        use std::io;
        use std::task::Poll;

        use futures_util::stream;

        type Chunk = Result<Vec<u8>, io::Error>;

        #[tokio::test]
        async fn declared_length_over_the_limit_is_refused_without_polling() {
            let polls = Cell::new(0);
            let chunks = stream::poll_fn(|_| {
                polls.set(polls.get() + 1);
                Poll::Ready(Some(Ok::<_, io::Error>(b"[]".to_vec())))
            });
            let error = read_model_list(Some(9), chunks, 8)
                .await
                .expect_err("declared length over the limit");
            assert_eq!(format!("{error:#}"), "OpenCode Go model list too large");
            assert_eq!(polls.get(), 0, "no chunk is read");
        }

        #[tokio::test]
        async fn body_of_exactly_the_limit_is_accepted() {
            let chunks = stream::iter(vec![
                Ok::<_, io::Error>(b"abcd".to_vec()),
                Ok(b"efgh".to_vec()),
            ]);
            let bytes = read_model_list(Some(8), chunks, 8)
                .await
                .expect("a body at the limit is read");
            assert_eq!(bytes, b"abcdefgh");

            let chunks = stream::iter(vec![
                Ok::<_, io::Error>(b"abcd".to_vec()),
                Ok(b"efgh".to_vec()),
            ]);
            let bytes = read_model_list(None, chunks, 8)
                .await
                .expect("an undeclared body at the limit is read");
            assert_eq!(bytes, b"abcdefgh");
        }

        #[tokio::test]
        async fn one_byte_over_is_refused_even_when_the_stream_then_stays_pending() {
            let chunks = stream::iter(vec![
                Ok::<_, io::Error>(b"abcd".to_vec()),
                Ok(b"efghi".to_vec()),
            ])
            .chain(stream::pending::<Chunk>());
            let error = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                read_model_list(None, chunks, 8),
            )
            .await
            .expect("an over-limit chunk ends the read")
            .expect_err("one byte over the limit");
            assert_eq!(format!("{error:#}"), "OpenCode Go model list too large");
        }

        #[tokio::test]
        async fn read_error_keeps_its_context() {
            let chunks = stream::iter(vec![
                Ok::<_, io::Error>(b"[]".to_vec()),
                Err(io::Error::other("connection reset")),
            ]);
            let error = read_model_list(None, chunks, 8)
                .await
                .expect_err("a read error fails the read");
            let text = format!("{error:#}");
            assert!(
                text.starts_with("reading OpenCode Go model list: "),
                "{text}"
            );
            assert!(text.contains("connection reset"), "{text}");
        }
    }

    #[test]
    fn discovery_filters_protocols_and_preserves_model_metadata() {
        // Curated from Go discovery on 2026-12-29, without credentials.
        let models = parse_models_text(&fixture("models.json")).unwrap();
        assert_eq!(models.len(), 7);
        let catalog = GoCatalog::from_specs(models.clone());
        for id in [
            "gemini-4-argon",
            "iceman-contributor-free",
            "text-embedding-3-small",
            "jev-1.14",
        ] {
            assert!(catalog.lookup(id).is_none(), "{id}");
        }
        for model in models {
            assert_eq!(Some(model.clone()), GoCatalog::bundled().lookup(&model.id));
        }
        let gpt = catalog.lookup("gpt-6-luna").unwrap();
        assert_eq!(gpt.protocol, GoProtocol::Responses);
        assert!(gpt.images);
        assert!(gpt.context_window.unwrap() > model_sizes::DEFAULT_CAP);
        assert_eq!(
            catalog.lookup("claude-haiku-5-5").unwrap().protocol,
            GoProtocol::Messages
        );
        assert_eq!(
            catalog.lookup("longcat-2.5").unwrap().effort.support,
            EffortSupport::Unknown
        );
        assert_eq!(
            catalog.lookup("minimax-m3").unwrap().effort.support,
            EffortSupport::Unknown
        );
    }

    #[test]
    fn discovery_selects_supported_protocols_and_sanitizes_limits() {
        let mut model = json!({
            "id": "model", "type": "chat", "recommended_api": "responses",
            "api": {
                "chat-completions": {"base_url": OPENAI_GO_BASE_URL},
                "responses": {"base_url": OPENAI_GO_BASE_URL}
            },
            "limit": {"context": 2000000, "output": 2000000},
            "capabilities": {"reasoning": {"supported": false}}
        });
        let spec = GoModelSpec::from_discovery(&model).unwrap();
        assert_eq!(spec.protocol, GoProtocol::Responses);
        assert_eq!(spec.context_window, Some(2000000));
        assert_eq!(spec.max_output_tokens, None);
        assert_eq!(spec.effort.support, EffortSupport::Unsupported);
        model["limit"]["output"] = json!(1024);
        assert_eq!(
            GoModelSpec::from_discovery(&model)
                .unwrap()
                .max_output_tokens,
            Some(1024)
        );
        model["limit"] = json!({"context": 0, "output": 0});
        let spec = GoModelSpec::from_discovery(&model).unwrap();
        assert_eq!((spec.context_window, spec.max_output_tokens), (None, None));
        model["id"] = json!("bad model");
        assert!(GoModelSpec::from_discovery(&model).is_none());
        assert!(parse_models_text(b"not json").is_err());
    }

    #[test]
    fn discovery_picks_protocol_by_recommendation_then_fallback_order() {
        let all = ["chat-completions", "responses", "messages"];
        let item = |recommended: Option<&str>, apis: &[&str], reasoning_field: Option<&str>| {
            let mut item = json!({"id": "model", "type": "chat", "api": {}});
            if let Some(rec) = recommended {
                item["recommended_api"] = json!(rec);
            }
            for api in apis {
                let mut entry = json!({"base_url": OPENAI_GO_BASE_URL});
                if let Some(field) = reasoning_field {
                    entry["compatibility"] = json!({"reasoning_field": field});
                }
                item["api"][*api] = entry;
            }
            item
        };
        struct ProtocolCase<'a> {
            recommended: Option<&'a str>,
            apis: &'a [&'a str],
            reasoning_field: Option<&'a str>,
            expected: Option<GoProtocol>,
        }
        let cases = [
            ProtocolCase {
                recommended: Some("responses"),
                apis: &all,
                reasoning_field: None,
                expected: Some(GoProtocol::Responses),
            },
            ProtocolCase {
                recommended: Some("messages"),
                apis: &all,
                reasoning_field: None,
                expected: Some(GoProtocol::Messages),
            },
            ProtocolCase {
                recommended: Some("chat-completions"),
                apis: &all,
                reasoning_field: None,
                expected: Some(GoProtocol::ChatCompletions),
            },
            // A recommendation the item does not offer falls back in order.
            ProtocolCase {
                recommended: Some("messages"),
                apis: &["chat-completions", "responses"],
                reasoning_field: None,
                expected: Some(GoProtocol::ChatCompletions),
            },
            ProtocolCase {
                recommended: Some("responses"),
                apis: &["messages"],
                reasoning_field: None,
                expected: Some(GoProtocol::Messages),
            },
            // Unknown or missing recommendations fall back in order.
            ProtocolCase {
                recommended: Some("legacy"),
                apis: &["responses", "messages"],
                reasoning_field: None,
                expected: Some(GoProtocol::Responses),
            },
            ProtocolCase {
                recommended: None,
                apis: &["messages", "responses"],
                reasoning_field: None,
                expected: Some(GoProtocol::Responses),
            },
            ProtocolCase {
                recommended: None,
                apis: &["messages"],
                reasoning_field: None,
                expected: Some(GoProtocol::Messages),
            },
            // Nothing supported gives no model.
            ProtocolCase {
                recommended: None,
                apis: &["legacy"],
                reasoning_field: None,
                expected: None,
            },
            ProtocolCase {
                recommended: Some("legacy"),
                apis: &["legacy"],
                reasoning_field: None,
                expected: None,
            },
            // Reasoning fields are checked only for a selected Chat Completions protocol.
            ProtocolCase {
                recommended: Some("chat-completions"),
                apis: &["chat-completions"],
                reasoning_field: Some("reasoning"),
                expected: Some(GoProtocol::ChatCompletions),
            },
            ProtocolCase {
                recommended: Some("chat-completions"),
                apis: &["chat-completions"],
                reasoning_field: Some("reasoning_content"),
                expected: Some(GoProtocol::ChatCompletions),
            },
            ProtocolCase {
                recommended: Some("chat-completions"),
                apis: &["chat-completions"],
                reasoning_field: Some("mystery"),
                expected: None,
            },
            ProtocolCase {
                recommended: Some("responses"),
                apis: &["chat-completions", "responses"],
                reasoning_field: Some("mystery"),
                expected: Some(GoProtocol::Responses),
            },
            ProtocolCase {
                recommended: Some("messages"),
                apis: &["messages"],
                reasoning_field: Some("mystery"),
                expected: Some(GoProtocol::Messages),
            },
        ];
        for case in cases {
            let item = item(case.recommended, case.apis, case.reasoning_field);
            let selected = GoModelSpec::from_discovery(&item).map(|spec| spec.protocol);
            assert_eq!(selected, case.expected, "{item}");
        }
    }

    #[test]
    fn discovery_and_encoding_refuse_other_billing_routes() {
        for url in [
            "https://opencode.ai/inference/openai/v1",
            "https://opencode.ai/inference/go",
            "https://opencode.ai/inference/go/../openai/v1",
            "https://opencode.ai/inference/go/%2f../openai/v1",
            "https://opencode.ai.evil.test/inference/go/v1",
            "http://opencode.ai/inference/go/v1",
            "https://opencode.ai:8443/inference/go/v1",
            "https://key@opencode.ai/inference/go/v1",
            "https://opencode.ai/inference/go/v1?key=bad",
            "https://opencode.ai/inference/go/v1#fragment",
        ] {
            assert!(validate_go_base_url(url).is_err(), "{url}");
            let item = json!({"id": "model", "type": "chat", "api": {"chat-completions": {"base_url": url}}});
            assert!(GoModelSpec::from_discovery(&item).is_none(), "{url}");
        }
    }

    #[test]
    fn non_deepseek_chat_sends_only_supported_native_effort() {
        let spec = GoCatalog::bundled().lookup("glm-5.3").unwrap();
        let route =
            crate::providers::EffortRoute::OpenCodeGo(GoCatalog::from_specs(vec![spec.clone()]));
        let mut resolved = resolved(ConnectionKind::ApiKey);
        resolved.model_id = spec.id.clone();
        let mut req = request();
        req.model = spec.id.clone();
        req.effort = route
            .resolve_explicit(&spec.id, EffortChoice::Level(EffortLevel::High))
            .unwrap();
        let decoder = OpenCodeGoDecoder::new(spec, "session");
        let encoded = decoder.encode(&resolved, &req).unwrap();
        let body: Value = serde_json::from_slice(&encoded.body).unwrap();
        assert_eq!(body["reasoning_effort"], "high");
        assert!(body.get("thinking").is_none());
        req.effort = ResolvedEffort::default();
        let body: Value =
            serde_json::from_slice(&decoder.encode(&resolved, &req).unwrap().body).unwrap();
        assert!(body.get("reasoning_effort").is_none());
        assert!(body.get("thinking").is_none());
    }

    #[test]
    fn responses_and_unlisted_models_use_native_go_routes() {
        for spec in [
            GoCatalog::bundled().lookup("gpt-6-luna").unwrap(),
            GoModelSpec::unlisted("future-chat"),
        ] {
            let mut resolved = resolved(ConnectionKind::ApiKey);
            resolved.model_id = spec.id.clone();
            let mut req = request();
            req.model = spec.id.clone();
            let decoder = OpenCodeGoDecoder::new(spec.clone(), "stable-session");
            let encoded = decoder.encode(&resolved, &req).unwrap();
            assert!(is_allowed_go_route(&encoded.route));
            let body: Value = serde_json::from_slice(&encoded.body).unwrap();
            assert_eq!(body["model"], spec.id);
            assert!(body.get("thinking").is_none());
            assert!(body.get("reasoning_effort").is_none());
            assert!(
                encoded
                    .headers
                    .iter()
                    .any(|(name, value)| name == SESSION_HEADER && value == "stable-session")
            );
            if spec.protocol == GoProtocol::Responses {
                assert!(encoded.route.ends_with("/responses"));
                assert!(body.get("input").is_some());
                assert!(body.get("messages").is_none());
                let mut session = decoder.session(&resolved);
                assert!(matches!(session.push(b"event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[]}}\n\n", &|_| {}), SessionUpdate::Completed(_)));
            } else {
                assert!(encoded.route.ends_with("/chat/completions"));
                assert_eq!(spec.effort.support, EffortSupport::Unknown);
                assert!(body.get("messages").is_some());
            }
        }
    }

    fn deepseek_decoder(session: &str) -> OpenCodeGoDecoder {
        OpenCodeGoDecoder::new(
            GoCatalog::bundled().spec_or_unlisted(DEEPSEEK_V4_1_FLASH_MODEL_ID),
            session,
        )
    }

    fn resolved(kind: ConnectionKind) -> ResolvedModel {
        ResolvedModel {
            effort_support: Default::default(),
            alias: "go".to_string(),
            model_id: MODEL_ID.to_string(),
            connection_id: CONNECTION_ID.to_string(),
            kind,
            provider: PROVIDER.to_string(),
            limits: Limits {
                window: 128_000,
                reserve: 4_000,
                framing: 200,
            },
        }
    }

    fn request() -> Request {
        Request {
            web_search: false,
            effort: Default::default(),
            model: MODEL_ID.to_string(),
            connection: CONNECTION_ID.to_string(),
            input: vec![
                Message::Instruction("sys one".to_string()),
                Message::Instruction(String::new()),
                Message::Instruction("sys two".to_string()),
                Message::Conversation(Entry::User("hi".into())),
                Message::Conversation(Entry::Assistant(Reply {
                    thinking: String::new(),
                    sources: Vec::new(),
                    effort: None,
                    replay: None,
                    text: "Checking.".to_string(),
                    calls: vec![Call {
                        id: "call_read_1".to_string(),
                        name: "read".to_string(),
                        args: "{\"path\":\"a.txt\"}".to_string(),
                    }],
                    usage: None,
                    metadata: None,
                })),
                Message::Conversation(Entry::Tool(Outcome::new(
                    "call_read_1",
                    Status::Succeeded,
                    "file body",
                ))),
                Message::Conversation(Entry::Extension(ExtensionEntry {
                    owner: "test".to_string(),
                    kind: "bookkeeping".to_string(),
                    payload: json!({"hidden": true}),
                })),
                Message::Conversation(Entry::Assistant(Reply {
                    thinking: String::new(),
                    sources: Vec::new(),
                    effort: None,
                    replay: None,
                    text: "done".to_string(),
                    calls: vec![],
                    usage: None,
                    metadata: None,
                })),
            ],
            tools: vec![Definition {
                description: String::new(),
                name: "read".to_string(),
                schema: "{\"type\":\"object\",\"properties\":{\"path\":{\"type\":\"string\"}}}"
                    .to_string(),
                availability: Availability::Everywhere,
            }],
        }
    }

    fn fixture(name: &str) -> Vec<u8> {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/data/opencode_go")
            .join(name);
        std::fs::read(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
    }

    fn feed(
        session: &mut Box<dyn DecodeSession>,
        bytes: &[u8],
        chunk: usize,
    ) -> (SessionUpdate, Vec<Preview>) {
        let previews = RefCell::new(Vec::new());
        let mut update = SessionUpdate::Pending;
        for piece in bytes.chunks(chunk.max(1)) {
            update = session.push(piece, &|preview| previews.borrow_mut().push(preview));
            if !matches!(update, SessionUpdate::Pending) {
                break;
            }
        }
        (update, previews.into_inner())
    }

    fn stopped(update: SessionUpdate) -> ModelError {
        match update {
            SessionUpdate::Stopped(error) => error,
            other => panic!("expected Stopped, got {other:?}"),
        }
    }

    fn completed(update: SessionUpdate) -> Reply {
        match update {
            SessionUpdate::Completed(reply) => reply,
            other => panic!("expected Completed, got {other:?}"),
        }
    }

    fn error_text(error: &ModelError) -> &str {
        error.message.as_deref().unwrap_or("")
    }

    #[test]
    fn a_web_search_is_refused_before_sending() {
        for spec in GoCatalog::bundled().specs() {
            let mut searching = request();
            searching.model = spec.id.clone();
            searching.web_search = true;
            let mut resolved = resolved(ConnectionKind::ApiKey);
            resolved.model_id = spec.id.clone();
            let error = OpenCodeGoDecoder::new(spec, "session")
                .encode(&resolved, &searching)
                .expect_err("no search here");
            assert_eq!(error.code.as_deref(), Some("web_search_unsupported"));
        }
    }

    #[test]
    fn encode_go_chat_completions_preserves_history_and_tools() {
        let decoder = deepseek_decoder("ses_stable_123");
        let mut req = request();
        // The OpenCode/Pi selection prefix is never sent as the model id;
        // the resolved direct model id is authoritative.
        req.model = "opencode-go/deepseek-v4.1-flash".to_string();
        let encoded = decoder
            .encode(&resolved(ConnectionKind::ApiKey), &req)
            .expect("encode");
        assert_eq!(encoded.route, CHAT_COMPLETIONS_ENDPOINT);
        assert_eq!(
            encoded.headers,
            vec![
                ("content-type".to_string(), "application/json".to_string()),
                ("accept".to_string(), "text/event-stream".to_string()),
                (
                    "x-opencode-session".to_string(),
                    "ses_stable_123".to_string()
                ),
                ("user-agent".to_string(), USER_AGENT.to_string()),
            ]
        );
        assert!(
            encoded
                .headers
                .iter()
                .all(|(name, _)| name != "authorization")
        );
        let body: Value = serde_json::from_slice(&encoded.body).expect("json body");
        assert_eq!(
            body,
            json!({
                "model": "deepseek-v4.1-flash",
                "stream": true,
                "stream_options": {"include_usage": true},
                "messages": [
                    {"role": "system", "content": "sys one\n\nsys two"},
                    {"role": "user", "content": "hi"},
                    {
                        "role": "assistant",
                        "content": "Checking.",
                        "tool_calls": [{
                            "id": "call_read_1",
                            "type": "function",
                            "function": {
                                "name": "read",
                                "arguments": "{\"path\":\"a.txt\"}"
                            }
                        }]
                    },
                    {"role": "tool", "tool_call_id": "call_read_1", "content": "file body"},
                    {"role": "assistant", "content": "done"}
                ],
                "tools": [{
                    "type": "function",
                    "function": {
                        "name": "read",
                        "parameters": {
                            "type": "object",
                            "properties": {"path": {"type": "string"}}
                        }
                    }
                }],
                "tool_choice": "auto",
                "thinking": {"type": "disabled"},
                "max_tokens": 384000
            })
        );
    }

    #[test]
    fn encode_without_tools_or_instructions_omits_optional_fields() {
        let decoder = deepseek_decoder("ses_plain").with_user_agent("mote-test/1.0");
        let req = Request {
            web_search: false,
            effort: Default::default(),
            model: MODEL_ID.to_string(),
            connection: CONNECTION_ID.to_string(),
            input: vec![Message::Conversation(Entry::User("ping".into()))],
            tools: vec![],
        };
        let encoded = decoder
            .encode(&resolved(ConnectionKind::ApiKey), &req)
            .expect("encode");
        assert_eq!(
            encoded
                .headers
                .iter()
                .find(|(name, _)| name == "user-agent")
                .map(|(_, value)| value.as_str()),
            Some("mote-test/1.0")
        );
        let body: Value = serde_json::from_slice(&encoded.body).expect("json body");
        assert_eq!(
            body,
            json!({
                "model": MODEL_ID,
                "stream": true,
                "stream_options": {"include_usage": true},
                "messages": [{"role": "user", "content": "ping"}],
                "max_tokens": 384000
            })
        );
        assert!(body.get("tools").is_none());
        assert!(body.get("tool_choice").is_none());
        assert!(body.get("thinking").is_none());
    }

    #[test]
    fn encode_rejects_unsupported_connections_and_invalid_inputs() {
        let decoder = deepseek_decoder("ses_1");
        let mut subscription = resolved(ConnectionKind::ChatGptSubscription);
        subscription.model_id = MODEL_ID.to_string();
        let error = decoder
            .encode(&subscription, &request())
            .expect_err("subscription connection is unsupported");
        assert_eq!(error.stop, Stop::Failed);
        assert_eq!(error.code.as_deref(), Some("unsupported_connection_kind"));

        let mut wrong_provider = resolved(ConnectionKind::ApiKey);
        wrong_provider.provider = crate::providers::catalog::OPENAI_PROVIDER.to_string();
        let error = decoder
            .encode(&wrong_provider, &request())
            .expect_err("wrong provider is unsupported");
        assert_eq!(error.stop, Stop::Failed);
        assert_eq!(error.code.as_deref(), Some("unsupported_provider"));

        let mut wrong_connection = resolved(ConnectionKind::ApiKey);
        wrong_connection.connection_id =
            crate::providers::catalog::API_KEY_CONNECTION_ID.to_string();
        let error = decoder
            .encode(&wrong_connection, &request())
            .expect_err("wrong connection is unsupported");
        assert_eq!(error.stop, Stop::Failed);
        assert_eq!(error.code.as_deref(), Some("unsupported_connection"));

        for name in [
            "opencode-go/deepseek-v4.1-flash",
            "deepseek-v4.1-flash-free",
            "gpt-other",
        ] {
            let mut unsupported_model = resolved(ConnectionKind::ApiKey);
            unsupported_model.model_id = name.to_string();
            let error = decoder
                .encode(&unsupported_model, &request())
                .expect_err("model metadata must match the resolved model");
            assert_eq!(error.stop, Stop::Failed, "{name}");
            assert_eq!(error.code.as_deref(), Some("unsupported_model"), "{name}");
        }

        let bad_session = deepseek_decoder("ses_bad\r\nX-Injected: 1");
        let error = bad_session
            .encode(&resolved(ConnectionKind::ApiKey), &request())
            .expect_err("CRLF session rejected");
        assert_eq!(error.code.as_deref(), Some("invalid_session_id"));

        let empty_session = deepseek_decoder("");
        let error = empty_session
            .encode(&resolved(ConnectionKind::ApiKey), &request())
            .expect_err("empty session rejected");
        assert_eq!(error.code.as_deref(), Some("invalid_session_id"));

        let bad_agent = decoder.clone().with_user_agent("mote\nbad");
        let error = bad_agent
            .encode(&resolved(ConnectionKind::ApiKey), &request())
            .expect_err("control user agent rejected");
        assert_eq!(error.code.as_deref(), Some("invalid_user_agent"));

        let empty_agent = decoder.clone().with_user_agent("   ");
        let error = empty_agent
            .encode(&resolved(ConnectionKind::ApiKey), &request())
            .expect_err("empty user agent rejected");
        assert_eq!(error.code.as_deref(), Some("invalid_user_agent"));

        let mut empty_model = resolved(ConnectionKind::ApiKey);
        empty_model.model_id.clear();
        let mut req = request();
        req.model.clear();
        let error = decoder
            .encode(&empty_model, &req)
            .expect_err("empty model rejected");
        assert_eq!(error.code.as_deref(), Some("invalid_model"));

        let mut req = request();
        req.tools = vec![Definition::new("read", "{}"), Definition::new("read", "{}")];
        let error = decoder
            .encode(&resolved(ConnectionKind::ApiKey), &req)
            .expect_err("duplicate tool rejected");
        assert_eq!(error.code.as_deref(), Some("duplicate_tool_name"));

        let mut req = request();
        req.tools = vec![Definition::new("", "{}")];
        let error = decoder
            .encode(&resolved(ConnectionKind::ApiKey), &req)
            .expect_err("empty tool name rejected");
        assert_eq!(error.code.as_deref(), Some("invalid_tool_name"));

        let mut req = request();
        req.tools = vec![Definition::new("read", "not-json")];
        let error = decoder
            .encode(&resolved(ConnectionKind::ApiKey), &req)
            .expect_err("invalid schema rejected");
        assert_eq!(error.code.as_deref(), Some("invalid_tool_schema"));

        let mut req = request();
        req.tools = vec![Definition::new("read", "[]")];
        let error = decoder
            .encode(&resolved(ConnectionKind::ApiKey), &req)
            .expect_err("non-object schema rejected");
        assert_eq!(error.code.as_deref(), Some("invalid_tool_schema"));
    }

    #[test]
    fn streams_text_tools_usage_and_explicit_done_across_byte_splits() {
        let decoder = deepseek_decoder("ses_stable_123");
        let mut session = decoder.session(&resolved(ConnectionKind::ApiKey));
        let bytes = fixture("tool_calls_usage.sse");
        let (update, previews) = feed(&mut session, &bytes, 7);
        let reply = completed(update);
        assert_eq!(reply.text, "Let me check.");
        assert_eq!(
            reply.calls,
            vec![
                Call {
                    id: "call_read_1".to_string(),
                    name: "read".to_string(),
                    args: "{\"path\":\"a.txt\"}".to_string(),
                },
                Call {
                    id: "call_write_2".to_string(),
                    name: "write".to_string(),
                    args: "{\"path\":\"b.txt\",\"content\":\"hi\"}".to_string(),
                },
            ]
        );
        assert_eq!(
            reply.usage,
            Some(Usage {
                input_tokens: Some(100),
                output_tokens: Some(25),
                total_tokens: Some(125),
                reasoning_tokens: Some(7),
                cached_tokens: Some(40),
            })
        );
        let metadata = reply.metadata.expect("metadata");
        assert_eq!(metadata.provider, PROVIDER);
        assert_eq!(metadata.model, MODEL_ID);
        assert_eq!(metadata.connection, CONNECTION_ID);
        assert_eq!(metadata.response_id.as_deref(), Some("chatcmpl_go_1"));
        assert_eq!(
            previews,
            vec![
                Preview::Text("Let me ".to_string()),
                Preview::Text("Let me check.".to_string()),
                Preview::Tool(ToolPreview::new("write", "{\"path\":")),
                Preview::Tool(ToolPreview::new("read", "{\"path\":\"a.txt\"}")),
                Preview::Tool(ToolPreview::new(
                    "write",
                    "{\"path\":\"b.txt\",\"content\":\"hi\"}"
                )),
            ]
        );
        // Terminal state is sticky; EOF alone never changes a completed reply.
        assert!(matches!(
            session.push(b"data: {\"late\":true}\n\n", &|_| {}),
            SessionUpdate::Completed(_)
        ));
        assert!(session.finish().is_ok());
    }

    #[test]
    fn streams_text_with_bom_crlf_and_no_usage() {
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(
            b"data: {\"id\":\"chatcmpl_plain\",\"model\":\"deepseek-v4.1-flash\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"hi\"},\"finish_reason\":\"stop\"}]}\r\n\r\ndata: [DONE]\r\n\r\n",
        );
        let decoder = deepseek_decoder("ses_plain");
        let mut session = decoder.session(&resolved(ConnectionKind::ApiKey));
        let (update, previews) = feed(&mut session, &bytes, 1);
        let reply = completed(update);
        assert_eq!(reply.text, "hi");
        assert!(reply.calls.is_empty());
        assert_eq!(reply.usage, None);
        assert_eq!(previews, vec![Preview::Text("hi".to_string())]);
        assert_eq!(
            reply.metadata.expect("metadata").response_id.as_deref(),
            Some("chatcmpl_plain")
        );
    }

    #[test]
    fn interrupted_tool_stream_releases_no_calls() {
        let decoder = deepseek_decoder("ses_interrupted");
        let mut session = decoder.session(&resolved(ConnectionKind::ApiKey));
        let bytes = fixture("interrupted_tool_call.sse");
        let (update, previews) = feed(&mut session, &bytes, 5);
        assert_eq!(update, SessionUpdate::Pending);
        assert!(previews.contains(&Preview::Tool(ToolPreview::new("read", "{\"path\":\"a\""))));
        let error = session.finish().unwrap_err();
        assert_eq!(error.stop, Stop::Transient);
        assert_eq!(error.code.as_deref(), Some("early_eof"));
        // Sticky failure on further EOF/input.
        assert!(session.finish().is_err());
        assert!(matches!(
            session.push(b"data: [DONE]\n\n", &|_| {}),
            SessionUpdate::Stopped(_)
        ));
    }

    #[test]
    fn completed_call_without_done_still_yields_no_calls() {
        let stream = sse_chunks(&[json!({
            "id": "c1",
            "choices": [{
                "index": 0,
                "delta": {
                    "tool_calls": [{
                        "index": 0,
                        "id": "call_1",
                        "type": "function",
                        "function": {"name": "read", "arguments": "{\"path\":\"a\"}"}
                    }]
                },
                "finish_reason": "tool_calls"
            }]
        })]);
        let stream = String::from_utf8(stream)
            .expect("utf8")
            .replace("data: [DONE]\n\n", "");
        let decoder = deepseek_decoder("ses_no_done");
        let mut session = decoder.session(&resolved(ConnectionKind::ApiKey));
        let (update, _) = feed(&mut session, stream.as_bytes(), 11);
        assert_eq!(update, SessionUpdate::Pending);
        let error = session.finish().unwrap_err();
        assert_eq!(error.stop, Stop::Transient);
        assert_eq!(error.code.as_deref(), Some("early_eof"));
    }

    #[test]
    fn quota_stream_failure_is_limit_without_leaking_provider_text() {
        let decoder = deepseek_decoder("ses_quota");
        let mut session = decoder.session(&resolved(ConnectionKind::ApiKey));
        let bytes = fixture("quota_error.sse");
        let (update, _) = feed(&mut session, &bytes, 4);
        let error = stopped(update);
        assert_eq!(error.stop, Stop::Limit);
        assert_eq!(error.code.as_deref(), Some("insufficient_quota"));
        assert!(!error_text(&error).contains("secret"));
        assert!(!format!("{error:?}").contains("secret"));
        assert!(session.finish().is_err());
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "explicit wire fixtures put each missing or contradictory field beside its expected terminal failure without a builder hiding the malformed input"
    )]
    fn malformed_or_incomplete_tool_streams_release_no_calls() {
        let decoder = deepseek_decoder("ses_bad_call");
        let cases: Vec<(&str, Vec<Value>, Stop, &str)> = vec![
            (
                "missing finish reason",
                vec![json!({
                    "id": "c1",
                    "choices": [{"index": 0, "delta": {"content": "hi"}, "finish_reason": null}]
                })],
                Stop::Failed,
                "missing_finish_reason",
            ),
            (
                "tool_calls finish with no calls",
                vec![json!({
                    "id": "c1",
                    "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]
                })],
                Stop::Failed,
                "missing_tool_calls",
            ),
            (
                "missing id",
                vec![
                    json!({
                        "id": "c1",
                        "choices": [{
                            "index": 0,
                            "delta": {"tool_calls": [{
                                "index": 0,
                                "type": "function",
                                "function": {"name": "read", "arguments": "{}"}
                            }]},
                            "finish_reason": null
                        }]
                    }),
                    json!({
                        "id": "c1",
                        "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]
                    }),
                ],
                Stop::Failed,
                "incomplete_tool_call",
            ),
            (
                "missing name",
                vec![
                    json!({
                        "id": "c1",
                        "choices": [{
                            "index": 0,
                            "delta": {"tool_calls": [{
                                "index": 0,
                                "id": "call_1",
                                "type": "function",
                                "function": {"arguments": "{}"}
                            }]},
                            "finish_reason": null
                        }]
                    }),
                    json!({
                        "id": "c1",
                        "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]
                    }),
                ],
                Stop::Failed,
                "incomplete_tool_call",
            ),
            (
                "empty arguments",
                vec![
                    json!({
                        "id": "c1",
                        "choices": [{
                            "index": 0,
                            "delta": {"tool_calls": [{
                                "index": 0,
                                "id": "call_1",
                                "type": "function",
                                "function": {"name": "read", "arguments": ""}
                            }]},
                            "finish_reason": null
                        }]
                    }),
                    json!({
                        "id": "c1",
                        "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]
                    }),
                ],
                Stop::Failed,
                "malformed_call_arguments",
            ),
            (
                "invalid arguments json",
                vec![
                    json!({
                        "id": "c1",
                        "choices": [{
                            "index": 0,
                            "delta": {"tool_calls": [{
                                "index": 0,
                                "id": "call_1",
                                "type": "function",
                                "function": {"name": "read", "arguments": "{"}
                            }]},
                            "finish_reason": null
                        }]
                    }),
                    json!({
                        "id": "c1",
                        "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]
                    }),
                ],
                Stop::Failed,
                "malformed_call_arguments",
            ),
            (
                "duplicate call ids",
                vec![
                    json!({
                        "id": "c1",
                        "choices": [{
                            "index": 0,
                            "delta": {"tool_calls": [
                                {
                                    "index": 0,
                                    "id": "call_dup",
                                    "type": "function",
                                    "function": {"name": "read", "arguments": "{}"}
                                },
                                {
                                    "index": 1,
                                    "id": "call_dup",
                                    "type": "function",
                                    "function": {"name": "write", "arguments": "{}"}
                                }
                            ]},
                            "finish_reason": null
                        }]
                    }),
                    json!({
                        "id": "c1",
                        "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]
                    }),
                ],
                Stop::Failed,
                "inconsistent_call",
            ),
            (
                "changed call id",
                vec![
                    json!({
                        "id": "c1",
                        "choices": [{
                            "index": 0,
                            "delta": {"tool_calls": [{
                                "index": 0,
                                "id": "call_1",
                                "type": "function",
                                "function": {"name": "read", "arguments": "{\"a\":"}
                            }]},
                            "finish_reason": null
                        }]
                    }),
                    json!({
                        "id": "c1",
                        "choices": [{
                            "index": 0,
                            "delta": {"tool_calls": [{
                                "index": 0,
                                "id": "call_2",
                                "function": {"arguments": "1}"}
                            }]},
                            "finish_reason": null
                        }]
                    }),
                ],
                Stop::Failed,
                "inconsistent_call",
            ),
            (
                "changed call name",
                vec![
                    json!({
                        "id": "c1",
                        "choices": [{
                            "index": 0,
                            "delta": {"tool_calls": [{
                                "index": 0,
                                "id": "call_1",
                                "type": "function",
                                "function": {"name": "read", "arguments": "{"}
                            }]},
                            "finish_reason": null
                        }]
                    }),
                    json!({
                        "id": "c1",
                        "choices": [{
                            "index": 0,
                            "delta": {"tool_calls": [{
                                "index": 0,
                                "function": {"name": "write", "arguments": "}"}
                            }]},
                            "finish_reason": null
                        }]
                    }),
                ],
                Stop::Failed,
                "inconsistent_call",
            ),
            (
                "stop finish with calls",
                vec![
                    json!({
                        "id": "c1",
                        "choices": [{
                            "index": 0,
                            "delta": {"tool_calls": [{
                                "index": 0,
                                "id": "call_1",
                                "type": "function",
                                "function": {"name": "read", "arguments": "{}"}
                            }]},
                            "finish_reason": null
                        }]
                    }),
                    json!({
                        "id": "c1",
                        "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]
                    }),
                ],
                Stop::Failed,
                "inconsistent_finish_reason",
            ),
            (
                "length finish",
                vec![
                    json!({
                        "id": "c1",
                        "choices": [{
                            "index": 0,
                            "delta": {"tool_calls": [{
                                "index": 0,
                                "id": "call_1",
                                "type": "function",
                                "function": {"name": "read", "arguments": "{\"path\":"}
                            }]},
                            "finish_reason": null
                        }]
                    }),
                    json!({
                        "id": "c1",
                        "choices": [{"index": 0, "delta": {}, "finish_reason": "length"}]
                    }),
                ],
                Stop::Truncated,
                "length",
            ),
            (
                "content filter finish",
                vec![json!({
                    "id": "c1",
                    "choices": [{"index": 0, "delta": {}, "finish_reason": "content_filter"}]
                })],
                Stop::Failed,
                "content_filter",
            ),
            (
                "tool fragment after finish reason",
                vec![
                    json!({
                        "id": "c1",
                        "choices": [{
                            "index": 0,
                            "delta": {"tool_calls": [{
                                "index": 0,
                                "id": "call_1",
                                "type": "function",
                                "function": {"name": "read", "arguments": "{"}
                            }]},
                            "finish_reason": null
                        }]
                    }),
                    json!({
                        "id": "c1",
                        "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]
                    }),
                    json!({
                        "id": "c1",
                        "choices": [{
                            "index": 0,
                            "delta": {"tool_calls": [{
                                "index": 0,
                                "function": {"arguments": "}"}
                            }]},
                            "finish_reason": null
                        }]
                    }),
                ],
                Stop::Failed,
                "delta_after_finish",
            ),
        ];
        for (name, chunks, expected_stop, expected_code) in cases {
            let mut session = decoder.session(&resolved(ConnectionKind::ApiKey));
            let bytes = sse_chunks(&chunks);
            let (update, _) = feed(&mut session, &bytes, 9);
            let error = stopped(update);
            assert_eq!(error.stop, expected_stop, "{name}: stop");
            assert_eq!(error.code.as_deref(), Some(expected_code), "{name}: code");
        }

        let mut session = decoder.session(&resolved(ConnectionKind::ApiKey));
        let (update, _) = feed(&mut session, b"data: {not json}\n\n", 4);
        let error = stopped(update);
        assert_eq!(error.stop, Stop::Failed);
        assert_eq!(error.code.as_deref(), Some("malformed_event"));
    }

    fn sse_chunks(chunks: &[Value]) -> Vec<u8> {
        let mut body = String::new();
        for chunk in chunks {
            body.push_str("data: ");
            body.push_str(&chunk.to_string());
            body.push_str("\n\n");
        }
        body.push_str("data: [DONE]\n\n");
        body.into_bytes()
    }

    #[test]
    fn http_errors_map_go_statuses_and_preserve_only_safe_codes() {
        let decoder = deepseek_decoder("ses_http");
        let http_error = |status: u16, body: &[u8]| {
            let mut session = decoder.session(&resolved(ConnectionKind::ApiKey));
            session.http_error(status, body)
        };

        let error = http_error(
            401,
            br#"{"error":{"code":"invalid_api_key","type":"authentication_error","message":"secret auth hint"}}"#,
        );
        assert_eq!(error.stop, Stop::AuthDenied);
        assert_eq!(error.code.as_deref(), Some("invalid_api_key"));
        assert_eq!(error.http_status, Some(401));
        assert!(!error_text(&error).contains("secret"));

        let entitlement = fixture("entitlement_error.json");
        let error = http_error(403, &entitlement);
        assert_eq!(error.stop, Stop::AuthDenied);
        assert_eq!(error.code.as_deref(), Some("EntitlementError"));
        assert_eq!(error.http_status, Some(403));
        assert!(!error_text(&error).contains("OpenCode Go subscription required"));
        assert!(!format!("{error:?}").contains("OpenCode Go subscription required"));

        let error = http_error(
            402,
            br#"{"error":{"message":"secret insufficient balance detail"}}"#,
        );
        assert_eq!(error.stop, Stop::Limit);
        assert_eq!(error.code.as_deref(), Some("http_402"));
        assert_eq!(error.http_status, Some(402));
        assert!(!error_text(&error).contains("secret"));

        let rate_limit = fixture("rate_limit_error.json");
        let error = http_error(429, &rate_limit);
        assert_eq!(error.stop, Stop::Transient);
        assert_eq!(error.code.as_deref(), Some("rate_limit_exceeded"));
        assert_eq!(error.http_status, Some(429));
        assert!(!error_text(&error).contains("secret"));

        let quota = fixture("http_quota_error.json");
        let error = http_error(429, &quota);
        assert_eq!(error.stop, Stop::Limit);
        assert_eq!(error.code.as_deref(), Some("insufficient_quota"));
        assert_eq!(error.http_status, Some(429));
        assert!(!error_text(&error).contains("secret"));

        let error = http_error(503, b"service unavailable");
        assert_eq!(error.stop, Stop::Transient);
        assert_eq!(error.code.as_deref(), Some("http_503"));
        assert_eq!(error.http_status, Some(503));

        let error = http_error(
            400,
            br#"{"error":{"type":"weird_error","message":"secret detail"}}"#,
        );
        assert_eq!(error.stop, Stop::Failed);
        assert_eq!(error.code.as_deref(), Some("http_400"));
        assert_eq!(error.http_status, Some(400));
        assert!(!error_text(&error).contains("secret"));
    }

    fn provider_client(
        catalog: Arc<StaticCatalog>,
        credentials: Arc<StaticCredentialSource>,
        transport: Arc<FixtureTransport>,
        decoder: OpenCodeGoDecoder,
    ) -> ProviderClient {
        ProviderClient::new(catalog, credentials, transport, Arc::new(decoder))
    }

    #[tokio::test]
    async fn provider_client_posts_exact_go_endpoint_with_isolated_api_key() {
        let decoder = deepseek_decoder("ses_stable_123");
        let resolved = resolved(ConnectionKind::ApiKey);
        let req = Request {
            web_search: false,
            effort: Default::default(),
            model: MODEL_ID.to_string(),
            connection: CONNECTION_ID.to_string(),
            input: vec![Message::Conversation(Entry::User("hi".into()))],
            tools: vec![],
        };
        let encoded = decoder.encode(&resolved, &req).expect("encode");
        let transport = Arc::new(FixtureTransport::new());
        let bytes = fixture("tool_calls_usage.sse");
        let chunks: Vec<Vec<u8>> = bytes.chunks(19).map(|chunk| chunk.to_vec()).collect();
        transport.expect(ExpectedRequest::stream(
            CONNECTION_ID,
            CHAT_COMPLETIONS_ENDPOINT,
            encoded.body.clone(),
            200,
            chunks,
        ));
        let catalog = Arc::new(StaticCatalog::new(vec![resolved]));
        let credentials = Arc::new(
            StaticCredentialSource::new()
                .with_credential(
                    CONNECTION_ID,
                    Credential::api_key(CONNECTION_ID, "oc_sk_fake_secret"),
                )
                .with_credential("other", Credential::api_key("other", "oc_sk_other_secret")),
        );
        let client = provider_client(catalog.clone(), credentials, transport.clone(), decoder);
        let previews = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = {
            let previews = Arc::clone(&previews);
            Arc::new(move |preview| previews.lock().unwrap().push(preview))
        };
        let reply = client
            .attempt(Arc::new(req), CancelToken::new(), sink)
            .await
            .expect("go response completes");
        assert_eq!(reply.text, "Let me check.");
        assert_eq!(reply.calls.len(), 2);
        assert_eq!(
            reply.metadata.as_ref().expect("metadata").connection,
            CONNECTION_ID
        );
        assert_eq!(
            reply.metadata.as_ref().expect("metadata").provider,
            PROVIDER
        );
        let seen = transport.seen();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].connection_id, CONNECTION_ID);
        assert_eq!(seen[0].route, CHAT_COMPLETIONS_ENDPOINT);
        for header in [
            "authorization",
            "content-type",
            "accept",
            "x-opencode-session",
            "user-agent",
        ] {
            assert!(
                seen[0].header_names.iter().any(|name| name == header),
                "missing header {header}"
            );
        }
        assert!(!format!("{seen:?}").contains("oc_sk_fake_secret"));
        assert!(!format!("{reply:?}").contains("oc_sk_fake_secret"));
        assert_eq!(catalog.address_lookups(), 1);
        assert_eq!(catalog.alias_resolves(), 0);
        transport.check().expect("fixture satisfied");
    }

    #[tokio::test]
    async fn provider_client_maps_go_http_entitlement_error_without_leaking_text() {
        let decoder = deepseek_decoder("ses_stable_123");
        let resolved = resolved(ConnectionKind::ApiKey);
        let req = Request {
            web_search: false,
            effort: Default::default(),
            model: MODEL_ID.to_string(),
            connection: CONNECTION_ID.to_string(),
            input: vec![Message::Conversation(Entry::User("hi".into()))],
            tools: vec![],
        };
        let encoded = decoder.encode(&resolved, &req).expect("encode");
        let body = fixture("entitlement_error.json");
        let transport = Arc::new(FixtureTransport::new());
        transport.expect(ExpectedRequest::stream(
            CONNECTION_ID,
            CHAT_COMPLETIONS_ENDPOINT,
            encoded.body,
            403,
            vec![body],
        ));
        let catalog = Arc::new(StaticCatalog::new(vec![resolved]));
        let credentials = Arc::new(StaticCredentialSource::new().with_credential(
            CONNECTION_ID,
            Credential::api_key(CONNECTION_ID, "oc_sk_fake_secret"),
        ));
        let client = provider_client(catalog, credentials, transport.clone(), decoder);
        let error = client
            .attempt(Arc::new(req), CancelToken::new(), Arc::new(|_| {}))
            .await
            .expect_err("Go entitlement error");
        assert_eq!(error.stop, Stop::AuthDenied);
        assert_eq!(error.code.as_deref(), Some("EntitlementError"));
        assert_eq!(error.http_status, Some(403));
        assert_eq!(error.provider.as_deref(), Some(PROVIDER));
        assert_eq!(error.connection.as_deref(), Some(CONNECTION_ID));
        assert!(!error_text(&error).contains("OpenCode Go subscription required"));
        transport.check().expect("fixture satisfied");
    }

    // ----- Reasoning continuation and effort mapping -----------------------

    fn effort_for(level: EffortLevel) -> ResolvedEffort {
        crate::providers::EffortRoute::for_connection(CONNECTION_ID)
            .resolve_explicit(MODEL_ID, EffortChoice::Level(level))
            .expect("Go route supports this level")
    }

    fn native(native: NativeEffort) -> ResolvedEffort {
        ResolvedEffort {
            native,
            ..Default::default()
        }
    }

    fn read_tool() -> Vec<Definition> {
        request().tools
    }

    fn replay_with(model: &str, payload: Vec<Value>) -> ProviderReplay {
        ProviderReplay {
            version: 1,
            provider: PROVIDER.to_string(),
            connection: CONNECTION_ID.to_string(),
            model: model.to_string(),
            payload,
        }
    }

    fn reasoning_replay(reasoning: &str) -> ProviderReplay {
        replay_with(MODEL_ID, vec![json!({"reasoning_content": reasoning})])
    }

    fn assistant(text: &str, calls: Vec<Call>, replay: Option<ProviderReplay>) -> Message {
        Message::Conversation(Entry::Assistant(Reply {
            thinking: String::new(),
            sources: Vec::new(),
            text: text.to_string(),
            effort: None,
            replay: replay.map(Box::new),
            calls,
            usage: None,
            metadata: None,
        }))
    }

    fn read_call() -> Vec<Call> {
        vec![Call {
            id: "call_read_1".to_string(),
            name: "read".to_string(),
            args: "{\"path\":\"a.txt\"}".to_string(),
        }]
    }

    fn user(text: &str) -> Message {
        Message::Conversation(Entry::User(text.into()))
    }

    fn encode_with(
        effort: ResolvedEffort,
        input: Vec<Message>,
        tools: Vec<Definition>,
    ) -> Result<Value, ModelError> {
        let decoder = deepseek_decoder("ses_effort");
        let req = Request {
            web_search: false,
            effort,
            model: MODEL_ID.to_string(),
            connection: CONNECTION_ID.to_string(),
            input,
            tools,
        };
        let encoded = decoder.encode(&resolved(ConnectionKind::ApiKey), &req)?;
        Ok(serde_json::from_slice(&encoded.body).expect("json body"))
    }

    fn tool_stream_chunks() -> Vec<Value> {
        vec![
            json!({"id":"chatcmpl_go_r","model":MODEL_ID,"choices":[{"index":0,"delta":{"role":"assistant","reasoning_content":"Need to read. "},"finish_reason":null}]}),
            json!({"id":"chatcmpl_go_r","model":MODEL_ID,"choices":[{"index":0,"delta":{"reasoning_content":"Use the read tool."},"finish_reason":null}]}),
            json!({"id":"chatcmpl_go_r","model":MODEL_ID,"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_read_1","type":"function","function":{"name":"read","arguments":"{\"path\":"}}]},"finish_reason":null}]}),
            json!({"id":"chatcmpl_go_r","model":MODEL_ID,"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"a.txt\"}"}}]},"finish_reason":"tool_calls"}]}),
            json!({"usage":{"prompt_tokens":10,"completion_tokens":5,"total_tokens":15}}),
        ]
    }

    #[test]
    fn streamed_reasoning_becomes_versioned_replay_for_tool_and_text_turns() {
        let decoder = deepseek_decoder("ses_replay");
        let tool_bytes = sse_chunks(&tool_stream_chunks());
        let mut session = decoder.session(&resolved(ConnectionKind::ApiKey));
        let (update, previews) = feed(&mut session, &tool_bytes, 11);
        let reply = completed(update);
        assert_eq!(reply.text, "");
        assert_eq!(reply.calls.len(), 1);
        assert_eq!(
            reply.replay,
            Some(Box::new(reasoning_replay(
                "Need to read. Use the read tool."
            )))
        );
        assert!(
            previews
                .iter()
                .all(|preview| !matches!(preview, Preview::Text(text) if text.contains("Need"))),
            "reasoning must never be previewed as answer text"
        );

        let text_bytes = sse_chunks(&[
            json!({"model":MODEL_ID,"choices":[{"index":0,"delta":{"role":"assistant","reasoning_content":"Plain."},"finish_reason":null}]}),
            json!({"model":MODEL_ID,"choices":[{"index":0,"delta":{"content":"Done."},"finish_reason":"stop"}]}),
        ]);
        let mut session = decoder.session(&resolved(ConnectionKind::ApiKey));
        let reply = completed(feed(&mut session, &text_bytes, 64).0);
        assert_eq!(reply.text, "Done.");
        assert_eq!(reply.replay, Some(Box::new(reasoning_replay("Plain."))));

        let plain_bytes = sse_chunks(&[
            json!({"model":MODEL_ID,"choices":[{"index":0,"delta":{"content":"Hi."},"finish_reason":"stop"}]}),
        ]);
        let mut session = decoder.session(&resolved(ConnectionKind::ApiKey));
        let reply = completed(feed(&mut session, &plain_bytes, 64).0);
        assert_eq!(reply.replay, None, "no reasoning means no replay");
    }

    #[test]
    fn explicit_effort_maps_to_deepseek_thinking_controls() {
        let tools = read_tool();
        let cases = [
            (EffortLevel::Low, Some("low")),
            (EffortLevel::High, Some("high")),
            (EffortLevel::Max, Some("max")),
            (EffortLevel::Off, None),
        ];
        for (level, reasoning) in cases {
            let body =
                encode_with(effort_for(level), vec![user("hi")], tools.clone()).expect("encode");
            match reasoning {
                Some(reasoning) => {
                    assert_eq!(body["thinking"], json!({"type": "enabled"}), "{level:?}");
                    assert_eq!(body["reasoning_effort"], json!(reasoning), "{level:?}");
                }
                None => {
                    assert_eq!(body["thinking"], json!({"type": "disabled"}), "{level:?}");
                    assert!(body.get("reasoning_effort").is_none(), "{level:?}");
                }
            }
        }
    }

    #[test]
    fn omitted_effort_keeps_tool_thinking_disabled_unless_history_is_replayed() {
        let tools = read_tool();
        // A fresh tool-bearing conversation keeps the historical disabled mode.
        let body = encode_with(
            native(NativeEffort::Omitted),
            vec![user("hi")],
            tools.clone(),
        )
        .expect("encode");
        assert_eq!(body["thinking"], json!({"type": "disabled"}));

        // Replayed history on every assistant turn is safe for thinking.
        let input = vec![
            user("hi"),
            assistant("Hello.", vec![], Some(reasoning_replay("Greeting."))),
            user("read a.txt"),
            assistant(
                "Checking.",
                read_call(),
                Some(reasoning_replay("Need to read.")),
            ),
            Message::Conversation(Entry::Tool(Outcome::new(
                "call_read_1",
                Status::Succeeded,
                "file body",
            ))),
        ];
        let body =
            encode_with(native(NativeEffort::Omitted), input.clone(), tools).expect("encode");
        assert!(body.get("thinking").is_none(), "provider default when safe");
        let messages = body["messages"].as_array().expect("messages");
        assert_eq!(messages[1]["reasoning_content"], json!("Greeting."));
        assert_eq!(messages[3]["reasoning_content"], json!("Need to read."));

        // Without tools, Omitted sends no thinking field, whatever the history.
        let body = encode_with(native(NativeEffort::Omitted), input, vec![]).expect("encode");
        assert!(body.get("thinking").is_none());
    }

    #[test]
    fn explicit_effort_fills_unreplayable_turns_with_empty_reasoning() {
        let tools = read_tool();
        let foreign = [
            // Turn with tool calls but no replay, for example from another provider.
            assistant("Checking.", read_call(), None),
            // Replay from another model on the same connection.
            assistant(
                "Checking.",
                read_call(),
                Some(replay_with(
                    "deepseek-other",
                    vec![json!({"reasoning_content": "x"})],
                )),
            ),
            // Replay from another provider.
            assistant(
                "Checking.",
                read_call(),
                Some(ProviderReplay {
                    provider: "openai".to_string(),
                    ..reasoning_replay("x")
                }),
            ),
            // Payload that does not match the version-1 shape.
            assistant(
                "Checking.",
                read_call(),
                Some(replay_with(
                    MODEL_ID,
                    vec![
                        json!({"reasoning_content": "a"}),
                        json!({"reasoning_content": "b"}),
                    ],
                )),
            ),
        ];
        for previous in foreign {
            let input = vec![user("read a.txt"), previous];

            // Thinking enabled: the turn is filled with "", never with foreign content.
            let body = encode_with(effort_for(EffortLevel::High), input.clone(), tools.clone())
                .expect("explicit effort still encodes");
            assert_eq!(body["thinking"], json!({"type": "enabled"}));
            assert_eq!(body["reasoning_effort"], json!("high"));
            assert_eq!(body["messages"][1]["reasoning_content"], json!(""));
            assert_eq!(
                body["messages"][1]["tool_calls"][0]["id"],
                json!("call_read_1")
            );

            // Without tools the same fill applies, since thinking is still enabled.
            let body = encode_with(effort_for(EffortLevel::High), input.clone(), vec![])
                .expect("no tools encodes");
            assert_eq!(body["messages"][1]["reasoning_content"], json!(""));

            // Effort off disables thinking and sends no reasoning field for the turn.
            let body = encode_with(effort_for(EffortLevel::Off), input, tools.clone())
                .expect("off encodes");
            assert_eq!(body["thinking"], json!({"type": "disabled"}));
            assert!(body["messages"][1].get("reasoning_content").is_none());
        }
    }

    #[test]
    fn omitted_effort_with_foreign_tool_history_disables_thinking() {
        let input = vec![
            user("read a.txt"),
            assistant(
                "Checking.",
                read_call(),
                Some(replay_with(
                    "deepseek-other",
                    vec![json!({"reasoning_content": "x"})],
                )),
            ),
        ];
        let body = encode_with(native(NativeEffort::Omitted), input, read_tool()).expect("encode");
        assert_eq!(body["thinking"], json!({"type": "disabled"}));
        assert!(body["messages"][1].get("reasoning_content").is_none());
    }

    #[test]
    fn unsupported_budget_effort_is_rejected_before_send() {
        let error = encode_with(native(NativeEffort::Budget(2048)), vec![user("hi")], vec![])
            .expect_err("budgets are not a DeepSeek control");
        assert_eq!(error.code.as_deref(), Some("unsupported_effort"));
    }

    #[tokio::test]
    async fn reasoning_reply_round_trips_into_next_request_with_effort() {
        let decoder = deepseek_decoder("ses_round_trip");
        let resolved = resolved(ConnectionKind::ApiKey);
        let effort = effort_for(EffortLevel::High);
        let transport = Arc::new(FixtureTransport::new());
        let catalog = Arc::new(StaticCatalog::new(vec![resolved.clone()]));
        let credentials = Arc::new(StaticCredentialSource::new().with_credential(
            CONNECTION_ID,
            Credential::api_key(CONNECTION_ID, "oc_sk_fake_secret"),
        ));
        let client = provider_client(catalog, credentials, transport.clone(), decoder.clone());

        // Step 1: reasoning plus a tool call, at high effort.
        let first = Request {
            web_search: false,
            effort: effort.clone(),
            model: MODEL_ID.to_string(),
            connection: CONNECTION_ID.to_string(),
            input: vec![user("read a.txt")],
            tools: read_tool(),
        };
        let first_body = decoder.encode(&resolved, &first).expect("encode first");
        let first_json: Value = serde_json::from_slice(&first_body.body).unwrap();
        assert_eq!(first_json["thinking"], json!({"type": "enabled"}));
        assert_eq!(first_json["reasoning_effort"], json!("high"));
        transport.expect(ExpectedRequest::stream(
            CONNECTION_ID,
            CHAT_COMPLETIONS_ENDPOINT,
            first_body.body.clone(),
            200,
            sse_chunks(&tool_stream_chunks())
                .chunks(17)
                .map(|chunk| chunk.to_vec())
                .collect(),
        ));
        let reply = client
            .attempt(Arc::new(first), CancelToken::new(), Arc::new(|_| {}))
            .await
            .expect("tool reply completes");
        assert_eq!(reply.thinking, "Need to read. Use the read tool.");
        assert_eq!(reply.calls.len(), 1);
        assert_eq!(
            reply.replay,
            Some(Box::new(reasoning_replay(
                "Need to read. Use the read tool."
            )))
        );

        // Step 2: saved turns, including a text-only turn with its own replay.
        let input = vec![
            user("hi"),
            assistant("Hello.", vec![], Some(reasoning_replay("Greeting."))),
            user("read a.txt"),
            Message::Conversation(Entry::Assistant(reply.clone())),
            Message::Conversation(Entry::Tool(Outcome::new(
                "call_read_1",
                Status::Succeeded,
                "file body",
            ))),
        ];
        let second = Request {
            web_search: false,
            effort,
            model: MODEL_ID.to_string(),
            connection: CONNECTION_ID.to_string(),
            input,
            tools: read_tool(),
        };
        let second_body = decoder.encode(&resolved, &second).expect("encode second");
        transport.expect(ExpectedRequest::stream(
            CONNECTION_ID,
            CHAT_COMPLETIONS_ENDPOINT,
            second_body.body.clone(),
            200,
            sse_chunks(&[json!({"model":MODEL_ID,"choices":[{"index":0,"delta":{"content":"Done."},"finish_reason":"stop"}]})])
                .chunks(64)
                .map(|chunk| chunk.to_vec())
                .collect(),
        ));
        client
            .attempt(Arc::new(second), CancelToken::new(), Arc::new(|_| {}))
            .await
            .expect("next request completes");

        let seen = transport.seen();
        assert_eq!(seen.len(), 2);
        let captured: Value = serde_json::from_slice(&seen[1].body).expect("captured json");
        assert_eq!(captured["thinking"], json!({"type": "enabled"}));
        assert_eq!(captured["reasoning_effort"], json!("high"));
        let messages = captured["messages"].as_array().expect("messages");
        assert_eq!(messages[1]["reasoning_content"], json!("Greeting."));
        assert_eq!(messages[3]["content"], json!(""));
        assert_eq!(
            messages[3]["reasoning_content"],
            json!("Need to read. Use the read tool.")
        );
        assert_eq!(messages[3]["tool_calls"][0]["id"], json!("call_read_1"));
        transport.check().expect("fixtures satisfied");
    }
}
