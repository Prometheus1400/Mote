//! Phase 6D release contracts: the SAME in-process Lua plugin
//! (one `lookup` tool + one widget view) exercised against both
//! adapters and both frontends, entirely offline (ADR 0080 —
//! scripted fixtures only, no credentials, providers, or network):
//!
//! | leg | adapter path | frontend |
//! |---|---|---|
//! | `openai_headless_*` | `ProviderClient` + `OpenAiDecoder` over the strict fixture transport | `PersistentHeadless::turn` |
//! | `anthropic_headless_*` | `to_genai_chat_request` + `AnthropicStreamTranslator` over synthetic genai events (`tests/support/anthropic.rs`) | `PersistentHeadless::turn` |
//! | `openai_terminal_*` | same OpenAI path | actual `terminal::run_terminal` with captured input |
//! | `anthropic_terminal_*` | same Anthropic path | actual `terminal::run_terminal` with captured input |
//!
//! The Anthropic leg never constructs a live genai client: genai's
//! transport is not injectable, so conversion and stream decoding
//! are tested separately with explicit synthetic events (the 6C
//! allowance) and the live wire path stays unverified — see the
//! module docs in `src/providers/shared_crate.rs`.
//!
//! Every leg also carries a deliberately broken plugin (registers a
//! view + tool, then errors in `setup`): its registrations must be
//! rolled back, a setup diagnostic must name it, and the good
//! plugin plus the bundled `mote-status` look (spinner +
//! queue views) must be unaffected.

#[allow(dead_code)]
#[path = "support/anthropic.rs"]
mod anthropic_support;
#[path = "support/jsonl.rs"]
mod jsonl;
#[path = "support/presets.rs"]
mod presets;
#[allow(dead_code)]
#[path = "support/transport.rs"]
mod transport_support;

use mote::headless::PreparedRoute;
use std::collections::VecDeque;
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use genai::chat::ChatStreamEvent;
use serde_json::{Value, json};
use tempfile::TempDir;

use mote::contracts::{
    CancelToken, Entry, Event, Limits, Model, ModelAddress, ModelError, ModelResolver, Observe,
    Outcome, Pending, Preview, Record, RecordData, Reply, Request, Status, Stop, TurnId,
};
use mote::extensions::assets::{BundledAsset, BundledSources, embedded_modules};

/// The embedded working-indicator module the presets plugin shares.
fn activity_asset() -> &'static BundledAsset {
    embedded_modules()
        .find(|module| module.owner == "mote.ui.presets/activity.lua")
        .expect("activity module is embedded")
}
use mote::headless::{PersistentConfig, PersistentHeadless};
use mote::providers::openai::{OpenAiDecoder, RESPONSES_ROUTE};
use mote::providers::shared_crate::{AnthropicStreamTranslator, to_genai_chat_request};
use mote::providers::{
    AliasResolver, ConnectionKind, Credential, CredentialSource, ProviderClient, ResolvedModel,
    SessionUpdate, StaticCatalog, StaticCredentialSource, Transport,
};
use mote::runtime::FixedResolver;
use mote::terminal::{
    CaptureSink, InputEvent, LoopConfig, ManualClock, SharedQueueInput, TraceEntry, WriteKind,
    run_terminal,
};

use anthropic_support::{
    anthropic_resolved, expected_tool_reply, neutral_request, text_complete_events,
    tool_exchange_events,
};
use transport_support::{Expect, ScriptedResponse, StrictTransport};

const DEADLOCK: Duration = Duration::from_secs(20);
const OPENAI_MODEL: &str = "gpt-fake";
const OPENAI_CONNECTION: &str = "fixture-openai";
const OPENAI_CALL_ID: &str = "call_lookup_1";
const OPENAI_FINAL: &str = "Checked the plugin weather tool.";
const PLUGIN_RESULT: &str = "sunny in Paris (metric) [plugin-lookup]";
const PROMPT: &str = "Weather in Paris?";

async fn within<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(DEADLOCK, future)
        .await
        .expect("deadlock guard expired")
}

fn limits() -> Limits {
    Limits {
        window: 100_000,
        reserve: 1_000,
        framing: 100,
    }
}

// ---------------------------------------------------------------------------
// The one plugin under contract, plus a broken companion.
// ---------------------------------------------------------------------------

const LOOKUP_PLUGIN: &str = r#"return { setup = function()
    mote.register_tool("lookup", function(call)
        local args = call.args or {}
        local city = args.city or "?"
        local units = args.units or "metric"
        return "sunny in " .. city .. " (" .. units .. ") [plugin-lookup]"
    end, { type = "object",
           properties = { city = { type = "string" }, units = { type = "string" } },
           required = { "city" } })
    mote.register_view({ id = "release-status", area = "above-composer", focusable = false,
        render = function(_arg) return { lines = { "release-widget" } } end })
