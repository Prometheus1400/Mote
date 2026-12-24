//! Phase 4E acceptance: the real `PersistentHeadless` +
//! `ProviderClient` + `OpenAiDecoder` stack, driven entirely by the
//! strict fixture [`StrictTransport`] in `tests/support/transport.rs`
//! with synthetic credentials for both connections through one
//! `ConfiguredCatalog`, real temporary tools, and a real `init.lua`.
//! No network, no real credentials, no real model (ADR 0080).
//!
//! The same scripted task runs through the API-key account and the
//! ChatGPT-subscription account: `write(path, content)` -> local
//! check via `shell(command)` -> streamed explanation, with matching
//! call IDs, tool outcomes, and per-response usage in history.
//! Failure rows assert the specific typed failure, zero dispatch from
//! the failed attempt, and no billing fallback to the other account.
//! Passing this target verifies fixture behavior only; it makes no
//! claim about current account access or service compatibility.

#[path = "support/jsonl.rs"]
mod jsonl;
#[path = "support/transport.rs"]
mod transport_support;

use std::{
    future::Future,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use serde_json::{Value, json};
use tempfile::TempDir;

use mote::{
    contracts::{
        Entry, Event, Fault, InvokeOutcome, Limits, Model, ModelResolver, Observe, Outcome, Record,
        RecordData, Reply, Status, Stop, TurnId,
    },
    headless::{PersistentConfig, PersistentHeadless},
    providers::{
        AliasResolver, CredentialSource, ProviderClient, Transport,
        auth::{
            AccountRecord, ApiKeyCredentialSource, ChatGptCredentialSource, FakeAccountSource,
            FakeTokenRefresher, RoutedCredentialSource,
        },
        catalog::{
            API_KEY_CONNECTION_ID, CHATGPT_CONNECTION_ID, ConfiguredCatalog, ConnectionConfig,
            ModelConfig,
        },
        openai::{OpenAiDecoder, RESPONSES_ROUTE},
    },
    terminal::SessionPort,
};

use transport_support::{Expect, ScriptedResponse, StrictTransport};

const DEADLOCK: Duration = Duration::from_secs(15);
const MODEL_ID: &str = "gpt-fake";
const KEY_ALIAS: &str = "fast-key";
const SUB_ALIAS: &str = "fast-sub";
const GREETING_PATH: &str = "greeting.txt";
const GREETING_CONTENT: &str = "hello from mote\n";
const EXPLANATION: &str = "Wrote greeting.txt and verified its contents with shell.";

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
// Harness: one catalog with both accounts configured, strict transport,
// synthetic credentials, real headless.
// ---------------------------------------------------------------------------

type EventLog = Arc<Mutex<Vec<(TurnId, Event)>>>;

struct Harness {
    _root: TempDir,
    work: PathBuf,
    store_root: PathBuf,
    home: PathBuf,
    transport: Arc<StrictTransport>,
    events: EventLog,
    accepted: Arc<tokio::sync::Notify>,
    catalog: Arc<ConfiguredCatalog>,
    api_keys: Arc<ApiKeyCredentialSource>,
    refresher: Arc<FakeTokenRefresher>,
    credentials_chatgpt: Arc<ChatGptCredentialSource>,
}

impl Harness {
    fn new() -> Harness {
        let root = TempDir::new().unwrap();
        let work = root.path().join("work");
        let store_root = root.path().join("store");
        let home = root.path().join("home");
        for dir in [&work, &store_root, &home] {
            std::fs::create_dir_all(dir).unwrap();
        }

        let mut catalog = ConfiguredCatalog::new();
        catalog
            .add_connection_config(ConnectionConfig::api_key(vec![ModelConfig::new(
                KEY_ALIAS,
                MODEL_ID,
                limits(),
            )]))
            .unwrap();
        catalog
            .add_connection_config(ConnectionConfig::chatgpt(vec![ModelConfig::new(
                SUB_ALIAS,
                MODEL_ID,
                limits(),
            )]))
            .unwrap();

        let api_keys = Arc::new(ApiKeyCredentialSource::explicit_key(
            API_KEY_CONNECTION_ID,
            "sk-fixture-api-key-value",
        ));
        let refresher =
            Arc::new(FakeTokenRefresher::new().with_token("acct-1", "fixture-subscription-token"));
        let chatgpt = ChatGptCredentialSource::new(
            CHATGPT_CONNECTION_ID,
            Arc::new(FakeAccountSource::new(vec![AccountRecord::signed_in(
                "acct-1",
            )])) as Arc<dyn mote::providers::auth::AccountSource>,
            Arc::clone(&refresher) as Arc<dyn mote::providers::auth::TokenRefresher>,
        );

        Harness {
            _root: root,
            work,
            store_root,
            home,
            transport: Arc::new(StrictTransport::new()),
            events: Arc::new(Mutex::new(Vec::new())),
            accepted: Arc::new(tokio::sync::Notify::new()),
            catalog: Arc::new(catalog),
            api_keys,
            refresher,
            credentials_chatgpt: Arc::new(chatgpt),
        }
    }

    fn headless(&self, alias: &str, init: Option<PathBuf>) -> Arc<PersistentHeadless> {
        let credentials: Arc<dyn CredentialSource> = Arc::new(RoutedCredentialSource::new(vec![
            (
                API_KEY_CONNECTION_ID.to_string(),
                Arc::clone(&self.api_keys) as Arc<dyn CredentialSource>,
            ),
            (
                CHATGPT_CONNECTION_ID.to_string(),
                Arc::clone(&self.credentials_chatgpt) as Arc<dyn CredentialSource>,
            ),
        ]));
        let client = ProviderClient::new(
            Arc::clone(&self.catalog) as Arc<dyn AliasResolver>,
            credentials,
            Arc::clone(&self.transport) as Arc<dyn Transport>,
            Arc::new(OpenAiDecoder::new()),
        );
        let events = Arc::clone(&self.events);
        let accepted = Arc::clone(&self.accepted);
        let observe: Observe = Arc::new(move |turn: TurnId, event: Event| {
            let is_accepted = matches!(event, Event::Accepted(_));
            events.lock().unwrap().push((turn, event));
            if is_accepted {
                accepted.notify_one();
            }
        });
        Arc::new(PersistentHeadless::new(PersistentConfig {
            init: Some(jsonl::init(&self.store_root, init)),
            home: Some(self.home.clone()),
            store_root: self.store_root.clone(),
            directory: self.work.clone(),
            model: Arc::new(client) as Arc<dyn Model>,
            resolver: Arc::clone(&self.catalog) as Arc<dyn ModelResolver>,
            model_alias: Some(alias.to_string()),
            limits: limits(),
            observe,
        }))
    }

    fn write_file(&self, rel: &str, contents: &str) -> PathBuf {
        let path = self.work.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, contents).unwrap();
        path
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

    /// Explicit barrier for the accepted event: check first, then
    /// wait on the notify signalled by the observe callback (a
    /// permit stored before the wait is not missed). Callers bound
    /// the wait with `within` as the deadlock guard.
    async fn wait_accepted(&self) -> TurnId {
        loop {
            let found = self
                .events
                .lock()
                .unwrap()
                .iter()
                .find_map(|(turn, event)| match event {
                    Event::Accepted(_) => Some(*turn),
                    _ => None,
                });
            if let Some(turn) = found {
                return turn;
            }
            self.accepted.notified().await;
        }
    }

    fn event_kinds(&self) -> Vec<&'static str> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .map(|(_, event)| match event {
                Event::Accepted(_) => "accepted",
                Event::Confirmed(_) => "confirmed",
                Event::Preview(_) => "preview",
                Event::Retrying => "retrying",
                Event::Completed(_) => "completed",
                Event::Failed(_) => "failed",
                Event::Interrupted(_) => "interrupted",
            })
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Scripted Responses SSE bodies (mirroring tests/data/responses shapes).
// ---------------------------------------------------------------------------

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

    fn created(&mut self, resp: &str) -> String {
        self.event(json!({
            "type": "response.created",
            "response": {"id": resp, "object": "response", "status": "in_progress", "model": MODEL_ID},
        }))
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

fn completed(resp: &str, output: Value, usage: Value) -> Value {
    json!({
        "id": resp, "object": "response", "status": "completed", "model": MODEL_ID,
        "output": output, "usage": usage,
    })
}

/// Fragmented function-call completion for one or more calls.
/// Each call: (item_id, call_id, name, arguments JSON text).
fn call_sse(resp: &str, calls: &[(&str, &str, &str, &str)], usage: Value) -> String {
    let mut seq = Seq(0);
    let mut body = seq.created(resp);
    for (index, (item, call_id, name, args)) in calls.iter().enumerate() {
        body.push_str(&seq.event(json!({
            "type": "response.output_item.added",
            "output_index": index,
            "item": {"type": "function_call", "id": item, "call_id": call_id, "name": name, "arguments": ""},
        })));
        let parts = fragment(args);
        for part in &parts {
            body.push_str(&seq.event(json!({
                "type": "response.function_call_arguments.delta",
                "item_id": item, "output_index": index, "delta": part,
            })));
        }
        body.push_str(&seq.event(json!({
            "type": "response.function_call_arguments.done",
            "item_id": item, "output_index": index, "name": name, "arguments": args,
        })));
        body.push_str(&seq.event(json!({
            "type": "response.output_item.done",
            "output_index": index,
            "item": {"type": "function_call", "id": item, "call_id": call_id, "name": name, "arguments": args},
        })));
    }
    let output: Vec<Value> = calls
        .iter()
        .map(|(item, call_id, name, args)| {
            json!({
                "type": "function_call", "id": item, "call_id": call_id,
                "name": name, "arguments": args, "status": "completed",
            })
        })
        .collect();
    body.push_str(&seq.event(json!({
        "type": "response.completed",
        "response": completed(resp, Value::Array(output), usage),
    })));
    body
}

fn fragment(args: &str) -> Vec<String> {
    let third = args.len() / 3;
    vec![
        args[..third].to_string(),
        args[third..2 * third].to_string(),
        args[2 * third..].to_string(),
    ]
}

fn text_sse(resp: &str, text: &str, usage: Value) -> String {
    let mut seq = Seq(0);
    let mut body = seq.created(resp);
    let half = text.len() / 2;
    for part in [&text[..half], &text[half..]] {
        body.push_str(&seq.event(json!({
            "type": "response.output_text.delta",
            "item_id": "msg_1", "output_index": 0, "content_index": 0, "delta": part,
        })));
    }
    body.push_str(&seq.event(json!({
        "type": "response.output_text.done",
        "item_id": "msg_1", "output_index": 0, "content_index": 0, "text": text,
    })));
    body.push_str(&seq.event(json!({
        "type": "response.completed",
        "response": completed(resp, json!([{
            "type": "message", "id": "msg_1", "role": "assistant",
            "content": [{"type": "output_text", "text": text}],
        }]), usage),
    })));
    body
}

fn failed_sse(resp: &str, code: &str, message: &str) -> String {
    let mut seq = Seq(0);
    let mut body = seq.created(resp);
    body.push_str(&seq.event(json!({
        "type": "response.failed",
        "response": {
            "id": resp, "object": "response", "status": "failed", "model": MODEL_ID,
            "error": {"code": code, "message": message},
        },
    })));
    body
}

/// Completed output whose second item has empty arguments: the whole
/// completion must be rejected, including the valid first call.
fn malformed_second_sse(resp: &str, write_args: &str) -> String {
    let mut seq = Seq(0);
    let mut body = seq.created(resp);
    body.push_str(&seq.event(json!({
        "type": "response.output_item.added", "output_index": 0,
        "item": {"type": "function_call", "id": "fc_w", "call_id": "call_write_1", "name": "write", "arguments": ""},
    })));
    body.push_str(&seq.event(json!({
        "type": "response.output_item.added", "output_index": 1,
        "item": {"type": "function_call", "id": "fc_s", "call_id": "call_shell_1", "name": "shell", "arguments": ""},
    })));
    for part in fragment(write_args) {
        body.push_str(&seq.event(json!({
            "type": "response.function_call_arguments.delta",
            "item_id": "fc_w", "output_index": 0, "delta": part,
        })));
    }
    body.push_str(&seq.event(json!({
        "type": "response.output_item.done", "output_index": 0,
        "item": {"type": "function_call", "id": "fc_w", "call_id": "call_write_1", "name": "write", "arguments": write_args},
    })));
    body.push_str(&seq.event(json!({
        "type": "response.completed",
        "response": completed(resp, json!([
            {"type": "function_call", "id": "fc_w", "call_id": "call_write_1", "name": "write", "arguments": write_args, "status": "completed"},
            {"type": "function_call", "id": "fc_s", "call_id": "call_shell_1", "name": "shell", "arguments": "", "status": "completed"},
        ]), usage(10, 5)),
    })));
    body
}

fn incomplete_sse(resp: &str) -> String {
    let mut seq = Seq(0);
    let mut body = seq.created(resp);
    body.push_str(&seq.event(json!({
        "type": "response.output_text.delta",
        "item_id": "msg_1", "output_index": 0, "content_index": 0, "delta": "partial ",
    })));
    body.push_str(&seq.event(json!({
        "type": "response.output_item.added", "output_index": 1,
        "item": {"type": "function_call", "id": "fc_w", "call_id": "call_write_1", "name": "write", "arguments": ""},
    })));
    body.push_str(&seq.event(json!({
        "type": "response.function_call_arguments.delta",
        "item_id": "fc_w", "output_index": 1, "delta": "{\"path\":",
    })));
    body.push_str(&seq.event(json!({
        "type": "response.incomplete",
        "response": {
            "id": resp, "object": "response", "status": "incomplete", "model": MODEL_ID,
            "incomplete_details": {"reason": "max_output_tokens"},
        },
    })));
    body
}

/// Streamed edit-call preview against `greeting.txt`, then a hard
/// failure with `code`. Nothing completes, so the editor must
/// never run and the temp file must keep its original contents.
fn preview_then_failed_sse(resp: &str, code: &str, message: &str) -> String {
    let mut seq = Seq(0);
    let mut body = seq.created(resp);
    body.push_str(&seq.event(json!({
        "type": "response.output_text.delta",
        "item_id": "msg_1", "output_index": 0, "content_index": 0, "delta": "Working on it",
    })));
    body.push_str(&seq.event(json!({
        "type": "response.output_item.added", "output_index": 1,
        "item": {"type": "function_call", "id": "fc_e", "call_id": "call_edit_1", "name": "edit", "arguments": ""},
    })));
    body.push_str(&seq.event(json!({
        "type": "response.function_call_arguments.delta",
        "item_id": "fc_e", "output_index": 1, "delta": "{\"path\":\"greeting.txt\",\"old\":\"hello from mote\",\"new\":\"goodbye from mote\"".to_string(),
    })));
    body.push_str(&failed_sse_tail(&mut seq, resp, code, message));
    body
}

fn failed_sse_tail(seq: &mut Seq, resp: &str, code: &str, message: &str) -> String {
    seq.event(json!({
        "type": "response.failed",
        "response": {
            "id": resp, "object": "response", "status": "failed", "model": MODEL_ID,
            "error": {"code": code, "message": message},
        },
    }))
}

fn preview_only_sse(resp: &str) -> String {
    let mut seq = Seq(0);
    let mut body = seq.created(resp);
    body.push_str(&seq.event(json!({
        "type": "response.output_text.delta",
        "item_id": "msg_1", "output_index": 0, "content_index": 0, "delta": "Let me check",
    })));
    body
}

// ---------------------------------------------------------------------------
// Record accessors.
// ---------------------------------------------------------------------------

fn assistants(records: &[Record]) -> Vec<&Reply> {
    records
        .iter()
        .filter_map(|record| match &record.entry {
            Entry::Assistant(reply) => Some(reply),
            _ => None,
        })
        .collect()
}

fn tool_outcomes<'a>(records: &'a [Record], id: &str) -> Vec<&'a Outcome> {
    records
        .iter()
        .filter_map(|record| match &record.entry {
            Entry::Tool(outcome) if outcome.id == id => Some(outcome),
            _ => None,
        })
        .collect()
}

