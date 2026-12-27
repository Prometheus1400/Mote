//! Offline wire fixtures for every advertised (route, model, level).
//!
//! The advertised set is read from the exact capability table: each
//! candidate (route, model) is checked with `capability`, and every supported
//! level is resolved through the runtime route resolution and encoded by the
//! provider's own request encoder. Nothing is sent: a level that cannot encode
//! fails this test instead of being advertised. No credentials, network or
//! model service is involved.

use mote::contracts::{Entry, Limits, Message, Request};
use mote::effort::{
    ANTHROPIC_GENAI_MESSAGES, EffortChoice, EffortLevel, EffortSupport, OPENAI_RESPONSES_API_KEY,
    OPENAI_RESPONSES_CHATGPT, OPENCODE_GO_COMPLETIONS, ResolveMode, ResolvedEffort, capability,
    resolve_for_route,
};
use mote::providers::catalog::{API_KEY_CONNECTION_ID, OPENCODE_GO_CONNECTION_ID};
use mote::providers::openai::OpenAiDecoder;
use mote::providers::opencode_go::OpenCodeGoDecoder;
use mote::providers::shared_crate::to_genai_chat_request;
use mote::providers::{ConnectionKind, ProviderDecoder, ResolvedModel};

const CHATGPT_CONNECTION_ID: &str = "chatgpt";
const ANTHROPIC_CONNECTION_ID: &str = "anthropic";

/// Every model named in the capability table, on every route it could appear.
const MODELS: [&str; 14] = [
    "gpt-5.1",
    "gpt-5.2",
    "gpt-5.4",
    "gpt-6-luna",
    "gpt-6-sol",
    "gpt-6.1-sol",
    "gpt-6.3-astra",
    "deepseek-v4.1-flash",
    "claude-opus-4-5",
    "claude-opus-4-5-20251101",
    "claude-sonnet-4-5",
    "claude-sonnet-4-5-20250929",
    "claude-opus-4-6",
    "claude-sonnet-4-6",
];

/// (provider, protocol, connection id, connection kind) for each provider route.
fn routes() -> [(&'static str, &'static str, &'static str, ConnectionKind); 4] {
    [
        (
            "openai",
            OPENAI_RESPONSES_API_KEY,
            API_KEY_CONNECTION_ID,
            ConnectionKind::ApiKey,
        ),
        (
            "openai",
            OPENAI_RESPONSES_CHATGPT,
            CHATGPT_CONNECTION_ID,
            ConnectionKind::ChatGptSubscription,
        ),
        (
            "opencode-go",
            OPENCODE_GO_COMPLETIONS,
            OPENCODE_GO_CONNECTION_ID,
            ConnectionKind::ApiKey,
        ),
        (
            "anthropic",
            ANTHROPIC_GENAI_MESSAGES,
            ANTHROPIC_CONNECTION_ID,
            ConnectionKind::ApiKey,
        ),
    ]
}

fn resolved_model(
    provider: &str,
    connection: &str,
    kind: ConnectionKind,
    model: &str,
) -> ResolvedModel {
    ResolvedModel {
        alias: model.to_string(),
        effort_support: EffortSupport::Unknown,
        model_id: model.to_string(),
        connection_id: connection.to_string(),
        kind,
        provider: provider.to_string(),
        limits: Limits {
            window: 200_000,
            reserve: 8_000,
            framing: 100,
        },
    }
}

fn request(model: &str, connection: &str, effort: ResolvedEffort) -> Request {
    Request {
        web_search: false,
        effort,
        model: model.to_string(),
        connection: connection.to_string(),
        input: vec![
            Message::Instruction("be brief".to_string()),
            Message::Conversation(Entry::User("hi".to_string())),
        ],
        tools: Vec::new(),
    }
}

/// Encode one resolved request with the provider's own encoder.
fn encode(
    provider: &str,
    protocol: &str,
    resolved: &ResolvedModel,
    req: &Request,
) -> Result<(), String> {
    let outcome = match (provider, protocol) {
        ("openai", _) => OpenAiDecoder::new().encode(resolved, req).map(|_| ()),
        ("opencode-go", _) => OpenCodeGoDecoder::new("ses_fixture")
            .encode(resolved, req)
            .map(|_| ()),
        ("anthropic", _) => to_genai_chat_request(resolved, req).map(|_| ()),
        other => panic!("no encoder registered for {other:?}"),
    };
    outcome.map_err(|error| format!("{error:?}"))
}

#[test]
fn every_advertised_route_model_and_level_encodes_without_error() {
    let mut advertised = 0usize;
    let mut models_seen = std::collections::BTreeSet::new();
    let mut failures = Vec::new();
    for (provider, protocol, connection, kind) in routes() {
        for model in MODELS {
            let support = capability(provider, protocol, model);
            let Some(levels) = support.levels() else {
                continue;
            };
            for &level in levels.levels() {
                advertised += 1;
                models_seen.insert(model);
                let label = format!("{provider}/{protocol}/{connection}/{model}/{level:?}");
                let effort = match resolve_for_route(
                    provider,
                    protocol,
                    model,
                    EffortChoice::Level(level),
                    ResolveMode::Explicit,
                ) {
                    Ok(effort) => effort,
                    Err(error) => {
                        failures.push(format!("{label}: resolution {error:?}"));
                        continue;
                    }
                };
                let resolved = resolved_model(provider, connection, kind.clone(), model);
                let req = request(model, connection, effort);
                if let Err(error) = encode(provider, protocol, &resolved, &req) {
                    failures.push(format!("{label}: encode {error}"));
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "advertised levels that cannot encode:\n{}",
        failures.join("\n")
    );

    // Guard against a shrunken table: every listed model must be advertised somewhere.
    let expected_models: Vec<&str> = MODELS.to_vec();
    let missing: Vec<&str> = expected_models
        .iter()
        .copied()
        .filter(|model| !models_seen.contains(model))
        .collect();
    assert!(
        missing.is_empty(),
        "listed models with no advertised level: {missing:?}"
    );
    assert!(advertised > 0, "no advertised levels");
}

#[test]
fn explicit_levels_reach_each_wire_shape() {
    // Spot checks that the native form on each encoder matches its table row.
    let openai = resolve_for_route(
        "openai",
        OPENAI_RESPONSES_API_KEY,
        "gpt-5.2",
        EffortChoice::Level(EffortLevel::Off),
        ResolveMode::Explicit,
    )
    .unwrap();
    let body = OpenAiDecoder::new()
        .encode(
            &resolved_model(
                "openai",
                API_KEY_CONNECTION_ID,
                ConnectionKind::ApiKey,
                "gpt-5.2",
            ),
            &request("gpt-5.2", API_KEY_CONNECTION_ID, openai),
        )
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&body.body).unwrap();
    assert_eq!(body["reasoning"]["effort"], "none");

    let go = resolve_for_route(
        "opencode-go",
        OPENCODE_GO_COMPLETIONS,
        "deepseek-v4.1-flash",
        EffortChoice::Level(EffortLevel::Max),
        ResolveMode::Explicit,
    )
    .unwrap();
    assert!(
        encode(
            "opencode-go",
            OPENCODE_GO_COMPLETIONS,
            &resolved_model(
                "opencode-go",
                OPENCODE_GO_CONNECTION_ID,
                ConnectionKind::ApiKey,
                "deepseek-v4.1-flash"
            ),
            &request("deepseek-v4.1-flash", OPENCODE_GO_CONNECTION_ID, go),
        )
        .is_ok()
    );
}