end }"#;

const BROKEN_PLUGIN: &str = r#"return { setup = function()
    mote.register_view({ id = "broken-view", area = "main", focusable = false,
        render = function() return { lines = { "broken" } } end })
    mote.register_tool("broken_tool", function() return "broken" end)
    error("release-contract boom")
end }"#;

// ---------------------------------------------------------------------------
// Harness.
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Progress {
    events: Mutex<Vec<(TurnId, Event)>>,
    done: tokio::sync::Notify,
}

impl Progress {
    fn failed(&self) -> bool {
        self.events
            .lock()
            .unwrap()
            .iter()
            .any(|(_, event)| matches!(event, Event::Failed(_)))
    }
}

struct Fx {
    _root: TempDir,
    work: PathBuf,
    store_root: PathBuf,
    home: PathBuf,
    init: PathBuf,
    progress: Arc<Progress>,
}

impl Fx {
    fn new() -> Fx {
        let root = TempDir::new().unwrap();
        let work = root.path().join("work");
        let store_root = root.path().join("store");
        let home = root.path().join("home");
        for dir in [&work, &store_root, &home] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let mut fx = Fx {
            _root: root,
            work,
            store_root,
            home,
            init: PathBuf::new(),
            progress: Arc::new(Progress::default()),
        };
        fx.write("plugins/broken.lua", BROKEN_PLUGIN);
        fx.write("plugins/lookup-plugin.lua", LOOKUP_PLUGIN);
        fx.init = fx.write(
            "plugins/init.lua",
            r#"return { { name = "mote.ui.presets", opts = { preset = "mote-status" } }, "./broken.lua", "./lookup-plugin.lua" }"#,
        );
        fx
    }

    fn write(&self, rel: &str, contents: &str) -> PathBuf {
        let path = self.work.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, contents).unwrap();
        path
    }

    fn headless(
        &self,
        model: Arc<dyn Model>,
        resolver: Arc<dyn ModelResolver>,
    ) -> Arc<PersistentHeadless> {
        let progress = Arc::clone(&self.progress);
        let observe: Observe = Arc::new(move |turn: TurnId, event: Event| {
            let terminal = matches!(event, Event::Completed(_) | Event::Failed(_));
            progress.events.lock().unwrap().push((turn, event));
            if terminal {
                progress.done.notify_one();
            }
        });
        Arc::new(PersistentHeadless::new(PersistentConfig {
            init: Some(jsonl::init(&self.store_root, Some(self.init.clone()))),
            home: Some(self.home.clone()),
            store_root: self.store_root.clone(),
            directory: self.work.clone(),
            route: Some(PreparedRoute {
                model,
                resolver,
                limits: limits(),
            }),
            model_alias: None,
            observe,
        }))
    }

    fn records(&self, session: &str) -> Vec<Record> {
        let path = self.store_root.join(format!("{session}.jsonl"));
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("cannot read {}: {err}", path.display()));
        let mut lines = text.lines();
        let header: Value = serde_json::from_str(lines.next().expect("header line")).unwrap();
        assert_eq!(header["mote_header"], json!(1), "first line is the header");
        lines
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                let data: RecordData = serde_json::from_str(line).expect("record line decodes");
                Record::from(data)
            })
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Shared assertions.
// ---------------------------------------------------------------------------

fn assert_bundled_status_and_plugin(hl: &PersistentHeadless) {
    let host = hl.ui_host().expect("VM opened by create");
    let views = host.view_registrations();
    for id in ["spinner", "queue"] {
        let view = views
            .iter()
            .find(|v| v.owner == "mote.ui.presets" && v.view_id == id)
            .unwrap_or_else(|| panic!("mote-status view '{id}' registered: {views:?}"));
        assert_eq!(view.area, "above-composer", "{view:?}");
        assert!(!view.focusable, "{view:?}");
    }
    let widget = views
        .iter()
        .find(|v| v.view_id == "release-status")
        .expect("plugin widget view registered");
    assert_eq!(widget.area, "above-composer", "{widget:?}");
    assert!(
        !views.iter().any(|v| v.view_id == "broken-view"),
        "rolled-back plugin view must be absent: {views:?}"
    );
}

fn assert_broken_setup_diagnostic(hl: &PersistentHeadless) {
    let diagnostics = hl.diagnostics();
    assert!(
        diagnostics.iter().any(|d| {
            d.owner
                .as_deref()
                .is_some_and(|owner| owner.contains("broken"))
                && d.message.contains("release-contract boom")
        }),
        "setup rollback diagnostic present: {diagnostics:?}"
    );
}

