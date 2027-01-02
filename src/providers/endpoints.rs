//! Endpoints the user configures in `connections.json`.
//!
//! Each entry names a connection, the API it speaks, and where it is. The name
//! then works wherever a built-in connection does. Mote reads the file once at
//! startup and never writes it, so it is safe to edit by hand and to keep in
//! dotfiles. Keys do not belong in it: they come from the environment variable
//! named by `key_env`, from `/login NAME`, or from the command named by
//! `key_command`.
//!
//! An entry named after a built-in connection only sets the size of its models.
//!
//! A mistake in the file is an error that names the connection. Ignoring a bad
//! entry would leave the user wondering where their model went.

use anyhow::Context as _;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use serde::Deserialize;

use crate::contracts::{Limits, ModelError, Request};
use crate::providers::catalog::{BuiltinConnection, OPENCODE_GO_CONNECTION_ID};
use crate::providers::chat_completions::{ChatCompletionsDecoder, ChatSession, Dialect};
use crate::providers::effort::{EffortLevel, EffortSupport, SupportedEfforts};
use crate::providers::model_sizes::{self, UNLISTED_LIMITS};
use crate::providers::openai::{OpenAiDecoder, encode_body};
use crate::providers::opencode_go::{
    GoModelSpec, GoProtocol, SESSION_HEADER, is_allowed_go_route, validate_go_base_url,
};
use crate::providers::{
    DecodeSession, EffortRoute, EncodedRequest, ProviderDecoder, RequestAuth, ResolvedModel,
    encode_json,
};
use crate::session::usage::WindowSource;

/// User-owned endpoint file under the config root.
pub const CONNECTIONS_FILE: &str = "connections.json";

/// Identifies Mote to an endpoint, unless the entry sets its own.
const USER_AGENT: &str = concat!("mote/", env!("CARGO_PKG_VERSION"));

/// Names that already mean a built-in connection or provider, including the
/// spellings `/login` accepts.
const RESERVED_NAMES: [&str; 11] = [
    "anthropic",
    "api-key",
    "chatgpt",
    "claude",
    "go",
    "offline",
    "openai",
    "openai-api-key",
    "openai-chatgpt",
    "opencode",
    "opencode-go",
];

/// Headers Mote sets itself. Credentials go through `auth`, never `headers`.
const RESERVED_HEADERS: [&str; 6] = [
    "accept",
    "authorization",
    "content-length",
    "content-type",
    "host",
    "x-api-key",
];

/// The wire format an endpoint speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub enum EndpointApi {
    /// `POST {base_url}/chat/completions`
    #[serde(rename = "openai-chat")]
    OpenAiChat,
    /// `POST {base_url}/responses`
    #[serde(rename = "openai-responses")]
    OpenAiResponses,
    /// `POST {base_url}/v1/messages`
    #[serde(rename = "anthropic-messages")]
    AnthropicMessages,
}

impl EndpointApi {
    pub fn name(self) -> &'static str {
        match self {
            EndpointApi::OpenAiChat => "openai-chat",
            EndpointApi::OpenAiResponses => "openai-responses",
            EndpointApi::AnthropicMessages => "anthropic-messages",
        }
    }

    fn default_auth(self) -> RequestAuth {
        match self {
            EndpointApi::AnthropicMessages => RequestAuth::Header("x-api-key".to_string()),
            EndpointApi::OpenAiChat | EndpointApi::OpenAiResponses => RequestAuth::Bearer,
        }
    }

    /// OpenAI base URLs include the version by convention and Anthropic ones
    /// do not. An Anthropic URL that already ends in `/v1` is accepted too.
    fn url(self, base_url: &str) -> String {
        match self {
            EndpointApi::OpenAiChat => format!("{base_url}/chat/completions"),
            EndpointApi::OpenAiResponses => format!("{base_url}/responses"),
            EndpointApi::AnthropicMessages if base_url.ends_with("/v1") => {
                format!("{base_url}/messages")
            }
            EndpointApi::AnthropicMessages => format!("{base_url}/v1/messages"),
        }
    }
}

/// One model listed for an endpoint.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EndpointModel {
    pub id: String,
    /// Tokens the model can take in one request, reply included.
    pub context_window: Option<usize>,
    /// Most tokens in one reply. Sent with each request when set.
    pub max_output_tokens: Option<u32>,
    /// Whether the model can be sent images.
    #[serde(default)]
    pub images: bool,
    /// Whether the model checks replayed thinking against the conversation,
    /// and the server takes the setting that drops what fails.
    /// `anthropic-messages` only.
    #[serde(default)]
    pub preserved_thinking: bool,
    /// Effort levels the model can be asked for, lowest first. Without them it
    /// runs at the server's own effort.
    pub efforts: Option<SupportedEfforts>,
}

