//! Phase 10A–C Infinite-context acceptance. Scripted model only; no live providers.

#[allow(dead_code, unused_imports)]
mod support;
use crate::scripted::Resolver;
use mote::headless::PreparedRoute;
use mote::{
    contracts::{Call, CancelToken, Limits, Model, ModelError, Pending, Reply, Request},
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
    overflow_at: Mutex<Option<usize>>,
}
impl Script {
    fn new(replies: Vec<Reply>) -> Arc<Self> {
        Arc::new(Self {
            replies: Mutex::new(replies.into()),
            requests: Mutex::new(vec![]),
            attempts: Mutex::new(0),
            overflow_at: Mutex::new(None),
        })
    }
    fn remaining(&self) -> usize {
        self.replies.lock().unwrap().len()
    }
    fn overflow_on_attempt(&self, attempt: usize) {
        *self.overflow_at.lock().unwrap() = Some(attempt);
    }
}
impl Model for Script {
    fn attempt(
        &self,
        req: Arc<Request>,
        _: CancelToken,
        emit: Arc<dyn Fn(mote::contracts::Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        self.requests.lock().unwrap().push((*req).clone());
        let attempt = {
            let mut count = self.attempts.lock().unwrap();
            let current = *count;
            *count += 1;
            current
        };
        if *self.overflow_at.lock().unwrap() == Some(attempt) {
            return Box::pin(async {
                Err(ModelError::new(mote::contracts::Stop::ContextOverflow))
            });
        }
        let reply = self.replies.lock().unwrap().pop_front().unwrap_or_else(|| {
            panic!("unexpected model attempt {attempt}: {}", request_text(&req))
        });
        // Stream the way providers do: cumulative text, a few bytes at a time.
        for end in (0..=reply.text.len()).step_by(3) {
            if end > 0 && reply.text.is_char_boundary(end) {
                emit(mote::contracts::Preview::Text(
                    reply.text[..end].to_string(),
                ));
            }
        }
        Box::pin(async move { Ok(reply) })
    }
}
fn reply(text: &str, calls: Vec<Call>) -> Reply {
    Reply {
        thinking: String::new(),
        sources: Vec::new(),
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
fn infinite_context_call(name: &str, args: Value) -> Vec<Reply> {
    vec![
        reply("", vec![call("infinite-context-call", name, args)]),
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
    fn init(&self, infinite_context: bool, backend: &str) -> PathBuf {
        let plugin = if infinite_context {
            "{ dir = os.getenv('CARGO_MANIFEST_DIR'), plugins = { { 'mote.infinite-context',opts={preserve_recent_messages=0,preserve_recent_tokens=0,min_range_chars=0,min_summary_chars=0}} } },"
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
    fn init_infinite_context_default(&self) -> PathBuf {
        let path = self.work.join("infinite-context-default-init.lua");
        std::fs::write(
            &path,
            "return { { dir = os.getenv('CARGO_MANIFEST_DIR'), plugins = { 'mote.infinite-context' } }, { name = 'bundled.store', opts = { backend = 'jsonl' } } }",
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
            route: Some(PreparedRoute {
                model: Arc::clone(script) as Arc<dyn Model>,
                resolver: Arc::new(Resolver),
                limits: Limits {
                    window: 100_000,
                    reserve: 1_000,
                    framing: 100,
                },
            }),
            model_alias: None,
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
            record["entry"]["owner"] == "mote.infinite-context"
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
                // Drop the position tag that infinite-context puts on its own line.
                Some(match o.content.split_once('\n') {
                    Some((tag, content)) if tag.starts_with("<mem ") => content,
                    _ => o.content.as_str(),
                })
            }
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn selected_infinite_context_tools_are_opt_in() {
    for (selected, expected) in [(true, true), (false, false)] {
        let fx = Fixture::new();
        let script = Script::new(vec![reply("done", vec![])]);
        let hl = fx.headless(&script, fx.init(selected, "jsonl"));
        hl.create("s1").await.unwrap();
        hl.turn("inspect".into()).await.unwrap();
        {
            let reqs = script.requests.lock().unwrap();
            for name in [
                "infinite_context_compress",
                "infinite_context_recall",
                "infinite_context_search",
                "infinite_context_status",
                "infinite_context_cache",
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
                        .find(|t| t.name == "infinite_context_status")
                        .unwrap()
                        .schema,
                )
                .unwrap();
                for field in ["scope", "view", "first", "limit"] {
                    assert!(
                        status_schema["properties"].get(field).is_some(),
                        "infinite_context_status schema missing {field}"
                    );
                }
                let cache_schema: Value = serde_json::from_str(
                    &reqs[0]
                        .tools
                        .iter()
                        .find(|t| t.name == "infinite_context_cache")
                        .unwrap()
                        .schema,
                )
                .unwrap();
                for field in ["detail", "first", "limit"] {
                    assert!(
                        cache_schema["properties"].get(field).is_some(),
                        "infinite_context_cache schema missing {field}"
                    );
                }
                assert!(
                    hl.command_definition("infinite-context").is_some(),
                    "infinite-context command registered with cache support"
                );
            }
            assert_eq!(script.remaining(), 0);
        }
        hl.shutdown().await;
    }
}

#[tokio::test]
async fn infinite_context_is_searchable_recallable_and_fork_scoped_on_jsonl_and_sqlite() {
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
        replies.extend(infinite_context_call("infinite_context_compress", json!({"ranges":[{"first":3,"last":4,"topic":"authentication","summary":"Refresh flow rejected an authentication request."}]})));
        replies.push(reply("child after fold", vec![]));
        replies.extend(infinite_context_call(
            "infinite_context_search",
            json!({"query":"refresh_token","limit":5}),
        ));
        replies.extend(infinite_context_call(
            "infinite_context_recall",
            json!({"block_id":"b1","page_size":1,"offset":1}),
        ));
        replies.push(reply(
            "",
            vec![
                call(
                    "infinite-context-status",
                    "infinite_context_status",
                    json!({}),
                ),
                call(
                    "infinite-context-cache",
                    "infinite_context_cache",
                    json!({"detail":"full"}),
                ),
            ],
        ));
        replies.push(reply("continued after inspection", vec![]));
        replies.push(reply(
            "",
            vec![call(
                "restored-cache",
                "infinite_context_cache",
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
            hl.command_definition("infinite-context").is_some(),
            "/infinite-context registered"
        );
        assert!(
            matches!(
                hl.invoke_command("infinite-context", vec![]).await.unwrap(),
                mote::contracts::InvokeOutcome::Handled
            ),
            "/infinite-context command executes"
        );
        let before_inspection = hl.confirmed_through();
        assert!(
            matches!(
                hl.invoke_command("infinite-context", vec!["cache".into(), "full".into()])
                    .await
                    .unwrap(),
                mote::contracts::InvokeOutcome::Handled
            ),
            "/infinite-context cache full executes"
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
        hl.turn("Inspect context".into()).await.unwrap();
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
        assert_eq!(requests[4].input.iter().filter(|m| matches!(m, mote::contracts::Message::Conversation(mote::contracts::Entry::User(text)) if text.contains("Refresh flow rejected"))).count(), 1, "summary conversation placement once");
        assert_eq!(
            request_text(&requests[4])
                .matches("Refresh flow rejected an authentication request.")
                .count(),
            2,
            "once in the block and once in the short call that wrote it"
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
        assert_eq!(requests[12].input.iter().filter(|m| matches!(m, mote::contracts::Message::Conversation(mote::contracts::Entry::User(text)) if text.contains("Refresh flow rejected"))).count(), 1, "restart projects one summary");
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
            assert!(text.contains("mote.infinite-context") && text.contains("checkpoint"));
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
                "infinite_context_compress",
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
                    "infinite_context_compress",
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
        {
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
        }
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
        route: Some(PreparedRoute {
            model: Arc::clone(&script) as Arc<dyn Model>,
            resolver: Arc::new(Resolver),
            limits: Limits {
                window: 12_000,
                reserve: 100,
                framing: 10,
            },
        }),
        model_alias: None,
        observe: Arc::new(|_, _| {}),
    }));
    hl.create("manual").await.unwrap();
    for index in 0..8 {
        hl.turn(format!("Investigate trace {index}")).await.unwrap();
    }
    assert!(hl.command_definition("infinite-context").is_some());
    assert!(matches!(
        hl.invoke_command("infinite-context", vec![]).await.unwrap(),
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

/// Small-window client over the JSONL store, so tests can read what was saved.
/// Notices posted since the last call, as `level persist text`.
fn notices(hl: &PersistentHeadless) -> Vec<String> {
    let host = hl.ui_host().unwrap();
    let list = host.take_notices();
    list.into_iter()
        .map(|n| format!("{} {} {}", n.level, n.persist, n.text))
        .collect()
}

fn small_window(fx: &Fixture, script: &Arc<Script>, init: PathBuf) -> Arc<PersistentHeadless> {
    Arc::new(PersistentHeadless::new(PersistentConfig {
        init: Some(init),
        home: Some(fx.home.clone()),
        store_root: fx.store.clone(),
        directory: fx.work.clone(),
        route: Some(PreparedRoute {
            model: Arc::clone(script) as Arc<dyn Model>,
            resolver: Arc::new(Resolver),
            limits: Limits {
                window: 12_000,
                reserve: 100,
                framing: 10,
            },
        }),
        model_alias: None,
        observe: Arc::new(|_, _| {}),
    }))
}

#[tokio::test]
async fn oversized_evidence_is_shortened_without_a_model_call_and_stays_shortened() {
    let fx = Fixture::new();
    let evidence = format!(
        "refresh_token failure evidence. {}end of trace",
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
        reply("read it", vec![]),
        reply("still here", vec![]),
    ]);
    let hl = small_window(&fx, &script, fx.init_infinite_context_default());
    hl.create("emergency").await.unwrap();
    hl.turn("earlier".into()).await.unwrap();
    hl.turn("Read the evidence file".into()).await.unwrap();
    let posted = notices(&hl);
    assert_eq!(posted.len(), 1, "{posted:?}");
    assert!(
        posted[0].starts_with("warning true Context is nearly full. Shortened 1 large message"),
        "{posted:?}"
    );
    hl.turn("Continue".into()).await.unwrap();
    assert_eq!(notices(&hl), Vec::<String>::new(), "said once");
    let requests = script.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 4, "shortening makes no extra model call");
    let shown = tool_outcomes(&requests[2])[0];
    assert!(
        shown.starts_with("refresh_token failure evidence.")
            && shown.contains("[truncated for context space")
            && shown.ends_with("end of trace")
            && shown.len() < 5_000,
        "{shown}"
    );
    assert_eq!(
        shown,
        tool_outcomes(&requests[3])[0],
        "later requests repeat the same shortened bytes"
    );
    hl.shutdown().await;
    let stored = std::fs::read_to_string(fx.store.join("emergency.jsonl")).unwrap();
    assert!(stored.contains(evidence.trim_end()), "history keeps it all");
}

#[tokio::test]
async fn provider_overflow_retries_once_with_a_smaller_request() {
    let fx = Fixture::new();
    let evidence = "Large provider trace. ".repeat(900);
    std::fs::write(fx.work.join("evidence.txt"), &evidence).unwrap();
    let script = Script::new(vec![
        reply(
            "",
            vec![call(
                "read-evidence",
                "read",
                json!({"path":"evidence.txt"}),
            )],
        ),
        reply("recovered", vec![]),
    ]);
    // The estimate fits the window, but the provider disagrees.
    script.overflow_on_attempt(1);
    let hl = small_window(&fx, &script, fx.init_infinite_context_default());
    hl.create("overflow").await.unwrap();
    hl.turn("Read the evidence file".into()).await.unwrap();
    let requests = script.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 3);
    assert_eq!(tool_outcomes(&requests[1])[0], evidence);
    assert!(tool_outcomes(&requests[2])[0].contains("[truncated for context space"));
    let posted = notices(&hl);
    assert_eq!(posted.len(), 1, "{posted:?}");
    assert!(
        posted[0].starts_with("warning true The provider said the context was too long."),
        "{posted:?}"
    );
    hl.shutdown().await;

    // A conversation with nothing to shorten keeps the provider's error.
    let script = Script::new(vec![]);
    script.overflow_on_attempt(0);
    let hl = small_window(&fx, &script, fx.init_infinite_context_default());
    hl.create("stuck").await.unwrap();
    let result = hl.turn("hello".into()).await;
    assert!(
        matches!(&result, Err(mote::contracts::Fault::Model(error))
            if error.stop == mote::contracts::Stop::ContextOverflow),
        "{result:?}"
    );
    assert_eq!(script.requests.lock().unwrap().len(), 1);
    assert_eq!(notices(&hl), Vec::<String>::new());
    hl.shutdown().await;
}

#[tokio::test]
async fn copied_tags_never_reach_the_display_or_history() {
    let fx = Fixture::new();
    let script = Script::new(vec![
        reply(
            "<mem tokens=\"18\" type=\"assistant\">2</mem>\nNo worries. a < b, <b>bold</b>.",
            vec![],
        ),
        reply("ok", vec![]),
    ]);
    let previews = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&previews);
    let hl = Arc::new(PersistentHeadless::new(PersistentConfig {
        init: Some(fx.init_infinite_context_default()),
        home: Some(fx.home.clone()),
        store_root: fx.store.clone(),
        directory: fx.work.clone(),
        route: Some(PreparedRoute {
            model: Arc::clone(&script) as Arc<dyn Model>,
            resolver: Arc::new(Resolver),
            limits: Limits {
                window: 100_000,
                reserve: 1_000,
                framing: 100,
            },
        }),
        model_alias: None,
        observe: Arc::new(move |_, event| {
            if let mote::contracts::Event::Preview(mote::contracts::Preview::Text(text)) = event {
                seen.lock().unwrap().push(text.clone());
            }
        }),
    }));
    hl.create("echo").await.unwrap();
    hl.turn("thanks".into()).await.unwrap();
    hl.turn("again".into()).await.unwrap();
    let previews = previews.lock().unwrap().clone();
    assert!(!previews.is_empty(), "filtered text still streams");
    for text in &previews {
        assert!(
            "No worries. a < b, <b>bold</b>.".starts_with(text.as_str()) || "ok".starts_with(text),
            "{text:?}"
        );
    }
    let second = request_text(&script.requests.lock().unwrap()[1]);
    assert_eq!(
        second
            .matches("type=\\\"assistant\\\">3</mem>\\nNo worries.")
            .count(),
        1,
        "the next request tags the clean reply once: {second}"
    );
    assert!(hl.diagnostics().is_empty(), "{:?}", hl.diagnostics());
    hl.shutdown().await;
    let stored = std::fs::read_to_string(fx.store.join("echo.jsonl")).unwrap();
    assert!(stored.contains("No worries.") && !stored.contains("<mem "));
}

#[tokio::test]
async fn manual_compact_summarizes_earlier_folds_and_old_fold_calls_are_clipped() {
    let fx = Fixture::new();
    std::fs::write(
        fx.work.join("evidence.txt"),
        "trace evidence for compaction. ".repeat(150),
    )
    .unwrap();
    let read = |id: &str| {
        vec![
            reply("", vec![call(id, "read", json!({"path":"evidence.txt"}))]),
            reply("noted", vec![]),
        ]
    };
    let summary = format!("BLOCK FACT: port 4177. {}THE END", "detail ".repeat(60));
    let mut replies = read("r1");
    // Position 4 is the tool result. Its untagged call is folded with it.
    replies.extend(infinite_context_call(
        "infinite_context_compress",
        json!({"ranges":[{"first":4,"last":4,"topic":"ports","summary":summary}]}),
    ));
    for id in ["r2", "r3", "r4"] {
        replies.extend(read(id));
    }
    replies.push(reply("Compacted: port 4177 and later reads.", vec![]));
    replies.push(reply("done", vec![]));
    let script = Script::new(replies);
    let hl = small_window(&fx, &script, fx.init(true, "jsonl"));
    hl.create("folds").await.unwrap();
    for text in ["one", "fold it", "two", "three", "four"] {
        hl.turn(text.into()).await.unwrap();
    }
    let after_fold = script.requests.lock().unwrap()[3].clone();
    assert!(
        !tool_outcomes(&after_fold)
            .iter()
            .any(|text| text.contains("trace evidence")),
        "the fold replaced its evidence"
    );
    let shown = request_text(&after_fold);
    assert!(
        shown.contains("type=\\\"block\\\" range=\\\"3-4\\\""),
        "{shown}"
    );
    assert_eq!(shown.matches("BLOCK FACT").count(), 2, "block and its call");
    assert_eq!(shown.matches("THE END").count(), 1, "the call is clipped");

    assert!(hl.compact().await.unwrap().is_some());
    let compact = request_text(script.requests.lock().unwrap().last().unwrap());
    assert!(
        compact.contains("Summarize") && compact.contains("BLOCK FACT: port 4177"),
        "earlier fold reaches the summarizer: {compact}"
    );
    assert!(!compact.contains("<mem "), "summaries see no tags");
    hl.turn("five".into()).await.unwrap();
    let last = request_text(script.requests.lock().unwrap().last().unwrap());
    assert!(last.contains("Compacted: port 4177") && !last.contains("BLOCK FACT"));
    assert_eq!(script.remaining(), 0);
    hl.shutdown().await;
}

#[tokio::test]
async fn default_manager_summarizes_after_a_provider_overflow() {
    let fx = Fixture::new();
    let answer = "older detailed answer. ".repeat(300);
    let script = Script::new(vec![
        reply(&answer, vec![]),
        reply(&answer, vec![]),
        reply("Summary of the older answers.", vec![]),
        reply("recovered", vec![]),
    ]);
    script.overflow_on_attempt(2);
    let hl = small_window(&fx, &script, fx.init(false, "jsonl"));
    hl.create("default").await.unwrap();
    for text in ["one", "two", "three"] {
        hl.turn(text.into()).await.unwrap();
    }
    let requests = script.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 5, "overflow, summary, then the retry");
    let retry = request_text(&requests[4]);
    assert!(retry.contains("Summary of the older answers.") && retry.contains("three"));
    assert!(retry.len() < request_text(&requests[2]).len());
    assert_eq!(script.remaining(), 0);
    hl.shutdown().await;
}

#[tokio::test]
async fn a_shell_run_is_conversation_to_the_infinite_context_manager() {
    let fx = Fixture::new();
    let script = Script::new(vec![reply("noted", vec![])]);
    let hl = fx.headless(&script, fx.init_infinite_context_default());
    hl.create("s1").await.unwrap();
    for draft in ["!printf %s-%s kept here", "!!printf %s-%s hid den"] {
        let shell = mote::user_shell::ShellCommand::parse(draft).unwrap();
        hl.run_shell(shell, CancelToken::new(), Arc::new(|_| {}))
            .await
            .unwrap();
    }
    hl.turn("read that".into()).await.unwrap();
    let sent = format!("{:?}", script.requests.lock().unwrap());
    assert!(
        sent.contains("infinite_context_search"),
        "the infinite-context manager ran"
    );
    assert!(sent.contains("kept-here"), "{sent}");
    assert!(!sent.contains("hid"), "{sent}");
    hl.shutdown().await;
}