fn assert_lookup_exchange(records: &[Record], expected_call_id: &str, final_text: &str) {
    let assistants: Vec<&Reply> = records
        .iter()
        .filter_map(|record| match &record.entry {
            Entry::Assistant(reply) => Some(reply),
            _ => None,
        })
        .collect();
    assert_eq!(assistants.len(), 2, "two assistant replies: {records:?}");
    assert_eq!(assistants[0].calls.len(), 1, "{:?}", assistants[0].calls);
    let call = &assistants[0].calls[0];
    assert_eq!(call.id, expected_call_id, "exact call identity");
    assert_eq!(call.name, "lookup", "exact call name");
    let args: Value = serde_json::from_str(&call.args).expect("call args are JSON");
    assert_eq!(
        args,
        json!({"city": "Paris", "units": "metric"}),
        "exact call arguments"
    );
    let outcomes: Vec<&Outcome> = records
        .iter()
        .filter_map(|record| match &record.entry {
            Entry::Tool(outcome) if outcome.id == expected_call_id => Some(outcome),
            _ => None,
        })
        .collect();
    assert_eq!(outcomes.len(), 1, "one tool outcome: {records:?}");
    assert_eq!(outcomes[0].status, Status::Succeeded);
    assert_eq!(outcomes[0].content, PLUGIN_RESULT, "exact plugin result");
    assert_eq!(assistants[1].text, final_text, "exact final text");
    assert!(assistants[1].calls.is_empty());
}

// ---------------------------------------------------------------------------
// OpenAI leg: real ProviderClient over the strict fixture transport.
// ---------------------------------------------------------------------------

fn openai_resolved() -> ResolvedModel {
    ResolvedModel {
        alias: "fast".to_string(),
        effort_support: mote::effort::EffortSupport::Unknown,
        model_id: OPENAI_MODEL.to_string(),
        connection_id: OPENAI_CONNECTION.to_string(),
        kind: ConnectionKind::ApiKey,
        provider: "openai".to_string(),
        limits: limits(),
    }
}

fn openai_client(transport: Arc<StrictTransport>) -> Arc<ProviderClient> {
    let catalog = Arc::new(StaticCatalog::new(vec![openai_resolved()]));
    let credentials = StaticCredentialSource::new().with_credential(
        OPENAI_CONNECTION,
        Credential::api_key(OPENAI_CONNECTION, "sk-fixture-synthetic"),
    );
    Arc::new(ProviderClient::new(
        catalog as Arc<dyn AliasResolver>,
        Arc::new(credentials) as Arc<dyn CredentialSource>,
        transport as Arc<dyn Transport>,
        Arc::new(OpenAiDecoder::new()),
    ))
}

fn openai_resolver() -> Arc<dyn ModelResolver> {
    Arc::new(FixedResolver::new(ModelAddress {
        model: OPENAI_MODEL.to_string(),
        connection: OPENAI_CONNECTION.to_string(),
    }))
}

struct Seq(u64);

impl Seq {
    fn event(&mut self, mut value: Value) -> String {
        value
            .as_object_mut()
            .expect("event object")
            .insert("sequence_number".to_string(), json!(self.0));
        self.0 += 1;
        let ty = value["type"].as_str().expect("event type").to_string();
        format!("event: {ty}\ndata: {value}\n\n")
    }
}

fn usage(input: u64, output: u64) -> Value {
    json!({
        "input_tokens": input,
        "output_tokens": output,
        "total_tokens": input + output,
        "input_tokens_details": {"cached_tokens": 0},
        "output_tokens_details": {"reasoning_tokens": 1},
    })
}

fn openai_call_sse() -> String {
    let mut seq = Seq(0);
    let args = r#"{"city":"Paris","units":"metric"}"#;
    let mut body = seq.event(json!({
        "type": "response.created",
        "response": {"id": "resp_lookup", "object": "response", "status": "in_progress", "model": OPENAI_MODEL},
    }));
    body.push_str(&seq.event(json!({
        "type": "response.output_item.added", "output_index": 0,
        "item": {"type": "function_call", "id": "fc_lookup", "call_id": OPENAI_CALL_ID, "name": "lookup", "arguments": ""},
    })));
    let third = args.len() / 3;
    for part in [&args[..third], &args[third..2 * third], &args[2 * third..]] {
        body.push_str(&seq.event(json!({
            "type": "response.function_call_arguments.delta",
            "item_id": "fc_lookup", "output_index": 0, "delta": part,
        })));
    }
    body.push_str(&seq.event(json!({
        "type": "response.function_call_arguments.done",
        "item_id": "fc_lookup", "output_index": 0, "name": "lookup", "arguments": args,
    })));
    body.push_str(&seq.event(json!({
        "type": "response.output_item.done", "output_index": 0,
        "item": {"type": "function_call", "id": "fc_lookup", "call_id": OPENAI_CALL_ID, "name": "lookup", "arguments": args},
    })));
    body.push_str(&seq.event(json!({
        "type": "response.completed",
        "response": {
            "id": "resp_lookup", "object": "response", "status": "completed", "model": OPENAI_MODEL,
            "output": [{"type": "function_call", "id": "fc_lookup", "call_id": OPENAI_CALL_ID,
                        "name": "lookup", "arguments": args, "status": "completed"}],
            "usage": usage(20, 15),
        },
    })));
    body
}