impl Endpoint {
    /// Endpoint for one OpenCode Go model on the Go plan route. Never uses
    /// `Endpoint::new` (which rejects the built-in connection name); the
    /// `https://opencode.ai/inference/go/` billing boundary is checked here.
    pub fn for_go(spec: &GoModelSpec, session_id: &str) -> anyhow::Result<Arc<Endpoint>> {
        let base = validate_go_base_url(&spec.base_url)?;
        let base = base.as_str().trim_end_matches('/');
        let api = match spec.protocol {
            GoProtocol::ChatCompletions => EndpointApi::OpenAiChat,
            GoProtocol::Responses => EndpointApi::OpenAiResponses,
            GoProtocol::Messages => EndpointApi::AnthropicMessages,
        };
        let url = api.url(base);
        match api {
            EndpointApi::AnthropicMessages => {
                anyhow::ensure!(
                    url.starts_with("https://opencode.ai/inference/go/")
                        && url.ends_with("/messages"),
                    "Go Anthropic URL is outside the OpenCode Go plan route"
                );
            }
            EndpointApi::OpenAiChat | EndpointApi::OpenAiResponses => {
                anyhow::ensure!(
                    is_allowed_go_route(&url),
                    "Go endpoint URL is outside the OpenCode Go plan route"
                );
            }
        }
        let auth = match api {
            EndpointApi::AnthropicMessages => RequestAuth::Header("x-api-key".to_string()),
            EndpointApi::OpenAiChat | EndpointApi::OpenAiResponses => RequestAuth::Bearer,
        };
        let max_output = spec.max_output_tokens.filter(|tokens| {
            *tokens > 0
                && spec
                    .context_window
                    .is_none_or(|window| (*tokens as usize) < window)
        });
        Ok(Arc::new(Endpoint {
            name: OPENCODE_GO_CONNECTION_ID.to_string(),
            api,
            url,
            auth,
            key_env: Some("OPENCODE_GO_API_KEY".to_string()),
            key_command: None,
            betas_in_body: false,
            headers: vec![
                ("user-agent".to_string(), USER_AGENT.to_string()),
                (SESSION_HEADER.to_string(), session_id.to_string()),
            ],
            models: vec![EndpointModel {
                id: spec.id.clone(),
                context_window: spec.context_window,
                max_output_tokens: max_output,
                images: spec.images,
                preserved_thinking: false,
                efforts: spec.effort.support.levels().cloned(),
            }],
        }))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EndpointSpec {
    api: EndpointApi,
    base_url: String,
    auth: Option<RequestAuth>,
    key_env: Option<String>,
    key_command: Option<Vec<String>>,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    #[serde(default)]
    betas_in_body: bool,
    #[serde(default)]
    models: Vec<EndpointModel>,
}

/// Entry for a built-in connection. Mote knows the rest.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BuiltInSpec {
    models: Vec<BuiltInModel>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BuiltInModel {
    id: String,
    context_window: usize,
}

/// One validated endpoint.
#[derive(Clone, PartialEq)]
pub struct Endpoint {
    name: String,
    api: EndpointApi,
    url: String,
    auth: RequestAuth,
    key_env: Option<String>,
    key_command: Option<Vec<String>>,
    headers: Vec<(String, String)>,
    betas_in_body: bool,
    models: Vec<EndpointModel>,
}

impl std::fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Header values are left out: a user may put something private there.
        f.debug_struct("Endpoint")
            .field("name", &self.name)
            .field("api", &self.api)
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

impl Endpoint {
    fn new(name: &str, spec: EndpointSpec) -> anyhow::Result<Endpoint> {
        validate_name(name)?;
        let base_url = validate_base_url(&spec.base_url)?;
        let auth = spec.auth.unwrap_or_else(|| spec.api.default_auth());
        if let RequestAuth::Header(header) = &auth {
            reqwest::header::HeaderName::from_bytes(header.as_bytes())
                .map_err(|_| anyhow::anyhow!("auth.header is not a valid header name"))?;
        }
        if let Some(variable) = &spec.key_env {
            if auth == RequestAuth::None {
                anyhow::bail!("key_env has no effect when auth is \"none\"");
            }
            if variable.is_empty() || variable.contains(['=', '\0']) {
                anyhow::bail!("key_env is not a valid environment variable name");
            }
        }
        if let Some(command) = &spec.key_command {
            if auth == RequestAuth::None {
                anyhow::bail!("key_command has no effect when auth is \"none\"");
            }
            if spec.key_env.is_some() {
                anyhow::bail!("set key_env or key_command, not both");
            }
            validate_key_command(command)?;
        }
        let headers = validate_headers(spec.headers, &auth)?;
        validate_models(&spec.models)?;
        if spec.api == EndpointApi::AnthropicMessages
            && let Some(model) = spec.models.iter().find(|model| {
                let efforts = model.efforts.as_ref();
                efforts.is_some_and(|levels| levels.contains(EffortLevel::Minimal))
            })
        {
            anyhow::bail!(
                "model `{}` lists the effort `minimal`, which anthropic-messages does not have",
                model.id
            );
        }
        if spec.api != EndpointApi::AnthropicMessages {
            if spec.betas_in_body {
                anyhow::bail!("betas_in_body is only for anthropic-messages");
            }
            if let Some(model) = spec.models.iter().find(|model| model.preserved_thinking) {
                anyhow::bail!(
                    "model `{}` sets preserved_thinking, which is only for anthropic-messages",
                    model.id
                );
            }
        }
        Ok(Endpoint {
            name: name.to_string(),
            api: spec.api,
            url: spec.api.url(&base_url),
            auth,
            key_env: spec.key_env,
            key_command: spec.key_command,
            headers,
            betas_in_body: spec.betas_in_body,
            models: spec.models,
        })
    }

    /// The connection id, which is also the provider tag on replies.
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn api(&self) -> EndpointApi {
        self.api
    }

    /// The one URL this endpoint's requests go to.
    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn auth(&self) -> &RequestAuth {
        &self.auth
    }

    pub fn needs_key(&self) -> bool {
        self.auth != RequestAuth::None
    }

    pub fn key_env(&self) -> Option<&str> {
        self.key_env.as_deref()
    }

    /// The program and arguments that print the key.
    pub fn key_command(&self) -> Option<&[String]> {
        self.key_command.as_deref()
    }

    /// Whether `/login` can save a key for it, or `key_env` name one.
    pub fn takes_stored_key(&self) -> bool {
        self.needs_key() && self.key_command.is_none()
    }

    /// Extra headers for each request, including the user agent.
    pub fn headers(&self) -> &[(String, String)] {
        &self.headers
    }

    /// Whether the server takes `anthropic_beta` in the body, and not the
    /// `anthropic-beta` header.
    pub fn betas_in_body(&self) -> bool {
        self.betas_in_body
    }

    pub fn preserved_thinking(&self, model: &str) -> bool {
        self.model(model)
            .is_some_and(|model| model.preserved_thinking)
    }

    pub fn models(&self) -> &[EndpointModel] {
        &self.models
    }

    pub fn max_output_tokens(&self, model: &str) -> Option<u32> {
        self.model(model)?.max_output_tokens
    }

    /// What `model` can be asked for. Only the file can say.
    pub fn effort_support(&self, model: &str) -> EffortSupport {
        match self.model(model).and_then(|model| model.efforts.clone()) {
            Some(levels) => EffortSupport::Levels(levels),
            None => EffortSupport::Unknown,
        }
    }

    /// Budget for `model`, and what its window stands for.
    fn budget(&self, model: &str) -> (Limits, WindowSource) {
        let listed = self.model(model);
        let (mut limits, source) = match listed.and_then(|model| model.context_window) {
            Some(window) => (model_sizes::sized(window), WindowSource::Stated),
            None => (UNLISTED_LIMITS, WindowSource::Unknown),
        };
        if let Some(tokens) = listed.and_then(|model| model.max_output_tokens) {
            limits.reserve = (tokens as usize).min(limits.window / 2);
        }
        (limits, source)
    }

    fn model(&self, id: &str) -> Option<&EndpointModel> {
        self.models.iter().find(|model| model.id == id)
    }
}

fn validate_name(name: &str) -> anyhow::Result<()> {
    let allowed = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-';
    if name.is_empty()
        || name.len() > 64
        || !name.bytes().all(allowed)
        || name.starts_with('-')
        || name.ends_with('-')
    {
        anyhow::bail!("a name is 1 to 64 characters of a-z, 0-9 and inner hyphens");
    }
    if RESERVED_NAMES.contains(&name) {
        anyhow::bail!("this name belongs to a built-in connection; choose another");
    }
    Ok(())
}

fn validate_base_url(value: &str) -> anyhow::Result<String> {
    let url =
        reqwest::Url::parse(value).map_err(|_| anyhow::anyhow!("base_url is not a valid URL"))?;
    if !matches!(url.scheme(), "http" | "https") {
        anyhow::bail!("base_url must start with http:// or https://");
    }
    if !url.username().is_empty() || url.password().is_some() {
        anyhow::bail!("base_url must not contain a user name or password; use auth");
    }
    if url.query().is_some() || url.fragment().is_some() {
        anyhow::bail!("base_url must not contain a query or fragment");
    }
    Ok(url.as_str().trim_end_matches('/').to_string())
}

fn validate_key_command(command: &[String]) -> anyhow::Result<()> {
    let program = command.first().map_or("", String::as_str);
    if program.is_empty() {
        anyhow::bail!("key_command needs a program to run");
    }
    if command.iter().any(|part| part.contains('\0')) {
        anyhow::bail!("key_command holds a NUL character");
    }
    // A relative path would depend on where the command runs.
    if program.contains(std::path::is_separator) && !Path::new(program).is_absolute() {
        anyhow::bail!("key_command takes an absolute path, or the name of a program on PATH");
    }
    Ok(())
}

fn validate_headers(
    headers: BTreeMap<String, String>,
    auth: &RequestAuth,
) -> anyhow::Result<Vec<(String, String)>> {
    let mut valid: Vec<(String, String)> = Vec::new();
    for (name, value) in headers {
        let name = name.to_ascii_lowercase();
        let is_auth = matches!(auth, RequestAuth::Header(used) if used.eq_ignore_ascii_case(&name));
        if is_auth || RESERVED_HEADERS.contains(&name.as_str()) {
            anyhow::bail!("header `{name}` is set by Mote; use auth for keys");
        }
        reqwest::header::HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| anyhow::anyhow!("headers contains an invalid header name"))?;
        reqwest::header::HeaderValue::from_str(&value)
            .map_err(|_| anyhow::anyhow!("header `{name}` has an invalid value"))?;
        if valid.iter().any(|(known, _)| *known == name) {
            anyhow::bail!("header `{name}` is listed twice");
        }
        valid.push((name, value));
    }
    if !valid.iter().any(|(name, _)| name == "user-agent") {
        valid.push(("user-agent".to_string(), USER_AGENT.to_string()));
    }
    Ok(valid)
}

fn validate_models(models: &[EndpointModel]) -> anyhow::Result<()> {
    for (index, model) in models.iter().enumerate() {
        if model.id.trim().is_empty() {
            anyhow::bail!("a model has an empty id");
        }
        if models[..index].iter().any(|known| known.id == model.id) {
            anyhow::bail!("model `{}` is listed twice", model.id);
        }
        if model.context_window == Some(0) || model.max_output_tokens == Some(0) {
            anyhow::bail!("model `{}` has a limit of 0 tokens", model.id);
        }
        if let (Some(window), Some(output)) = (model.context_window, model.max_output_tokens)
            && output as usize >= window
        {
            anyhow::bail!(
                "model `{}` needs max_output_tokens below context_window",
                model.id
            );
        }
    }
    Ok(())
}

fn built_in_sizes(name: &str, spec: BuiltInSpec) -> anyhow::Result<Vec<(ModelKey, usize)>> {
    let models: Vec<EndpointModel> = spec
        .models
        .iter()
        .map(|model| EndpointModel {
            id: model.id.clone(),
            context_window: Some(model.context_window),
            max_output_tokens: None,
            images: true,
            preserved_thinking: false,
            efforts: None,
        })
        .collect();
    validate_models(&models)?;
    Ok(spec
        .models
        .into_iter()
        .map(|model| ((name.to_string(), model.id), model.context_window))
        .collect())
}

/// Connection and model.
type ModelKey = (String, String);

/// What `connections.json` holds.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Endpoints {
    /// Every configured endpoint, in name order.
    configured: Vec<Arc<Endpoint>>,
    /// Sizes the user set for models on built-in connections.
    sizes: BTreeMap<ModelKey, usize>,
    /// Discovered OpenCode Go chat models; bundled list until refreshed.
    go: crate::providers::opencode_go::GoCatalog,
}