fn kind_sequence(records: &[Record]) -> Vec<&'static str> {
    records
        .iter()
        .filter_map(|record| match &record.entry {
            Entry::User(_) => Some("user"),
            Entry::Assistant(_) => Some("assistant"),
            Entry::Tool(_) => Some("tool"),
            Entry::Extension { .. } => None,
        })
        .collect()
}

fn expect_sse(conn: &str, body: String) -> Expect {
    Expect::new(conn, RESPONSES_ROUTE, ScriptedResponse::sse(&body))
}

fn model_fault(result: &Result<(), Fault>) -> mote::contracts::ModelError {
    match result {
        Err(Fault::Model(error)) => error.clone(),
        other => panic!("expected Fault::Model, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// The same task through both accounts.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn same_task_via_both_accounts() {
    for (alias, conn, other) in [
        (KEY_ALIAS, API_KEY_CONNECTION_ID, CHATGPT_CONNECTION_ID),
        (SUB_ALIAS, CHATGPT_CONNECTION_ID, API_KEY_CONNECTION_ID),
    ] {
        let fx = Harness::new();
        let write_args = json!({"path": GREETING_PATH, "content": GREETING_CONTENT}).to_string();
        let shell_args = json!({"command": "cat greeting.txt"}).to_string();

        fx.transport.expect(expect_sse(
            conn,
            call_sse(
                "resp_write",
                &[("fc_w", "call_write_1", "write", &write_args)],
                usage(20, 15),
            ),
        ));
        fx.transport.expect(expect_sse(
            conn,
            call_sse(
                "resp_shell",
                &[("fc_s", "call_shell_1", "shell", &shell_args)],
                usage(10, 5),
            ),
        ));
        fx.transport.expect(expect_sse(
            conn,
            text_sse("resp_text", EXPLANATION, usage(30, 12)),
        ));

        let hl = fx.headless(alias, None);
        within(hl.create("s1")).await.unwrap();
        within(hl.turn("Create greeting.txt, check it with shell, then explain.".to_string()))
            .await
            .unwrap_or_else(|fault| panic!("turn failed via {conn}: {fault:?}"));

        // Real temp tools ran: the file exists with the exact content,
        // and the shell check observed it.
        let written = std::fs::read_to_string(fx.work.join(GREETING_PATH)).unwrap();
        assert_eq!(written, GREETING_CONTENT, "via {conn}");

        let records = fx.records("s1");
        assert_eq!(
            kind_sequence(&records),
            [
                "user",
                "assistant",
                "tool",
                "assistant",
                "tool",
                "assistant"
            ],
            "history shape via {conn}: {records:?}"
        );
        let replies = assistants(&records);
        assert_eq!(replies.len(), 3);
        // Fragmented arguments dispatched exactly once, original ID.
        assert_eq!(replies[0].calls.len(), 1);
        assert_eq!(replies[0].calls[0].id, "call_write_1");
        assert_eq!(replies[0].calls[0].name, "write");
        assert!(replies[0].calls[0].args.contains("greeting.txt"));
        assert_eq!(
            replies[0].usage.as_ref().and_then(|u| u.total_tokens),
            Some(35)
        );
        let write_outcomes = tool_outcomes(&records, "call_write_1");
        assert_eq!(
            write_outcomes.len(),
            1,
            "exactly one write dispatch via {conn}"
        );
        assert_eq!(write_outcomes[0].status, Status::Succeeded);
        assert!(write_outcomes[0].content.contains("greeting.txt"));

        assert_eq!(replies[1].calls.len(), 1);
        assert_eq!(replies[1].calls[0].id, "call_shell_1");
        assert_eq!(replies[1].calls[0].name, "shell");
        assert_eq!(
            replies[1].usage.as_ref().and_then(|u| u.total_tokens),
            Some(15)
        );
        let shell_outcomes = tool_outcomes(&records, "call_shell_1");
        assert_eq!(shell_outcomes.len(), 1);
        assert_eq!(shell_outcomes[0].status, Status::Succeeded);
        assert!(
            shell_outcomes[0].content.contains("hello from mote"),
            "shell observed the written file via {conn}: {}",
            shell_outcomes[0].content
        );

        assert_eq!(replies[2].text, EXPLANATION);
        assert!(replies[2].calls.is_empty());
        assert_eq!(
            replies[2].usage.as_ref().and_then(|u| u.total_tokens),
            Some(42)
        );

        // Routes and counts: three requests, all on the selected
        // connection; the other account saw nothing.
        println!("route[{alias}]: {}", fx.transport.summary());
        assert_eq!(fx.transport.seen_count(conn), 3);
        assert_eq!(fx.transport.seen_count(other), 0);
        let seen = fx.transport.seen();
        for request in &seen {
            assert_eq!(request.route, RESPONSES_ROUTE);
            assert_eq!(request.connection_id, conn);
            assert!(
                request
                    .header_names
                    .iter()
                    .any(|name| name == "authorization"),
                "authorization header present (name only): {:?}",
                request.header_names
            );
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            assert_eq!(body["model"], json!(MODEL_ID));
            assert_eq!(body["stream"], json!(true));
            assert_eq!(body["store"], json!(false));
            check_tool_framing(&body, conn);
        }
        // Step 2 request carries step 1's matching call ID + outcome;
        // step 3 carries step 2's.
        let step2 = String::from_utf8_lossy(&seen[1].body);
        assert!(
            step2.contains("call_write_1"),
            "step2 history has write call: {step2}"
        );
        assert!(
            step2.contains("Wrote greeting.txt."),
            "step2 history has write outcome"
        );
        let step3 = String::from_utf8_lossy(&seen[2].body);
        assert!(
            step3.contains("call_shell_1"),
            "step3 history has shell call: {step3}"
        );
        assert!(
            step3.contains("hello from mote"),
            "step3 history has shell outcome"
        );

        // Credential routing stayed on the selected account only.
        if conn == API_KEY_CONNECTION_ID {
            assert!(fx.api_keys.calls() >= 1, "api key source used");
            assert_eq!(fx.refresher.calls(), 0, "subscription source untouched");
        } else {
            assert_eq!(fx.api_keys.calls(), 0, "api key source untouched");
            assert!(fx.refresher.calls() >= 1, "subscription source used");
        }

        let kinds = fx.event_kinds();
        assert!(
            kinds.iter().any(|k| *k == "completed"),
            "completed event via {conn}"
        );
        assert!(
            !kinds.iter().any(|k| *k == "failed"),
            "no failure via {conn}: {kinds:?}"
        );

        fx.transport.assert_complete();
        within(hl.shutdown()).await;
    }
}

fn check_tool_framing(body: &Value, conn: &str) {
    let names = |tools: &Value| -> Vec<String> {
        tools
            .as_array()
            .expect("tools array")
            .iter()
            .filter_map(|tool| tool["name"].as_str().map(str::to_string))
            .collect()
    };
    if conn == API_KEY_CONNECTION_ID {
        let tool_names = names(&body["tools"]);
        assert!(
            tool_names.iter().any(|n| n == "write"),
            "api-key tools: {tool_names:?}"
        );
        assert!(
            tool_names.iter().any(|n| n == "shell"),
            "api-key tools: {tool_names:?}"
        );
        let input = body["input"].as_array().expect("input array");
        assert!(
            !input.iter().any(|item| item["type"] == "additional_tools"),
            "api-key route must not group tools"
        );
    } else {
        assert!(
            body.get("tools").is_none(),
            "subscription route has no top-level tools"
        );
        let input = body["input"].as_array().expect("input array");
        let grouped = input
            .iter()
            .find(|item| item["type"] == "additional_tools")
            .expect("subscription route groups tools in additional_tools");
        let tool_names = names(&grouped["tools"]);
        assert!(
            tool_names.iter().any(|n| n == "write"),
            "subscription tools: {tool_names:?}"
        );
        assert!(
            tool_names.iter().any(|n| n == "shell"),
            "subscription tools: {tool_names:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// Disconnect after preview: one retry, identical bytes, one dispatch.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn disconnect_after_preview_retries_same_bytes_once() {
    let fx = Harness::new();
    let write_args = json!({"path": GREETING_PATH, "content": GREETING_CONTENT}).to_string();
    let shell_args = json!({"command": "cat greeting.txt"}).to_string();

    fx.transport.expect(Expect::new(
        API_KEY_CONNECTION_ID,
        RESPONSES_ROUTE,
        ScriptedResponse::disconnect(&preview_only_sse("resp_retry_1")),
    ));
    fx.transport.expect(expect_sse(
        API_KEY_CONNECTION_ID,
        call_sse(
            "resp_write",
            &[("fc_w", "call_write_1", "write", &write_args)],
            usage(20, 15),
        ),
    ));
    fx.transport.expect(expect_sse(
        API_KEY_CONNECTION_ID,
        call_sse(
            "resp_shell",
            &[("fc_s", "call_shell_1", "shell", &shell_args)],
            usage(10, 5),
        ),
    ));
    fx.transport.expect(expect_sse(
        API_KEY_CONNECTION_ID,
        text_sse("resp_text", EXPLANATION, usage(30, 12)),
    ));

    let hl = fx.headless(KEY_ALIAS, None);
    within(hl.create("s1")).await.unwrap();
    within(hl.turn("Create greeting.txt, check it, then explain.".to_string()))
        .await
        .unwrap();

    println!("route[retry]: {}", fx.transport.summary());
    assert_eq!(fx.transport.seen_count(API_KEY_CONNECTION_ID), 4);
    assert_eq!(fx.transport.seen_count(CHATGPT_CONNECTION_ID), 0);
    let seen = fx.transport.seen();
    assert_eq!(
        seen[0].body, seen[1].body,
        "retry must resend the identical prepared request bytes"
    );
    assert_eq!(seen[0].connection_id, seen[1].connection_id);

    let kinds = fx.event_kinds();
    assert_eq!(
        kinds.iter().filter(|k| **k == "retrying").count(),
        1,
        "exactly one retry: {kinds:?}"
    );

    let records = fx.records("s1");
    assert_eq!(
        tool_outcomes(&records, "call_write_1").len(),
        1,
        "one dispatch"
    );
    assert_eq!(tool_outcomes(&records, "call_shell_1").len(), 1);
    assert_eq!(
        std::fs::read_to_string(fx.work.join(GREETING_PATH)).unwrap(),
        GREETING_CONTENT
    );

    fx.transport.assert_complete();
    within(hl.shutdown()).await;
}

// ---------------------------------------------------------------------------
// Malformed second item after a valid write: reject everything.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn malformed_second_item_rejects_whole_completion() {
    let fx = Harness::new();
    let write_args = json!({"path": GREETING_PATH, "content": GREETING_CONTENT}).to_string();
    fx.transport.expect(expect_sse(
        API_KEY_CONNECTION_ID,
        malformed_second_sse("resp_bad", &write_args),
    ));

    let hl = fx.headless(KEY_ALIAS, None);
    within(hl.create("s1")).await.unwrap();
    let result = within(hl.turn("Create greeting.txt.".to_string())).await;
    let error = model_fault(&result);
    assert_eq!(error.stop, Stop::Failed);
    assert_eq!(error.code.as_deref(), Some("malformed_call_arguments"));

    assert!(
        !fx.work.join(GREETING_PATH).exists(),
        "the valid first call must not dispatch when the completion is malformed"
    );
    let records = fx.records("s1");
    assert!(tool_outcomes(&records, "call_write_1").is_empty());
    assert_eq!(
        fx.transport.seen_count(API_KEY_CONNECTION_ID),
        1,
        "no retry"
    );
    assert_eq!(fx.transport.seen_count(CHATGPT_CONNECTION_ID), 0);

    fx.transport.assert_complete();
    within(hl.shutdown()).await;
}

// ---------------------------------------------------------------------------
// Truncation and context overflow: specific failures, zero dispatch.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn truncation_is_specific_and_dispatches_nothing() {
    let fx = Harness::new();
    fx.transport.expect(expect_sse(
        API_KEY_CONNECTION_ID,
        incomplete_sse("resp_trunc"),
    ));

    let hl = fx.headless(KEY_ALIAS, None);
    within(hl.create("s1")).await.unwrap();
    let result = within(hl.turn("Create greeting.txt.".to_string())).await;
    let error = model_fault(&result);
    assert_eq!(error.stop, Stop::Truncated);
    assert_eq!(error.code.as_deref(), Some("max_output_tokens"));

    assert!(!fx.work.join(GREETING_PATH).exists());
    let records = fx.records("s1");
    assert!(tool_outcomes(&records, "call_write_1").is_empty());
    assert_eq!(fx.transport.seen_count(API_KEY_CONNECTION_ID), 1);

    fx.transport.assert_complete();
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn context_overflow_is_specific_and_dispatches_nothing() {
    let fx = Harness::new();
    fx.transport.expect(expect_sse(
        API_KEY_CONNECTION_ID,
        failed_sse(
            "resp_over",
            "context_length_exceeded",
            "input too large sk-overflow-secret-must-not-leak",
        ),
    ));

    let hl = fx.headless(KEY_ALIAS, None);
    within(hl.create("s1")).await.unwrap();
    let result = within(hl.turn("Create greeting.txt.".to_string())).await;
    let error = model_fault(&result);
    assert_eq!(error.stop, Stop::ContextOverflow);
    assert_eq!(error.code.as_deref(), Some("context_length_exceeded"));
    assert!(
        !format!("{error:?}").contains("sk-overflow-secret"),
        "provider message must not leak: {error:?}"
    );

    assert!(!fx.work.join(GREETING_PATH).exists());
    let records = fx.records("s1");
    assert!(tool_outcomes(&records, "call_write_1").is_empty());
    assert_eq!(fx.transport.seen_count(API_KEY_CONNECTION_ID), 1);
    assert_eq!(fx.transport.seen_count(CHATGPT_CONNECTION_ID), 0);

    fx.transport.assert_complete();
    within(hl.shutdown()).await;
}

// ---------------------------------------------------------------------------
// Subscription limit after an edit preview, both accounts configured:
// exact code, no dispatch, API-key source untouched, no fallback.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn subscription_limit_after_preview_never_falls_back() {
    let fx = Harness::new();
    // The temp file the previewed edit targets, with its original
    // contents: if the editor ever ran, this content would change.
    fx.write_file(GREETING_PATH, GREETING_CONTENT);
    fx.transport.expect(expect_sse(
        CHATGPT_CONNECTION_ID,
        preview_then_failed_sse(
            "resp_limit",
            "subscription_sharing_usage_limit_exceeded",
            "plan limit reached sk-limit-secret-must-not-leak",
        ),
    ));

    let hl = fx.headless(SUB_ALIAS, None);
    within(hl.create("s1")).await.unwrap();
    let result = within(hl.turn("Edit greeting.txt.".to_string())).await;
    let error = model_fault(&result);
    assert_eq!(error.stop, Stop::Limit);
    assert_eq!(
        error.code.as_deref(),
        Some("subscription_sharing_usage_limit_exceeded")
    );
    assert!(
        !format!("{error:?}").contains("sk-limit-secret"),
        "provider message must not leak: {error:?}"
    );

    // No editor run: the previewed edit never dispatched, so the
    // temp file still holds exactly its original contents.
    assert_eq!(
        std::fs::read_to_string(fx.work.join(GREETING_PATH)).unwrap(),
        GREETING_CONTENT,
        "previewed edit never ran"
    );
    let records = fx.records("s1");
    assert!(tool_outcomes(&records, "call_edit_1").is_empty());
    assert_eq!(fx.transport.seen_count(CHATGPT_CONNECTION_ID), 1);
    assert_eq!(
        fx.transport.seen_count(API_KEY_CONNECTION_ID),
        0,
        "no billing fallback"
    );
    assert_eq!(fx.api_keys.calls(), 0, "API-key source untouched");

    fx.transport.assert_complete();
    within(hl.shutdown()).await;
}

// ---------------------------------------------------------------------------
// Held response + explicit barrier cancel: no retry, no late dispatch.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn held_response_cancel_stops_without_retry_or_dispatch() {
    let fx = Harness::new();
    fx.transport.expect(Expect::new(
        API_KEY_CONNECTION_ID,
        RESPONSES_ROUTE,
        ScriptedResponse::held(),
    ));

    let hl = fx.headless(KEY_ALIAS, None);
    within(hl.create("s1")).await.unwrap();

    let driven = Arc::clone(&hl);
    let task = tokio::spawn(async move { driven.turn("Create greeting.txt.".to_string()).await });

    // Explicit barriers, each bounded only by the `within`
    // deadlock guard: the held stream's first poll proves the
    // request is in flight, and the accepted event names the turn.
    within(fx.transport.wait_held_started()).await;
    assert_eq!(fx.transport.held_outstanding(), 1);
    let turn_id = within(fx.wait_accepted()).await;

    let reply = within(<PersistentHeadless as SessionPort>::interrupt(&hl, turn_id)).await;
    assert!(
        matches!(reply, Ok(mote::contracts::ControlReply::Stopping(_))),
        "interrupt accepted: {reply:?}"
    );

    // Await cancellation completion explicitly: the held stream
    // is dropped, then the driven turn settles. No retry follows.
    within(fx.transport.wait_held_dropped()).await;
    let joined = within(task).await.unwrap();
    assert!(
        joined.is_err(),
        "cancelled turn must not succeed: {joined:?}"
    );
    assert_eq!(fx.transport.held_outstanding(), 0);
    assert_eq!(
        fx.transport.seen_count(API_KEY_CONNECTION_ID),
        1,
        "no further attempt"
    );
    assert_eq!(fx.transport.seen_count(CHATGPT_CONNECTION_ID), 0);
    assert!(
        !fx.work.join(GREETING_PATH).exists(),
        "no late tool execution"
    );

    let kinds = fx.event_kinds();
    assert!(
        kinds.iter().any(|k| *k == "interrupted"),
        "interruption published: {kinds:?}"
    );
    let records = fx.records("s1");
    assert!(tool_outcomes(&records, "call_write_1").is_empty());

    fx.transport.assert_complete();
    within(hl.shutdown()).await;
}

// ---------------------------------------------------------------------------
// Direct Lua model.request: text + usage, no tool/history/turn.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn lua_direct_request_returns_text_and_usage_without_turn() {
    let fx = Harness::new();
    fx.write_file(
        "plugins/summary.lua",
        r#"return { setup = function()
    mote.register_command("summary", function(_call)
        local rep = mote.model.request({ input = {
            { kind = "instruction", text = "Summarize the workspace." },
        } })
        assert(rep.text == "Direct summary text.", "rep.text: " .. tostring(rep.text))
        assert(rep.usage ~= nil and rep.usage.total_tokens == 18,
            "rep.usage.total_tokens: " .. tostring(rep.usage and rep.usage.total_tokens))
        assert(rep.calls ~= nil and #rep.calls == 0,
            "rep.calls: " .. tostring(rep.calls and #rep.calls))
        return "done"
    end, { description = "direct summary request" })
end }"#,
    );
    let init = fx.write_file("plugins/init.lua", r#"return { "./summary.lua" }"#);

    fx.transport.expect(expect_sse(
        API_KEY_CONNECTION_ID,
        text_sse("resp_direct", "Direct summary text.", usage(11, 7)),
    ));

    let hl = fx.headless(KEY_ALIAS, Some(init));
    within(hl.create("s1")).await.unwrap();
    assert_eq!(
        within(hl.invoke_command("summary", vec![])).await.unwrap(),
        InvokeOutcome::Handled
    );

    println!("route[direct]: {}", fx.transport.summary());
    assert_eq!(fx.transport.seen_count(API_KEY_CONNECTION_ID), 1);
    assert_eq!(fx.transport.seen_count(CHATGPT_CONNECTION_ID), 0);

    // The direct request itself: instructions only, no tools.
    let seen = fx.transport.seen();
    let body: Value = serde_json::from_slice(&seen[0].body).unwrap();
    assert_eq!(body["store"], json!(false));
    assert_eq!(body["stream"], json!(true));
    assert!(
        body.get("tools").is_none(),
        "direct request carries no tools: {body}"
    );
    let body_text = String::from_utf8_lossy(&seen[0].body);
    assert!(body_text.contains("Summarize the workspace."));

    // History: empty — the direct request (asserted inside Lua
    // above) appended no user/assistant/tool/extension entries
    // and started no turn.
    let records = fx.records("s1");
    assert!(records.is_empty(), "empty history: {records:?}");

    // No turn was started: no accepted/completed/failed turn events.
    let kinds = fx.event_kinds();
    assert!(
        !kinds
            .iter()
            .any(|k| matches!(*k, "accepted" | "completed" | "failed" | "interrupted")),
        "direct request started no turn: {kinds:?}"
    );

    fx.transport.assert_complete();
    within(hl.shutdown()).await;
}

// ---------------------------------------------------------------------------
// Regression: an expectation queued on the wrapper but never sent
// must fail check (the inner fixture never sees it, so delegating
// to the inner fixture alone would silently pass).
// ---------------------------------------------------------------------------

#[test]
fn unused_expectation_fails_check() {
    let transport = StrictTransport::new();
    transport.expect(Expect::new(
        API_KEY_CONNECTION_ID,
        RESPONSES_ROUTE,
        ScriptedResponse::sse(""),
    ));
    let error = transport.check().expect_err("unused expectation must fail");
    assert!(error.contains("never sent"), "{error}");
    assert!(error.contains(API_KEY_CONNECTION_ID), "{error}");
    assert!(error.contains(RESPONSES_ROUTE), "{error}");
}