fn openai_text_sse() -> String {
    let mut seq = Seq(0);
    let mut body = seq.event(json!({
        "type": "response.created",
        "response": {"id": "resp_final", "object": "response", "status": "in_progress", "model": OPENAI_MODEL},
    }));
    body.push_str(&seq.event(json!({
        "type": "response.output_text.delta",
        "item_id": "msg_1", "output_index": 0, "content_index": 0, "delta": OPENAI_FINAL,
    })));
    body.push_str(&seq.event(json!({
        "type": "response.output_text.done",
        "item_id": "msg_1", "output_index": 0, "content_index": 0, "text": OPENAI_FINAL,
    })));
    body.push_str(&seq.event(json!({
        "type": "response.completed",
        "response": {
            "id": "resp_final", "object": "response", "status": "completed", "model": OPENAI_MODEL,
            "output": [{"type": "message", "id": "msg_1", "role": "assistant",
                        "content": [{"type": "output_text", "text": OPENAI_FINAL}]}],
            "usage": usage(10, 5),
        },
    })));
    body
}

fn queue_openai_frames(transport: &StrictTransport) {
    transport.expect(Expect::new(
        OPENAI_CONNECTION,
        RESPONSES_ROUTE,
        ScriptedResponse::sse(&openai_call_sse()),
    ));
    transport.expect(Expect::new(
        OPENAI_CONNECTION,
        RESPONSES_ROUTE,
        ScriptedResponse::sse(&openai_text_sse()),
    ));
}

/// Both scripted OpenAI frames were consumed exactly once, the
/// first request offered the plugin's `lookup` tool (and not the
/// rolled-back tool), and the second carried the exact call
/// identity plus the plugin's result back to the model.
fn assert_openai_frames(transport: &StrictTransport) {
    transport.assert_complete();
    assert_eq!(
        transport.seen_count(OPENAI_CONNECTION),
        2,
        "{}",
        transport.summary()
    );
    let seen = transport.seen();
    let first: Value = serde_json::from_slice(&seen[0].body).expect("first body is JSON");
    let tool_names: Vec<&str> = first["tools"]
        .as_array()
        .expect("top-level tools array")
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert!(
        tool_names.contains(&"lookup"),
        "plugin tool offered: {tool_names:?}"
    );
    assert!(
        !tool_names.contains(&"broken_tool"),
        "rolled-back tool not offered: {tool_names:?}"
    );
    let second = String::from_utf8_lossy(&seen[1].body);
    assert!(
        second.contains(OPENAI_CALL_ID),
        "second request carries exact call id: {second}"
    );
    assert!(
        second.contains(PLUGIN_RESULT),
        "second request carries exact plugin result: {second}"
    );
}

// ---------------------------------------------------------------------------
// Anthropic leg: conversion + translator over synthetic events.
// A test-local Model runs the pure 6C seams per attempt; no live
// genai client is constructed (its transport is not injectable).
// ---------------------------------------------------------------------------

struct SyntheticAnthropic {
    resolved: ResolvedModel,
    scripts: Mutex<VecDeque<Vec<ChatStreamEvent>>>,
    requests: Mutex<Vec<Request>>,
    converted: Mutex<Vec<String>>,
}

impl SyntheticAnthropic {
    fn new(scripts: Vec<Vec<ChatStreamEvent>>) -> Arc<SyntheticAnthropic> {
        Arc::new(SyntheticAnthropic {
            resolved: anthropic_resolved(),
            scripts: Mutex::new(scripts.into()),
            requests: Mutex::new(Vec::new()),
            converted: Mutex::new(Vec::new()),
        })
    }

    fn converted_debug(&self) -> Vec<String> {
        self.converted.lock().unwrap().clone()
    }
}