impl Endpoints {
    /// Read `connections.json` from the config root. No file means none.
    pub fn load(config_root: &Path) -> anyhow::Result<Endpoints> {
        let path = config_root.join(CONNECTIONS_FILE);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Endpoints::default());
            }
            Err(error) => anyhow::bail!("cannot read {}: {error}", path.display()),
        };
        Endpoints::parse(&text).with_context(|| format!("{}", path.display()))
    }

    pub fn parse(text: &str) -> anyhow::Result<Endpoints> {
        // Entries are read one at a time so an error can name its connection.
        let entries: BTreeMap<String, serde_json::Value> = serde_json::from_str(text)?;
        let mut endpoints = Endpoints::default();
        for (name, value) in entries {
            endpoints
                .add(&name, value)
                .with_context(|| format!("connection `{name}`"))?;
        }
        Ok(endpoints)
    }

    fn add(&mut self, name: &str, value: serde_json::Value) -> anyhow::Result<()> {
        if BuiltinConnection::from_id(name).is_some() {
            let spec = serde_json::from_value(value).map_err(|error| {
                anyhow::anyhow!("{error}; an entry for a built-in connection only sets the context_window of its models")
            })?;
            self.sizes.extend(built_in_sizes(name, spec)?);
            return Ok(());
        }
        let spec = serde_json::from_value(value)?;
        self.configured.push(Arc::new(Endpoint::new(name, spec)?));
        Ok(())
    }

    /// Shared OpenCode Go model catalog (bundled, cached, or refreshed).
    pub fn go(&self) -> crate::providers::opencode_go::GoCatalog {
        self.go.clone()
    }

    /// Whether a model accepts images. Go and configured models use their
    /// metadata; other built-in connections accept them.
    pub fn accepts_images(&self, connection: &str, model: &str) -> bool {
        if connection == OPENCODE_GO_CONNECTION_ID && self.get(connection).is_none() {
            return self.go.lookup(model).is_some_and(|spec| spec.images);
        }
        self.get(connection)
            .is_none_or(|endpoint| endpoint.model(model).is_some_and(|model| model.images))
    }

    /// Request budget for `model` on any connection, and what its window
    /// stands for.
    pub fn budget(&self, connection: &str, model: &str) -> (Limits, WindowSource) {
        if let Some(endpoint) = self.get(connection) {
            return endpoint.budget(model);
        }
        if connection == OPENCODE_GO_CONNECTION_ID {
            return self.go_budget(&self.go.spec_or_unlisted(model));
        }
        match self.sizes.get(&(connection.to_string(), model.to_string())) {
            Some(window) => (model_sizes::sized(*window), WindowSource::Stated),
            None => model_sizes::default_budget(connection, model),
        }
    }

    /// Budget from the same Go metadata snapshot used to prepare a route.
    pub fn go_budget(&self, spec: &GoModelSpec) -> (Limits, WindowSource) {
        let window = self
            .sizes
            .get(&(OPENCODE_GO_CONNECTION_ID.to_string(), spec.id.clone()))
            .copied()
            .or(spec.context_window)
            .or_else(|| model_sizes::window_for(OPENCODE_GO_CONNECTION_ID, &spec.id));
        let (mut limits, source) = match window {
            Some(window) => (model_sizes::sized(window), WindowSource::Stated),
            None => (UNLISTED_LIMITS, WindowSource::Budget),
        };
        if let Some(output) = spec.max_output_tokens {
            limits.reserve = limits.reserve.min(output as usize);
        }
        (limits, source)
    }

    pub fn get(&self, name: &str) -> Option<&Arc<Endpoint>> {
        self.configured
            .iter()
            .find(|endpoint| endpoint.name == name)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Arc<Endpoint>> {
        self.configured.iter()
    }

    /// Where the effort levels of `connection`'s models come from.
    pub fn effort_route(&self, connection: &str) -> EffortRoute {
        if connection == OPENCODE_GO_CONNECTION_ID {
            return EffortRoute::OpenCodeGo(self.go.clone());
        }
        match self.get(connection) {
            Some(endpoint) => EffortRoute::Configured(Arc::clone(endpoint)),
            None => EffortRoute::for_connection(connection),
        }
    }
}

