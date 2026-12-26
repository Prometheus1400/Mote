//! Phase 10A–C reversible-memory acceptance. Scripted model only; no live providers.

#[allow(dead_code, unused_imports)]
mod support;
use mote::{
    contracts::{
        Call, CancelToken, Limits, Model, ModelAddress, ModelError, ModelResolver, Pending, Reply,
        Request, ResultOf,
    },
    headless::{PersistentConfig, PersistentHeadless},
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tempfile::TempDir;

struct Script {
    replies: Mutex<VecDeque<Reply>>,
    requests: Mutex<Vec<Request>>,
    attempts: Mutex<usize>,
    fail_at: Mutex<Option<usize>>,
}
impl Script {
    fn new(replies: Vec<Reply>) -> Arc<Self> {
        Arc::new(Self {
            replies: Mutex::new(replies.into()),
            requests: Mutex::new(vec![]),
            attempts: Mutex::new(0),
            fail_at: Mutex::new(None),
        })
    }
    fn remaining(&self) -> usize {
        self.replies.lock().unwrap().len()
    }
    fn fail_on_attempt(&self, attempt: usize) {
        *self.fail_at.lock().unwrap() = Some(attempt);
    }
}
impl Model for Script {
    fn attempt(
        &self,
        req: Arc<Request>,
        _: CancelToken,
        _: Arc<dyn Fn(mote::contracts::Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        self.requests.lock().unwrap().push((*req).clone());
        let attempt = {
            let mut count = self.attempts.lock().unwrap();
            let current = *count;
            *count += 1;
            current
        };
        if *self.fail_at.lock().unwrap() == Some(attempt) {
            return Box::pin(async { Err(ModelError::new(mote::contracts::Stop::Failed)) });
        }
        let reply = self.replies.lock().unwrap().pop_front().unwrap_or_else(|| {
            panic!("unexpected model attempt {attempt}: {}", request_text(&req))
        });
        Box::pin(async move { Ok(reply) })
    }
}
struct Resolver;
impl ModelResolver for Resolver {
    fn resolve(&self, _: Option<&str>) -> ResultOf<ModelAddress> {
        Ok(ModelAddress {
            model: "scripted".into(),
            connection: "scripted".into(),
        })
    }
}
fn reply(text: &str, calls: Vec<Call>) -> Reply {
    Reply {
        effort: None,
        replay: None,
        usage: None,
        metadata: None,
        text: text.into(),
        calls,
    }
}
fn call(id: &str, name: &str, args: Value) -> Call {
    Call {
        id: id.into(),
        name: name.into(),
        args: args.to_string(),
    }
}
fn memory_call(name: &str, args: Value) -> Vec<Reply> {
    vec![
        reply("", vec![call("memory-call", name, args)]),
        reply("continued", vec![]),
    ]
}
struct Fixture {
    _temp: TempDir,
    work: PathBuf,
    store: PathBuf,
    home: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let (work, store, home) = (
            temp.path().join("work"),
            temp.path().join("store"),
            temp.path().join("home"),
        );
        for p in [&work, &store, &home] {
            std::fs::create_dir_all(p).unwrap();
        }
        Self {
            _temp: temp,
            work,
            store,
            home,
        }
    }
    fn init(&self, memory: bool, backend: &str) -> PathBuf {
        let plugin = if memory {
            "{name='bundled.memory',opts={preserve_recent_tokens=0}},"
        } else {
            ""
        };
        let path = self.work.join("init.lua");
        std::fs::write(
            &path,
            format!("return {{ {plugin} {{name='bundled.store',opts={{backend='{backend}'}}}} }}"),
        )
        .unwrap();
        path
    }
    fn init_memory_default(&self) -> PathBuf {
        let path = self.work.join("memory-default-init.lua");
        std::fs::write(
            &path,
            "return {{name='bundled.memory'}, {name='bundled.store',opts={backend='jsonl'}}}",
        )
        .unwrap();
        path
    }
    fn headless(&self, script: &Arc<Script>, init: PathBuf) -> Arc<PersistentHeadless> {
        Arc::new(PersistentHeadless::new(PersistentConfig {
            init: Some(init),
            home: Some(self.home.clone()),
            store_root: self.store.clone(),
            directory: self.work.clone(),
            model: Arc::clone(script) as Arc<dyn Model>,
            resolver: Arc::new(Resolver),
            model_alias: None,
            limits: Limits {
                window: 100_000,
                reserve: 1_000,
                framing: 100,
            },
            observe: Arc::new(|_, _| {}),
        }))
    }
}
fn request_text(req: &Request) -> String {
    format!("{:?}", req.input)
}
fn durable_policy_failures(store: &std::path::Path, backend: &str) -> Vec<u64> {
    let records: Vec<String> = if backend == "jsonl" {
        std::fs::read_to_string(store.join("s1.jsonl"))
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    } else {
        let db = rusqlite::Connection::open(store.join("sessions.sqlite3")).unwrap();
        let mut statement = db
            .prepare("SELECT encoded FROM records WHERE session_id='s1' ORDER BY pos")
            .unwrap();
        statement
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    records
        .into_iter()
        .filter_map(|encoded| serde_json::from_str::<Value>(&encoded).ok())
        .filter(|record| {
            record["entry"]["owner"] == "bundled.memory"
                && record["entry"]["entry_kind"] == "policy"
        })
        .filter_map(|record| record["entry"]["payload"]["state"]["failures"].as_u64())
        .collect()
}

fn tool_outcomes(req: &Request) -> Vec<&str> {
    req.input
        .iter()
        .filter_map(|m| match m {
            mote::contracts::Message::Conversation(mote::contracts::Entry::Tool(o)) => {
                Some(o.content.as_str())
            }
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn selected_memory_tools_are_opt_in() {
    for (selected, expected) in [(true, true), (false, false)] {
        let fx = Fixture::new();
        let script = Script::new(vec![reply("done", vec![])]);
        let hl = fx.headless(&script, fx.init(selected, "jsonl"));
        hl.create("s1").await.unwrap();
        hl.turn("inspect".into()).await.unwrap();
        let reqs = script.requests.lock().unwrap();
        for name in [
            "compress",
            "decompress",
            "search_context",
            "acp_status",
            "acp_cache",
        ] {
            assert_eq!(
                reqs[0].tools.iter().any(|t| t.name == name),
                expected,
                "{name} registration selected={selected}; diagnostics={:?}",
                hl.diagnostics()
            );
        }
        if selected {
            let status_schema: Value = serde_json::from_str(
                &reqs[0]
                    .tools
                    .iter()
                    .find(|t| t.name == "acp_status")
                    .unwrap()
                    .schema,
            )
            .unwrap();
            for field in ["scope", "view", "first", "limit"] {
                assert!(
                    status_schema["properties"].get(field).is_some(),
                    "acp_status schema missing {field}"
                );
            }
            let cache_schema: Value = serde_json::from_str(
                &reqs[0]
                    .tools
                    .iter()
                    .find(|t| t.name == "acp_cache")
                    .unwrap()
                    .schema,
            )
            .unwrap();
            for field in ["detail", "first", "limit"] {
                assert!(
                    cache_schema["properties"].get(field).is_some(),
                    "acp_cache schema missing {field}"
                );
            }
            assert!(
                hl.command_definition("memory").is_some(),
                "memory command registered with cache support"
            );
        }
        assert_eq!(script.remaining(), 0);
        drop(reqs);
        hl.shutdown().await;
    }
}

#[tokio::test]
async fn reversible_memory_is_searchable_recallable_and_fork_scoped_on_jsonl_and_sqlite() {
    for backend in ["jsonl", "sqlite"] {
        let fx = Fixture::new();
        let evidence = format!(
            "Authentication failure: refresh_token rejected. {}",
            "Detailed trace and request evidence. ".repeat(75)
        );
        std::fs::write(fx.work.join("evidence.txt"), &evidence).unwrap();
        let mut replies = vec![
            reply(
                "",
                vec![call(
                    "read-evidence",
                    "read",
                    json!({"path":"evidence.txt"}),
                )],
            ),
            reply("investigation complete", vec![]),
        ];
        replies.push(reply("child before fold", vec![]));
        replies.extend(memory_call("compress", json!({"ranges":[{"first":3,"last":4,"topic":"authentication","summary":"Refresh flow rejected an authentication request."}]})));
        replies.push(reply("child after fold", vec![]));
        replies.extend(memory_call(
            "search_context",
            json!({"query":"refresh_token","limit":5}),
        ));
        replies.extend(memory_call(
            "decompress",
            json!({"block_id":"b1","page_size":1,"offset":1}),
        ));
        replies.push(reply(
            "",
            vec![
                call("memory-status", "acp_status", json!({})),
                call("memory-cache", "acp_cache", json!({"detail":"full"})),
            ],
        ));
        replies.push(reply("continued after inspection", vec![]));
        replies.push(reply(
            "",
            vec![call(
                "restored-cache",
                "acp_cache",
                json!({"detail":"full"}),
            )],
        ));
        replies.push(reply("resumed", vec![]));
        let script = Script::new(replies);
        let hl = fx.headless(&script, fx.init(true, backend));
        hl.create("s1").await.unwrap();
        hl.turn("Investigate auth evidence".into()).await.unwrap();
        let child_before = hl.fork(hl.confirmed_through(), None).await.unwrap();
        hl.turn("Check the pre-fold fork".into()).await.unwrap();
        let before = script.requests.lock().unwrap()[2].clone();
        assert!(
            request_text(&before).contains("refresh_token")
                && !request_text(&before).contains("Refresh flow rejected"),
            "pre-fold fork sees originals only"
        );
        hl.resume("s1").await.unwrap();
        hl.turn("Fold the completed investigation".into())
            .await
            .unwrap();
        assert!(
            hl.command_definition("memory").is_some(),
            "/memory registered"
        );
        assert!(
            matches!(
                hl.invoke_command("memory", vec![]).await.unwrap(),
                mote::contracts::InvokeOutcome::Handled
            ),
            "/memory command executes"
        );
        let before_inspection = hl.confirmed_through();
        assert!(
            matches!(
                hl.invoke_command("memory", vec!["cache".into(), "full".into()])
                    .await
                    .unwrap(),
                mote::contracts::InvokeOutcome::Handled
            ),
            "/memory cache full executes"
        );
        assert_eq!(
            hl.confirmed_through(),
            before_inspection,
            "status/cache commands do not write history or policy evidence"
        );
        let child_after = hl.fork(hl.confirmed_through(), None).await.unwrap();
        hl.turn("Check the post-fold fork".into()).await.unwrap();
        let after = script.requests.lock().unwrap()[5].clone();
        assert!(
            request_text(&after).contains("Refresh flow rejected")
                && !request_text(&after).contains("Detailed trace"),
            "post-fold fork sees summary only: {}",
            request_text(&after)
        );
        assert_ne!(child_before.id, child_after.id);
        hl.resume("s1").await.unwrap();
        hl.turn("Search old evidence".into()).await.unwrap();
        hl.turn("Recall b1".into()).await.unwrap();
        let before_inspection = script.requests.lock().unwrap().len();
        hl.turn("Inspect memory".into()).await.unwrap();
        assert_eq!(
            script.requests.lock().unwrap().len() - before_inspection,
            2,
            "status/cache inspection must not invoke direct summaries or extra model requests"
        );
        hl.shutdown().await;
        let restarted = fx.headless(&script, fx.init(true, backend));
        restarted.resume("s1").await.unwrap();
        restarted
            .turn("Continue after restart".into())
            .await
            .unwrap();
        let requests = script.requests.lock().unwrap().clone();
        assert_eq!(requests[4].input.iter().filter(|m| matches!(m, mote::contracts::Message::Conversation(mote::contracts::Entry::Assistant(a)) if a.text.contains("Refresh flow rejected"))).count(), 1, "summary conversation placement once");
        assert_eq!(
            request_text(&requests[4])
                .matches("Refresh flow rejected an authentication request.")
                .count(),
            1
        );
        assert!(!request_text(&requests[4]).contains("Detailed trace"));
        assert!(
            tool_outcomes(&requests[7])
                .last()
                .is_some_and(|s| s.contains("position 4")
                    && s.contains("b1")
                    && s.contains("refresh_token")),
            "search has location and excerpt: {:?}",
            tool_outcomes(&requests[7])
        );
        assert!(
            tool_outcomes(&requests[9])
                .last()
                .is_some_and(|s| s.contains(&evidence)),
            "recall returns exact bounded evidence: {:?}",
            tool_outcomes(&requests[9])
        );
        assert!(
            tool_outcomes(&requests[11])
                .iter()
                .any(|s| s.contains("estimated_savings") && s.contains("protected")),
            "inspection reports estimates: {:?}",
            tool_outcomes(&requests[11])
        );
        assert!(
            tool_outcomes(&requests[11])
                .iter()
                .any(|s| s.contains("Cache report:")),
            "cache report: {:?}",
            tool_outcomes(&requests[11])
        );
        let inspected = tool_outcomes(&requests[11]);
        let cache = inspected
            .iter()
            .find(|s| s.contains("Cache report:"))
            .unwrap();
        assert!(
            cache.contains("source=") && cache.contains("summary=") && cache.contains("saved="),
            "fold accounting: {cache}"
        );
        assert!(
            cache.contains("prefix=unknown"),
            "missing prefix remains explicit: {cache}"
        );
        let saved = cache
            .split("saved=")
            .nth(1)
            .and_then(|value| value.split_whitespace().next())
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(0);
        assert!(
            saved >= 500,
            "accepted fold must retain ≥500 net saved units: {cache}"
        );
        assert_eq!(requests[12].input.iter().filter(|m| matches!(m, mote::contracts::Message::Conversation(mote::contracts::Entry::Assistant(a)) if a.text.contains("Refresh flow rejected"))).count(), 1, "restart projects one summary");
        assert!(!requests[12].input.iter().any(|m| matches!(m, mote::contracts::Message::Conversation(mote::contracts::Entry::Tool(o)) if o.id == "read-evidence")), "restart does not project original tool entry; recall result remains separate");
        let restored_cache = tool_outcomes(&requests[13]).join("\n");
        assert!(
            restored_cache.contains("source=")
                && restored_cache.contains("summary=")
                && restored_cache.contains("saved="),
            "fold accounting survives manager reload: {restored_cache}"
        );
        assert!(
            restored_cache.contains("prefix=unknown"),
            "reload does not invent a prefix: {restored_cache}"
        );
        if backend == "jsonl" {
            let text = std::fs::read_to_string(fx.store.join("s1.jsonl")).unwrap();
            assert!(text.contains("bundled.memory") && text.contains("checkpoint"));
            assert!(
                text.contains(r#""entry_kind":"policy""#) && text.contains("fold_evidence"),
                "policy and measured fold evidence persist for bounded replay"
            );
            assert!(text.contains("refresh_token"));
        } else {
            assert!(
                !std::fs::read_dir(&fx.store)
                    .unwrap()
                    .collect::<Vec<_>>()
                    .is_empty()
            );
        }
        assert_eq!(script.remaining(), 0);
        restarted.shutdown().await;
    }
}

#[tokio::test]
async fn three_rejected_folds_count_once_then_successful_savings_reset_failures() {
    for backend in ["jsonl", "sqlite"] {
        let fx = Fixture::new();
        let evidence = format!(
            "Large evidence for a successful later fold. {}",
            "source detail. ".repeat(250)
        );
        std::fs::write(fx.work.join("evidence.txt"), &evidence).unwrap();
        let invalid = |id| {
            call(
                id,
                "compress",
                json!({"ranges":[{"first":99,"last":100,"topic":"stale","summary":"not applicable"}]}),
            )
        };
        let script = Script::new(vec![
            reply(
                "",
                vec![call(
                    "read-evidence",
                    "read",
                    json!({"path":"evidence.txt"}),
                )],
            ),
            reply("evidence read", vec![]),
            reply(
                "",
                vec![
                    invalid("bad-fold-1"),
                    invalid("bad-fold-2"),
                    invalid("bad-fold-3"),
                ],
            ),
            reply("three rejected folds", vec![]),
            reply("quiet step", vec![]),
            reply(
                "",
                vec![call(
                    "good-fold",
                    "compress",
                    json!({"ranges":[{"first":3,"last":4,"topic":"evidence","summary":"Large evidence was read and retained as a concise verified finding."}]}),
                )],
            ),
            reply("fold accepted", vec![]),
        ]);
        let hl = fx.headless(&script, fx.init(true, backend));
        hl.create("s1").await.unwrap();
        hl.turn("Read evidence".into()).await.unwrap();
        hl.turn("Try three stale folds".into()).await.unwrap();
        let failures = durable_policy_failures(&fx.store, backend);
        assert_eq!(
            failures.last(),
            Some(&3),
            "three rejected calls in one response count separately ({backend}): {failures:?}"
        );
        hl.turn("Quiet follow-up".into()).await.unwrap();
        let failures = durable_policy_failures(&fx.store, backend);
        assert_eq!(
            failures.last(),
            Some(&3),
            "quiet replay must not recount prior rejected outcomes ({backend}): {failures:?}"
        );
        hl.turn("Fold the completed evidence".into()).await.unwrap();
        let failures = durable_policy_failures(&fx.store, backend);
        assert_eq!(
            failures.last(),
            Some(&0),
            "accepted fold saving >=500 resets failures ({backend}): {failures:?}"
        );
        let requests = script.requests.lock().unwrap();
        let failed = tool_outcomes(&requests[3]);
        assert_eq!(
            failed
                .iter()
                .filter(|outcome| outcome.starts_with("Compression failed:"))
                .count(),
            3
        );
        assert!(
            tool_outcomes(&requests[6])
                .iter()
                .any(|outcome| outcome.contains("Compressed blocks:"))
        );
        assert_eq!(script.remaining(), 0);
        drop(requests);
        hl.shutdown().await;
    }
}

#[tokio::test]
async fn manual_compact_uses_the_scripted_offline_model() {
    let fx = Fixture::new();
    let evidence = format!(
        "Finding: auth session requires refresh_token. {}",
        "trace evidence for compaction. ".repeat(75)
    );
    std::fs::write(fx.work.join("evidence.txt"), evidence).unwrap();
    let mut scripted = Vec::new();
    for index in 0..8 {
        scripted.push(reply(
            "",
            vec![call(
                &format!("read-evidence-{index}"),
                "read",
                json!({"path":"evidence.txt"}),
            )],
        ));
        scripted.push(reply("investigation done", vec![]));
    }
    scripted.push(reply("Manual compact summary", vec![]));
    let script = Script::new(scripted);
    let hl = Arc::new(PersistentHeadless::new(PersistentConfig {
        init: Some(fx.init(true, "jsonl")),
        home: Some(fx.home.clone()),
        store_root: fx.store.clone(),
        directory: fx.work.clone(),
        model: Arc::clone(&script) as Arc<dyn Model>,
        resolver: Arc::new(Resolver),
        model_alias: None,
        limits: Limits {
            window: 12_000,
            reserve: 100,
            framing: 10,
        },
        observe: Arc::new(|_, _| {}),
    }));
    hl.create("manual").await.unwrap();
    for index in 0..8 {
        hl.turn(format!("Investigate trace {index}")).await.unwrap();
    }
    assert!(hl.command_definition("memory").is_some());
    assert!(matches!(
        hl.invoke_command("memory", vec![]).await.unwrap(),
        mote::contracts::InvokeOutcome::Handled
    ));
    let before = script.requests.lock().unwrap().len();
    let _ = hl.compact().await.unwrap();
    let requests = script.requests.lock().unwrap().clone();
    assert!(
        requests.len() > before,
        "manual compact issued injected request"
    );
    assert!(request_text(requests.last().unwrap()).contains("Summarize"));
    assert_eq!(script.remaining(), 0);
    hl.shutdown().await;
}

#[tokio::test]
async fn emergency_summary_failure_preserves_older_records_and_surfaces_budget() {
    let fx = Fixture::new();
    let evidence = format!(
        "refresh_token failure evidence. {}",
        "Large provider trace. ".repeat(2_000)
    );
    std::fs::write(fx.work.join("evidence.txt"), &evidence).unwrap();
    let script = Script::new(vec![
        reply("older answer", vec![]),
        reply(
            "",
            vec![call(
                "read-evidence",
                "read",
                json!({"path":"evidence.txt"}),
            )],
        ),
    ]);
    script.fail_on_attempt(2);
    let hl = Arc::new(PersistentHeadless::new(PersistentConfig {
        init: Some(fx.init_memory_default()),
        home: Some(fx.home.clone()),
        store_root: fx.store.clone(),
        directory: fx.work.clone(),
        model: Arc::clone(&script) as Arc<dyn Model>,
        resolver: Arc::new(Resolver),
        model_alias: None,
        limits: Limits {
            window: 12_000,
            reserve: 100,
            framing: 10,
        },
        observe: Arc::new(|_, _| {}),
    }));
    hl.create("emergency").await.unwrap();
    hl.turn("earlier".into()).await.unwrap();
    let result = hl.turn("Read the evidence file".into()).await;
    assert!(
        matches!(result, Err(mote::contracts::Fault::Budget)),
        "fallback failure should surface budget: {result:?}"
    );
    let requests = script.requests.lock().unwrap().clone();
    assert_eq!(
        requests.len(),
        3,
        "two regular attempts plus emergency summary request"
    );
    let fallback_input = request_text(&requests[2]);
    assert!(
        fallback_input.contains("Summarize")
            && fallback_input.contains("earlier")
            && fallback_input.contains("older answer"),
        "fallback summarizes completed earlier turn: {fallback_input}"
    );
    assert!(
        !fallback_input.contains("Large provider trace"),
        "oversized recent tool result remains protected"
    );
    let stored = std::fs::read_to_string(fx.store.join("emergency.jsonl")).unwrap();
    assert!(
        stored.contains("Large provider trace") && stored.contains("refresh_token"),
        "original evidence remains durable"
    );
    assert!(
        !stored.contains("entry_kind\":\"summary\""),
        "failed fallback did not save a partial summary"
    );
    hl.shutdown().await;
}