impl Model for SyntheticAnthropic {
    fn attempt(
        &self,
        req: Arc<Request>,
        cancel: CancelToken,
        emit: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        if cancel.is_cancelled() {
            return Box::pin(async { Err(ModelError::new(Stop::Cancelled)) });
        }
        // Pure conversion first (fails exactly like the live path),
        // recorded so tests can assert what would have been sent.
        let converted = match to_genai_chat_request(&self.resolved, &req) {
            Ok((chat_req, _opts)) => format!("{chat_req:?}"),
            Err(error) => return Box::pin(async move { Err(error) }),
        };
        self.converted.lock().unwrap().push(converted);
        self.requests.lock().unwrap().push((*req).clone());
        let events = self
            .scripts
            .lock()
            .unwrap()
            .pop_front()
            .expect("synthetic anthropic script exhausted: unexpected extra attempt");
        let resolved = self.resolved.clone();
        Box::pin(async move {
            let mut translator = AnthropicStreamTranslator::new(resolved);
            for event in events {
                match translator.push(event, &*emit) {
                    SessionUpdate::Completed(reply) => return Ok(reply),
                    SessionUpdate::Stopped(error) => return Err(error),
                    SessionUpdate::Pending => {}
                }
            }
            match translator.finish() {
                SessionUpdate::Completed(reply) => Ok(reply),
                SessionUpdate::Stopped(error) => Err(error),
                SessionUpdate::Pending => Err(ModelError::with_code(
                    Stop::Failed,
                    "pending_after_finish",
                    "translator pending after finish",
                )),
            }
        })
    }
}

fn anthropic_resolver() -> Arc<dyn ModelResolver> {
    Arc::new(FixedResolver::new(ModelAddress {
        model: "claude-fake".to_string(),
        connection: "anthropic-1".to_string(),
    }))
}

fn assert_anthropic_converted(model: &SyntheticAnthropic) {
    let converted = model.converted_debug();
    assert_eq!(converted.len(), 2, "two conversions: {converted:?}");
    // Attempt 1: system prompt, user turn, the plugin's lookup tool.
    assert!(converted[0].contains("system:"), "{}", converted[0]);
    assert!(converted[0].contains(PROMPT), "{}", converted[0]);
    assert!(converted[0].contains("lookup"), "{}", converted[0]);
    assert!(converted[0].contains("Paris"), "{}", converted[0]);
    // Attempt 2: the exact call id and plugin result travel back.
    assert!(converted[1].contains("toolu_01"), "{}", converted[1]);
    assert!(converted[1].contains(PLUGIN_RESULT), "{}", converted[1]);
    assert!(
        !converted[0].contains("broken_tool") && !converted[1].contains("broken_tool"),
        "rolled-back tool never converted: {converted:?}"
    );
}

// ---------------------------------------------------------------------------
// Pure Anthropic seams (same neutral request as the OpenAI tests).
// ---------------------------------------------------------------------------

#[test]
fn anthropic_conversion_and_translation_are_exact() {
    let resolved = anthropic_resolved();
    let (chat_req, _opts) =
        to_genai_chat_request(&resolved, &neutral_request()).expect("conversion succeeds");
    let debug = format!("{chat_req:?}");
    for needle in [
        "Be terse.",
        "Weather in Paris?",
        "Let me look that up. One moment.",
        "toolu_01",
        "lookup",
        "sunny, 21C",
    ] {
        assert!(
            debug.contains(needle),
            "converted request contains {needle:?}: {debug}"
        );
    }

    let mut translator = AnthropicStreamTranslator::new(resolved);
    let mut update = SessionUpdate::Pending;
    for event in tool_exchange_events() {
        update = translator.push(event, &|_| {});
    }
    let reply = match update {
        SessionUpdate::Completed(reply) => reply,
        other => panic!("tool exchange must complete, got {other:?}"),
    };
    let expected = expected_tool_reply();
    assert_eq!(reply.text, expected.text);
    assert_eq!(reply.calls, expected.calls, "exact call identity/args");
    assert_eq!(reply.usage, expected.usage, "exact usage");
    let metadata = reply.metadata.expect("metadata stamped");
    assert_eq!(metadata.provider, "anthropic");
    assert_eq!(metadata.model, "claude-fake");
    assert_eq!(metadata.response_id.as_deref(), Some("msg_ant_1"));
}

/// Braille spinner glyphs shared by the core and the bundled
/// status widget: any of these in a live frame means a turn is
/// still active there.
const SPINNER_GLYPHS: [char; 10] = [
    '\u{280b}', '\u{2819}', '\u{2839}', '\u{2838}', '\u{283c}', '\u{2834}', '\u{2826}', '\u{2827}',
    '\u{2807}', '\u{280f}',
];