/// Codec for an endpoint with an OpenAI format. Anthropic endpoints go through
/// [`AnthropicGenaiModel`](super::shared_crate::AnthropicGenaiModel) instead.
pub struct EndpointDecoder {
    endpoint: Arc<Endpoint>,
}

impl EndpointDecoder {
    pub fn new(endpoint: Arc<Endpoint>) -> EndpointDecoder {
        EndpointDecoder { endpoint }
    }
}

impl ProviderDecoder for EndpointDecoder {
    fn encode(
        &self,
        resolved: &ResolvedModel,
        req: &Request,
    ) -> Result<EncodedRequest, ModelError> {
        let max_output = self.endpoint.max_output_tokens(&resolved.model_id);
        let body = match self.endpoint.api {
            EndpointApi::OpenAiResponses => {
                let mut body = encode_body(resolved, req)?;
                if let Some(tokens) = max_output {
                    body.insert("max_output_tokens".to_string(), tokens.into());
                }
                body
            }
            EndpointApi::OpenAiChat => {
                ChatCompletionsDecoder::encode_body(resolved, req, max_output)?
            }
            EndpointApi::AnthropicMessages => {
                return Err(ModelError::with_code(
                    crate::contracts::Stop::Failed,
                    "unsupported_connection",
                    "Anthropic endpoints do not use the OpenAI codec",
                ));
            }
        };
        let mut headers = vec![
            ("content-type".to_string(), "application/json".to_string()),
            ("accept".to_string(), "text/event-stream".to_string()),
        ];
        headers.extend(self.endpoint.headers.iter().cloned());
        Ok(EncodedRequest {
            route: self.endpoint.url.clone(),
            headers,
            auth: self.endpoint.auth.clone(),
            body: encode_json(body)?,
        })
    }