/// Idle-applied live frame: the visible composer is empty (legacy
/// `"> \u{258c}"`, or the bundled structured composer's cursor and
/// placeholder) and no spinner glyph is active anywhere in the frame. An active turn also draws an empty composer, so
/// spinner-glyph absence is what separates "still working" from
/// "idle displayed" \u2014 gating Ctrl-C on anything weaker
/// interrupts the turn instead of quitting.
fn idle_composer_frame(lines: &[String]) -> bool {
    let empty_composer = lines.iter().any(|line| {
        let line = line.trim_end();
        line == "> \u{258c}"
            || line == "\u{203a} \u{258c} Write a message\u{2026}"
            || line == "\u{258f} Write a message\u{2026}"
            || line == "\u{258c} Write a message\u{2026}"
    });
    let spinner_active = lines
        .iter()
        .flat_map(|line| line.chars())
        .any(|ch| SPINNER_GLYPHS.contains(&ch));
    empty_composer && !spinner_active
}

/// Bounded yield-poll on an observable sink barrier (the
/// `spinner_trace` pattern): no sleeps, deadline is the deadlock
/// guard. Used for the terminal legs, where only the sink can
/// prove the applied-final state.
async fn wait_for_sink<F: Fn(&[TraceEntry]) -> bool>(
    trace: &Arc<Mutex<Vec<TraceEntry>>>,
    condition: F,
) {
    loop {
        if condition(&trace.lock().unwrap()) {
            return;
        }
        tokio::task::yield_now().await;
    }
}

/// The plugin widget renders through the public host refresh API,
/// not merely registers (headless legs).
async fn assert_plugin_widget_renders(hl: &PersistentHeadless) {
    let host = hl.ui_host().expect("VM opened by create");
    let owner = host
        .view_registrations()
        .iter()
        .find(|v| v.view_id == "release-status")
        .expect("plugin widget registered")
        .owner
        .clone();
    let snapshot = host
        .refresh_view(&owner, "release-status", vec![json!({})], None)
        .await
        .unwrap();
    let lines: Vec<String> = snapshot.tree["lines"]
        .as_array()
        .expect("widget snapshot lines")
        .iter()
        .map(|line| line.as_str().unwrap_or_default().to_string())
        .collect();
    assert_eq!(lines, vec!["release-widget".to_string()]);
}

// ---------------------------------------------------------------------------
// Headless legs.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn openai_headless_same_plugin_tool_and_widget() {
    let fx = Fx::new();
    let transport = Arc::new(StrictTransport::new());
    queue_openai_frames(&transport);
    let hl = fx.headless(
        openai_client(Arc::clone(&transport)) as Arc<dyn Model>,
        openai_resolver(),
    );
    within(hl.create("s1")).await.unwrap();
    assert_bundled_status_and_plugin(&hl);
    assert_broken_setup_diagnostic(&hl);

    assert_plugin_widget_renders(&hl).await;
    within(hl.turn(PROMPT.to_string())).await.unwrap();

    assert_lookup_exchange(&fx.records("s1"), OPENAI_CALL_ID, OPENAI_FINAL);
    assert_openai_frames(&transport);
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn anthropic_headless_same_plugin_tool_and_widget() {
    let fx = Fx::new();
    let model = SyntheticAnthropic::new(vec![tool_exchange_events(), text_complete_events()]);
    let hl = fx.headless(model.clone() as Arc<dyn Model>, anthropic_resolver());
    within(hl.create("s1")).await.unwrap();
    assert_bundled_status_and_plugin(&hl);
    assert_broken_setup_diagnostic(&hl);

    assert_plugin_widget_renders(&hl).await;
    within(hl.turn(PROMPT.to_string())).await.unwrap();

    assert_lookup_exchange(&fx.records("s1"), "toolu_01", "Hello");
    assert_anthropic_converted(&model);
    within(hl.shutdown()).await;
}

// ---------------------------------------------------------------------------
// Terminal legs: actual run_terminal over the real headless port,
// captured input, deterministic sink barriers (final text
// committed + idle live frame displayed, then FIFO resize + quit
// input). No sleeps, no wall-clock waits beyond the deadlock guard.
// ---------------------------------------------------------------------------