    fn session(&self, resolved: &ResolvedModel) -> Box<dyn DecodeSession> {
        match self.endpoint.api {
            EndpointApi::OpenAiResponses => OpenAiDecoder::new().session(resolved),
            EndpointApi::OpenAiChat | EndpointApi::AnthropicMessages => {
                Box::new(ChatSession::new(resolved, Dialect::Compatible))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(entry: &str) -> anyhow::Result<Arc<Endpoint>> {
        Endpoints::parse(&format!("{{\"box\": {entry}}}"))
            .map(|endpoints| Arc::clone(endpoints.get("box").unwrap()))
    }

    #[test]
    fn each_api_builds_its_url_and_default_auth() {
        let x_api_key = RequestAuth::Header("x-api-key".to_string());
        for (api, base, url, auth) in [
            (
                "openai-chat",
                "http://localhost:11434/v1/",
                "http://localhost:11434/v1/chat/completions",
                RequestAuth::Bearer,
            ),
            (
                "openai-responses",
                "https://gw.example/openai/v1",
                "https://gw.example/openai/v1/responses",
                RequestAuth::Bearer,
            ),
            (
                "anthropic-messages",
                "https://gw.example/anthropic",
                "https://gw.example/anthropic/v1/messages",
                x_api_key.clone(),
            ),
            (
                "anthropic-messages",
                "https://gw.example/v1/",
                "https://gw.example/v1/messages",
                x_api_key,
            ),
        ] {
            let endpoint = one(&format!(r#"{{"api": "{api}", "base_url": "{base}"}}"#)).unwrap();
            assert_eq!(endpoint.url(), url);
            assert_eq!(endpoint.auth(), &auth);
            assert_eq!(endpoint.api().name(), api);
        }
    }

    #[test]
    fn go_models_keep_full_windows_output_caps_images_and_overrides() {
        let endpoints = Endpoints::default();
        let mut spec = GoModelSpec::unlisted("fixture");
        spec.context_window = Some(2_000_000);
        spec.max_output_tokens = Some(1024);
        spec.images = true;
        endpoints.go().replace(vec![spec.clone()]);
        assert_eq!(
            endpoints.budget(OPENCODE_GO_CONNECTION_ID, "fixture"),
            (
                Limits {
                    window: 2_000_000,
                    reserve: 1024,
                    framing: UNLISTED_LIMITS.framing
                },
                WindowSource::Stated
            )
        );
        assert!(endpoints.accepts_images(OPENCODE_GO_CONNECTION_ID, "fixture"));
        assert!(!endpoints.accepts_images(OPENCODE_GO_CONNECTION_ID, "unlisted-future"));
        assert_eq!(
            endpoints.budget(OPENCODE_GO_CONNECTION_ID, "unlisted-future"),
            (UNLISTED_LIMITS, WindowSource::Budget)
        );
        let configured = Endpoints::parse(
            r#"{"opencode-go":{"models":[{"id":"fixture","context_window":32000}]}}"#,
        )
        .unwrap();
        assert_eq!(configured.go_budget(&spec).0.window, 32000);
        assert_eq!(configured.go_budget(&spec).0.reserve, 1024);
        let fallback = GoModelSpec::unlisted("deepseek-v4.1-flash");
        assert_eq!(
            endpoints.go_budget(&fallback).0.window,
            model_sizes::window_for(OPENCODE_GO_CONNECTION_ID, &fallback.id).unwrap()
        );
    }

    #[test]
    fn go_messages_uses_go_plan_url_and_anthropic_auth() {
        let spec = crate::providers::opencode_go::GoCatalog::bundled()
            .lookup("claude-haiku-5-5")
            .unwrap();
        let endpoint = Endpoint::for_go(&spec, "conversation").unwrap();
        assert_eq!(
            endpoint.url(),
            "https://opencode.ai/inference/go/anthropic/v1/messages"
        );
        assert_eq!(endpoint.api(), EndpointApi::AnthropicMessages);
        assert_eq!(
            endpoint.auth(),
            &RequestAuth::Header("x-api-key".to_string())
        );
        assert_eq!(endpoint.max_output_tokens(&spec.id), Some(128000));
        assert!(
            endpoint
                .headers()
                .iter()
                .any(|(name, value)| name == SESSION_HEADER && value == "conversation")
        );
    }

    #[test]
    fn mistakes_name_the_connection_and_the_problem() {
        for (entry, problem) in [
            (r#"{"base_url": "http://x/v1"}"#, "missing field `api`"),
            (
                r#"{"api": "openai", "base_url": "http://x"}"#,
                "unknown variant",
            ),
            (
                r#"{"api": "openai-chat", "base_url": "http://x", "baseurl": 1}"#,
                "unknown field",
            ),
            (
                r#"{"api": "openai-chat", "base_url": "localhost:80"}"#,
                "http://",
            ),
            (
                r#"{"api": "openai-chat", "base_url": "http://u:p@x/v1"}"#,
                "password",
            ),
            (
                r#"{"api": "openai-chat", "base_url": "http://x/v1?a=b"}"#,
                "query",
            ),
            (
                r#"{"api": "openai-chat", "base_url": "http://x", "auth": "none", "key_env": "K"}"#,
                "key_env",
            ),
            (
                r#"{"api": "openai-chat", "base_url": "http://x", "auth": "none", "key_command": ["k"]}"#,
                "no effect",
            ),
            (
                r#"{"api": "openai-chat", "base_url": "http://x", "key_env": "K", "key_command": ["k"]}"#,
                "not both",
            ),
            (
                r#"{"api": "openai-chat", "base_url": "http://x", "key_command": "k token"}"#,
                "expected a sequence",
            ),
            (
                r#"{"api": "openai-chat", "base_url": "http://x", "key_command": []}"#,
                "a program to run",
            ),
            (
                r#"{"api": "openai-chat", "base_url": "http://x", "key_command": ["./token.sh"]}"#,
                "absolute path",
            ),
            (
                r#"{"api": "openai-chat", "base_url": "http://x", "headers": {"Authorization": "a"}}"#,
                "use auth",
            ),
            (
                r#"{"api": "openai-chat", "base_url": "http://x", "models": [{"id": "a"}, {"id": "a"}]}"#,
                "listed twice",
            ),
            (
                r#"{"api": "openai-chat", "base_url": "http://x", "models": [{"id": "a", "context_window": 10, "max_output_tokens": 10}]}"#,
                "below context_window",
            ),
            (
                r#"{"api": "openai-chat", "base_url": "http://x", "betas_in_body": true}"#,
                "only for anthropic-messages",
            ),
            (
                r#"{"api": "openai-responses", "base_url": "http://x", "models": [{"id": "a", "preserved_thinking": true}]}"#,
                "`a` sets preserved_thinking",
            ),
        ] {
            let error = format!("{:#}", one(entry).unwrap_err());
            assert!(error.contains("connection `box`"), "{error}");
            assert!(error.contains(problem), "{error} should mention {problem}");
        }
    }

    #[test]
    fn names_cannot_shadow_a_built_in_connection_or_escape_the_key_store() {
        for name in [
            "openai", "api-key", "chatgpt", "go", "Box", "a/b", "..", "-a", "a_b", "",
        ] {
            let text = format!(r#"{{"{name}": {{"api": "openai-chat", "base_url": "http://x"}}}}"#);
            assert!(Endpoints::parse(&text).is_err(), "{name:?} was accepted");
        }
    }

    #[test]
    fn connections_json_names_follow_the_built_in_and_reserved_spellings() {
        let endpoint = r#"{"api": "openai-chat", "base_url": "http://x"}"#;
        for name in ["chatgpt", "api-key", "anthropic", "opencode-go"] {
            let error = format!(
                "{:#}",
                Endpoints::parse(&format!("{{\"{name}\": {endpoint}}}")).unwrap_err()
            );
            assert!(
                error.contains("only sets the context_window"),
                "{name}: {error}"
            );
            let sizes =
                format!(r#"{{"{name}": {{"models": [{{"id": "m", "context_window": 9000}}]}}}}"#);
            assert_eq!(
                Endpoints::parse(&sizes).unwrap().iter().count(),
                0,
                "{name}"
            );
        }
        for name in [
            "openai",
            "openai-api-key",
            "openai-chatgpt",
            "claude",
            "opencode",
            "go",
            "offline",
        ] {
            let error = format!(
                "{:#}",
                Endpoints::parse(&format!("{{\"{name}\": {endpoint}}}")).unwrap_err()
            );
            assert!(
                error.contains("belongs to a built-in connection"),
                "{name}: {error}"
            );
        }
        for name in ["api_key", "opencode_go", "CHATGPT", "Claude"] {
            let error = format!(
                "{:#}",
                Endpoints::parse(&format!("{{\"{name}\": {endpoint}}}")).unwrap_err()
            );
            assert!(error.contains("a name is 1 to 64"), "{name}: {error}");
        }
    }

    #[test]
    fn a_built_in_connection_takes_model_sizes_and_nothing_else() {
        let endpoints = Endpoints::parse(
            r#"{"anthropic": {"models": [
                {"id": "claude-opus-5-6", "context_window": 2000000},
                {"id": "claude-next", "context_window": 16000}
            ]}}"#,
        )
        .unwrap();
        let budget = |connection, model| {
            let (limits, source) = endpoints.budget(connection, model);
            (limits.window, limits.reserve, source)
        };
        let stated = WindowSource::Stated;
        // The user's number wins over the cap, and reaches unlisted models.
        assert_eq!(
            budget("anthropic", "claude-opus-5-6"),
            (2_000_000, 8_000, stated)
        );
        assert_eq!(budget("anthropic", "claude-next"), (16_000, 4_000, stated));
        assert_eq!(
            budget("opencode-go", "claude-opus-5-6").0,
            1_000_000,
            "another connection keeps its own size"
        );
        assert_eq!(endpoints.iter().count(), 0, "it is not an endpoint");

        for (entry, problem) in [
            (
                r#"{"base_url": "http://x", "models": []}"#,
                "only sets the context_window",
            ),
            (r#"{"models": [{"id": "a"}]}"#, "missing field"),
            (
                r#"{"models": [{"id": "a", "context_window": 0}]}"#,
                "0 tokens",
            ),
            (
                r#"{"models": [{"id": "a", "context_window": 9}, {"id": "a", "context_window": 9}]}"#,
                "listed twice",
            ),
        ] {
            let error = format!(
                "{:#}",
                Endpoints::parse(&format!("{{\"anthropic\": {entry}}}")).unwrap_err()
            );
            assert!(error.contains("connection `anthropic`"), "{error}");
            assert!(error.contains(problem), "{error} should mention {problem}");
        }
    }

    #[test]
    fn efforts_are_read_in_order_and_only_where_the_api_has_them() {
        let entry = |api: &str, efforts: &str| {
            one(&format!(
                r#"{{"api": "{api}", "base_url": "http://x",
                    "models": [{{"id": "a", "efforts": {efforts}}}]}}"#
            ))
        };
        let support = entry("openai-chat", r#"["off", "minimal", "max"]"#)
            .unwrap()
            .effort_support("a");
        assert_eq!(
            support.levels().unwrap().levels(),
            [EffortLevel::Off, EffortLevel::Minimal, EffortLevel::Max]
        );
        for (api, efforts, problem) in [
            ("openai-chat", "[]", "no effort levels"),
            ("openai-chat", r#"["high", "low"]"#, "out of order"),
            ("openai-chat", r#"["low", "low"]"#, "listed twice"),
            ("openai-chat", r#"["huge"]"#, "unknown variant"),
            ("anthropic-messages", r#"["minimal"]"#, "`minimal`"),
        ] {
            let error = format!("{:#}", entry(api, efforts).unwrap_err());
            assert!(error.contains(problem), "{error} should mention {problem}");
        }
    }

    #[test]
    fn limits_follow_the_model_and_leave_room_for_a_reply() {
        let endpoint = one(
            r#"{"api": "openai-chat", "base_url": "http://x", "models": [
                {"id": "plain"},
                {"id": "small", "context_window": 16000},
                {"id": "both", "context_window": 200000, "max_output_tokens": 32000}
            ]}"#,
        )
        .unwrap();
        let pair = |model| {
            let (limits, _) = endpoint.budget(model);
            (limits.window, limits.reserve)
        };
        assert_eq!(pair("unlisted"), (100_000, 1_000));
        assert_eq!(pair("plain"), (100_000, 1_000));
        assert_eq!(pair("small"), (16_000, 4_000));
        assert_eq!(pair("both"), (200_000, 32_000));
    }

    #[test]
    fn a_configured_model_takes_images_only_when_the_file_says_so() {
        let endpoints = Endpoints::parse(
            r#"{"box": {"api": "openai-chat", "base_url": "http://x", "models": [
                {"id": "sees", "images": true}, {"id": "plain"}
            ]}}"#,
        )
        .unwrap();
        for (connection, model, accepts) in [
            ("box", "sees", true),
            ("box", "plain", false),
            ("box", "unlisted", false),
            ("anthropic", "claude-next", true),
        ] {
            assert_eq!(
                endpoints.accepts_images(connection, model),
                accepts,
                "{model}"
            );
        }
    }

    #[test]
    fn a_missing_file_is_empty_and_a_broken_one_names_its_path() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(Endpoints::load(root.path()).unwrap(), Endpoints::default());
        std::fs::write(root.path().join(CONNECTIONS_FILE), "{").unwrap();
        let error = format!("{:#}", Endpoints::load(root.path()).unwrap_err());
        assert!(error.contains(CONNECTIONS_FILE), "{error}");
    }

    #[test]
    fn debug_output_leaves_out_header_values() {
        let endpoint = one(
            r#"{"api": "openai-chat", "base_url": "http://x", "headers": {"x-team": "private"}}"#,
        )
        .unwrap();
        assert!(!format!("{endpoint:?}").contains("private"));
    }
}