async fn terminal_leg(
    fx: &Fx,
    model: Arc<dyn Model>,
    resolver: Arc<dyn ModelResolver>,
    expected_call_id: &str,
    final_text: &str,
) {
    let hl = fx.headless(model, resolver);
    within(hl.create("s1")).await.unwrap();
    assert_bundled_status_and_plugin(&hl);
    assert_broken_setup_diagnostic(&hl);

    let clock = Arc::new(ManualClock::new());
    let sink = CaptureSink::new(clock.clone());
    let trace = sink.trace_handle();
    let input = SharedQueueInput::new();
    let loop_task = tokio::spawn(run_terminal(
        Arc::clone(&hl),
        input.clone(),
        sink,
        clock,
        LoopConfig {
            width: 80,
            height: 24,
            // Park the spinner timer far away: no tick may
            // interleave with the captured-input assertions.
            tick_interval: Duration::from_secs(3600),
        },
    ));

    for ch in PROMPT.chars() {
        input.push(InputEvent::Char(ch));
    }
    input.push(InputEvent::Enter);

    // Sink barrier (NOT the turn-completion observer): the
    // applied-final state is only proven once the sink shows the
    // final text committed AND a later live frame displaying the
    // idle composer. Resize and quit are enqueued strictly after
    // this point, so no resize can interleave with the completion
    // render in CI.
    let barrier = wait_for_sink(&trace, |entries| {
        let Some(final_at) = entries.iter().position(|entry| {
            entry.kind == WriteKind::Committed
                && entry.lines.iter().any(|line| line.contains(final_text))
        }) else {
            return false;
        };
        entries[final_at + 1..]
            .iter()
            .any(|entry| entry.kind == WriteKind::Live && idle_composer_frame(&entry.lines))
    });
    if tokio::time::timeout(DEADLOCK, barrier).await.is_err() {
        let entries = trace.lock().unwrap().clone();
        panic!(
            "sink barrier timeout (loop finished: {}); trace kinds/lines: {:?}",
            loop_task.is_finished(),
            entries
                .iter()
                .map(|e| (&e.kind, &e.lines))
                .collect::<Vec<_>>()
        );
    }
    assert!(!fx.progress.failed(), "turn must not fail");

    // The fixture widget must be rendered on the live trace, not
    // merely registered.
    {
        let entries = trace.lock().unwrap().clone();
        assert!(
            entries.iter().any(|entry| {
                entry.kind == WriteKind::Live
                    && entry
                        .lines
                        .iter()
                        .any(|line| line.contains("release-widget"))
            }),
            "plugin widget rendered on live trace: {:?}",
            entries.iter().map(|e| &e.lines).collect::<Vec<_>>()
        );
    }

    // Resize, then quit on idle Ctrl-C with an empty draft. The
    // input queue is FIFO, so the loop processes resize strictly
    // before quit — the trace order below is deterministic.
    input.push(InputEvent::Resize {
        width: 40,
        height: 12,
    });
    input.push(InputEvent::InterruptKey);
    within(loop_task)
        .await
        .expect("loop task panicked")
        .unwrap();

    let trace = trace.lock().unwrap().clone();
    let resize_at = trace
        .iter()
        .position(|entry| {
            entry.kind
                == WriteKind::Resize {
                    width: 40,
                    height: 12,
                }
        })
        .expect("resize reached the sink");
    assert_eq!(
        trace
            .iter()
            .filter(|entry| matches!(entry.kind, WriteKind::Resize { .. }))
            .count(),
        1,
        "exactly one resize"
    );
    assert!(
        trace[resize_at..]
            .iter()
            .all(|entry| entry.kind != WriteKind::Committed),
        "resize committed zero rows (stable committed rows): {:?}",
        &trace[resize_at..]
    );
    let committed: Vec<String> = trace
        .iter()
        .filter(|entry| entry.kind == WriteKind::Committed)
        .flat_map(|entry| entry.lines.clone())
        .collect();
    assert!(
        committed.iter().any(|line| line.contains(PROMPT)),
        "prompt committed before resize: {committed:?}"
    );
    assert!(
        committed.iter().any(|line| line.contains(final_text)),
        "final text committed before resize: {committed:?}"
    );

    assert_lookup_exchange(&fx.records("s1"), expected_call_id, final_text);
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn openai_terminal_same_plugin_tool_and_widget() {
    let fx = Fx::new();
    let transport = Arc::new(StrictTransport::new());
    queue_openai_frames(&transport);
    terminal_leg(
        &fx,
        openai_client(Arc::clone(&transport)) as Arc<dyn Model>,
        openai_resolver(),
        OPENAI_CALL_ID,
        OPENAI_FINAL,
    )
    .await;
    assert_openai_frames(&transport);
}

#[tokio::test]
async fn anthropic_terminal_same_plugin_tool_and_widget() {
    let fx = Fx::new();
    let model = SyntheticAnthropic::new(vec![tool_exchange_events(), text_complete_events()]);
    terminal_leg(
        &fx,
        model.clone() as Arc<dyn Model>,
        anthropic_resolver(),
        "toolu_01",
        "Hello",
    )
    .await;
    assert_anthropic_converted(&model);
}

// ---------------------------------------------------------------------------
// Strict fixture accounting: an unscripted request fails, never
// falls back, and is reported by check().
// ---------------------------------------------------------------------------

#[tokio::test]
async fn unexpected_fixture_request_fails_strictly() {
    let transport = StrictTransport::new();
    let result = transport
        .send(mote::providers::transport::TransportRequest {
            connection_id: OPENAI_CONNECTION.to_string(),
            route: RESPONSES_ROUTE.to_string(),
            headers: Vec::new(),
            body: b"{}".to_vec(),
            cancel: CancelToken::new(),
        })
        .await;
    assert!(result.is_err(), "unexpected request must fail");
    let error = transport.check().expect_err("violation must be reported");
    assert!(
        error.contains("unexpected transport request"),
        "violation names the unexpected request: {error}"
    );
    assert!(error.contains(OPENAI_CONNECTION), "{error}");
    assert!(error.contains(RESPONSES_ROUTE), "{error}");
}

// ---------------------------------------------------------------------------
// Bundled assets: disk edits under a temp tree vs the embedded
// copy, through the same loader and the real host. The temp tree
// is the only thing mutated; the repository is never touched.
// Runs under both profiles: the default mode must match
// `cfg!(debug_assertions)` of the actual build (disk in debug,
// embedded in release).
// ---------------------------------------------------------------------------

#[test]
fn bundled_memory_modules_are_present_in_embedded_and_selected_sources() {
    let sources = BundledSources::embedded_only();
    let modules = sources.specs_for(&["bundled.memory"]);
    for owner in [
        "bundled.memory.projection",
        "bundled.memory.policy",
        "bundled.memory.ledger",
        "bundled.memory.echo",
    ] {
        let asset = embedded_modules()
            .find(|asset| asset.owner == owner)
            .unwrap_or_else(|| panic!("embedded asset exists: {owner}"));
        assert_eq!(sources.source_for(owner).as_deref(), Some(asset.embedded));
        assert!(
            modules
                .iter()
                .any(|(selected, source)| selected == owner && source == asset.embedded)
        );
    }
}

#[tokio::test]
async fn bundled_status_disk_edit_vs_embedded_copy() {
    assert_eq!(
        BundledSources::default_mode().is_embedded_only(),
        !cfg!(debug_assertions),
        "default source selection follows the actual build mode"
    );

    let dir = TempDir::new().unwrap();
    let status_path = dir.path().join("plugins/presets/activity.lua");
    std::fs::create_dir_all(status_path.parent().unwrap()).unwrap();

    let write_edited = |label: &str| {
        let edited = activity_asset()
            .embedded
            .replace("\"working\"", &format!("\"{label}\""));
        assert_ne!(edited, activity_asset().embedded, "edit marker applied");
        std::fs::write(&status_path, &edited).unwrap();
    };

    // Two successive disk edits: each fresh specs() call (the idle
    // reload shape) and each fresh host load picks the edit up.
    for label in ["edited-working", "edited-again"] {
        write_edited(label);
        let disk = BundledSources::with_disk_root(dir.path());
        let source = disk.source_for("mote.ui.presets/activity.lua").unwrap();
        assert!(
            source.contains(&format!("\"{label}\"")),
            "disk source edited"
        );
        assert!(
            !source.contains("\"working\""),
            "disk source no longer carries the embedded label"
        );
        let loaded = presets::load(disk.specs_for(&["mote.ui.presets"]), Some("mote-status"))
            .await
            .unwrap();
        assert!(
            loaded
                .view_registrations()
                .iter()
                .any(|v| v.owner == "mote.ui.presets" && v.view_id == "spinner"),
            "edited asset still registers its views"
        );
        let snapshot = loaded
            .refresh_view(
                "mote.ui.presets",
                "spinner",
                vec![json!({"data": {"active": true, "frame": 0}})],
                None,
            )
            .await
            .unwrap();
        let lines: Vec<String> = snapshot.tree["lines"]
            .as_array()
            .expect("spinner snapshot lines")
            .iter()
            .map(|line| line.as_str().unwrap_or_default().to_string())
            .collect();
        assert_eq!(
            lines,
            vec![format!("\u{280b} {label}")],
            "edited copy renders"
        );
    }

    // Embedded mode ignores the temp tree entirely, in either
    // build profile: the baked copy renders.
    let embedded = BundledSources::embedded_only();
    assert_eq!(
        embedded.source_for("mote.ui.presets/activity.lua").unwrap(),
        activity_asset().embedded
    );
    let loaded = presets::load(
        embedded.specs_for(&["mote.ui.presets"]),
        Some("mote-status"),
    )
    .await
    .unwrap();
    let snapshot = loaded
        .refresh_view(
            "mote.ui.presets",
            "spinner",
            vec![json!({"data": {"active": true, "frame": 0}})],
            None,
        )
        .await
        .unwrap();
    let lines: Vec<String> = snapshot.tree["lines"]
        .as_array()
        .expect("spinner snapshot lines")
        .iter()
        .map(|line| line.as_str().unwrap_or_default().to_string())
        .collect();
    assert_eq!(
        lines,
        vec!["\u{280b} working".to_string()],
        "embedded copy renders"
    );
}
