//! Offline phase 10B probe for the real opt-in bundled memory manager.
//! See experiments/06-session-resume/memory.md. Run one size at a time.

use mote::headless::PreparedRoute;
use std::{
    io::Write,
    path::PathBuf,
    process::Command,
    sync::{Arc, Mutex},
    time::Instant,
};

use mote::{
    contracts::{
        Call, CancelToken, Entry, ExtensionEntry, Limits, Message, Model, ModelAddress, ModelError,
        ModelResolver, Pending, Record, RecordData, Reply, Request, ResultOf, Status,
    },
    headless::{PersistentConfig, PersistentHeadless},
};
use tempfile::TempDir;

struct ScriptedModel {
    turn_started: Mutex<Option<Instant>>,
    attempt_ns: Mutex<Vec<u128>>,
    requests: Mutex<Vec<Vec<Message>>>,
}

impl Model for ScriptedModel {
    fn attempt(
        &self,
        request: Arc<Request>,
        _: CancelToken,
        _: Arc<dyn Fn(mote::contracts::Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        self.attempt_ns.lock().unwrap().push(
            self.turn_started
                .lock()
                .unwrap()
                .expect("turn start set")
                .elapsed()
                .as_nanos(),
        );
        self.requests.lock().unwrap().push(request.input.clone());
        let index = self.attempt_ns.lock().unwrap().len();
        let calls = match index {
            3 => vec![Call {
                id: "search-1".into(),
                name: "memory_search".into(),
                args: r#"{"query":"refresh_token","limit":1}"#.into(),
            }],
            5 => vec![Call {
                id: "recall-1".into(),
                name: "memory_recall".into(),
                args: r#"{"block_id":"b1","first":1,"last":1,"page_size":1}"#.into(),
            }],
            _ => vec![],
        };
        Box::pin(async move {
            Ok(Reply {
                sources: Vec::new(),
                effort: None,
                replay: None,
                text: "offline scripted probe response".into(),
                calls,
                usage: None,
                metadata: None,
            })
        })
    }
}

struct Resolver;
impl ModelResolver for Resolver {
    fn resolve(&self, _: Option<&str>) -> ResultOf<ModelAddress> {
        Ok(ModelAddress {
            model: "memory-bench-script".into(),
            connection: "offline".into(),
        })
    }
}

fn fixture(root: &std::path::Path, target: usize) -> (PathBuf, PathBuf, u64, u64) {
    let store = root.join("store");
    std::fs::create_dir_all(&store).unwrap();
    let path = root.join("fixture.jsonl");
    let mut file = std::fs::File::create(&path).unwrap();
    file.write_all(b"{\"mote_header\":1,\"id\":\"bench\",\"directory\":\"/synthetic/work\"}\n")
        .unwrap();
    let mut bytes = 0u64;
    let mut pos = 0u64;
    while bytes < target as u64 {
        pos += 1;
        let evidence = if pos == 1 {
            format!(
                "fixture exchange {pos}: UNIQUE_REFRESH_TOKEN_NEEDLE {}",
                "x".repeat(900)
            )
        } else {
            format!(
                "fixture exchange {pos}: other archive evidence {}",
                "x".repeat(16 * 1024)
            )
        };
        let record = Record {
            pos,
            entry: Entry::User(evidence),
        };
        let mut line = serde_json::to_vec(&RecordData::from(&record)).unwrap();
        line.push(b'\n');
        bytes += line.len() as u64;
        file.write_all(&line).unwrap();
    }
    pos += 1;
    let checkpoint = Record {
        pos,
        entry: Entry::Extension(ExtensionEntry {
            owner: "mote.memory".into(),
            kind: "checkpoint".into(),
            payload: serde_json::json!({"version":1,"blocks":[{"id":"b1","first":1,"last":pos-1,"topic":"synthetic history","summary":"A bounded fixture summary.","children":[]}]}),
        }),
    };
    let mut checkpoint_line = serde_json::to_vec(&RecordData::from(&checkpoint)).unwrap();
    checkpoint_line.push(b'\n');
    bytes += checkpoint_line.len() as u64;
    file.write_all(&checkpoint_line).unwrap();
    pos += 1;
    let record = Record {
        pos,
        entry: Entry::User("active prompt".into()),
    };
    let mut line = serde_json::to_vec(&RecordData::from(&record)).unwrap();
    line.push(b'\n');
    bytes += line.len() as u64;
    file.write_all(&line).unwrap();
    file.sync_all().unwrap();

    let db = store.join("sessions.sqlite3");
    let seed = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("experiments/06-session-resume/seed_bundled_sqlite.py");
    let output = Command::new("python3")
        .arg(seed)
        .arg(&db)
        .arg("bench")
        .arg("/synthetic/work")
        .arg(&path)
        .output()
        .expect("python3 seed process");
    assert!(
        output.status.success(),
        "SQLite fixture seeding failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let index_check = Command::new("python3")
        .arg("-c")
        .arg("import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); print(c.execute(\"select count(*) from extension_keys where owner='mote.memory'\").fetchone()[0], [r[1] for r in c.execute(\"pragma index_list('extension_keys')\")])")
        .arg(&db)
        .output()
        .expect("verify SQLite extension index");
    assert!(
        index_check.status.success(),
        "SQLite index check failed: {}",
        String::from_utf8_lossy(&index_check.stderr)
    );
    let index_info = String::from_utf8_lossy(&index_check.stdout);
    assert!(
        index_info.starts_with("2 ") && index_info.contains("extension_keys_lookup"),
        "checkpoint key rows/index missing: {index_info}"
    );
    (store, db, pos, bytes)
}

#[tokio::test]
#[ignore = "offline 10/100/1000 MiB probe; set MOTE_MEMORY_BENCH_MIB and run one size at a time"]
async fn benchmark_memory_resume_sizes() {
    let mib: usize = std::env::var("MOTE_MEMORY_BENCH_MIB")
        .unwrap_or_else(|_| "10".into())
        .parse()
        .expect("integer MiB");
    assert!(
        [10, 100, 1000].contains(&mib),
        "supported targets: 10, 100, 1000 MiB"
    );
    let temp = TempDir::new().unwrap();
    let (store, db, confirmed, fixture_bytes) = fixture(temp.path(), mib * 1024 * 1024);
    let work = temp.path().join("work");
    let home = temp.path().join("home");
    for dir in [&work, &home] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let init = work.join("init.lua");
    std::fs::write(&init, "return { { dir = os.getenv('CARGO_MANIFEST_DIR'), plugins = { { 'mote.memory', opts = {preserve_recent_messages=0,preserve_recent_tokens=0,min_range_chars=0,min_summary_chars=0} } } }, { name = 'bundled.store', opts = { backend = 'sqlite' } } }\n").unwrap();
    let model = Arc::new(ScriptedModel {
        turn_started: Mutex::new(None),
        attempt_ns: Mutex::new(vec![]),
        requests: Mutex::new(vec![]),
    });
    let client = PersistentHeadless::new(PersistentConfig {
        init: Some(init),
        home: Some(home),
        store_root: store.clone(),
        directory: work,
        route: Some(PreparedRoute {
            model: model.clone(),
            resolver: Arc::new(Resolver),
            limits: Limits {
                window: 100_000,
                reserve: 1_000,
                framing: 100,
            },
        }),
        model_alias: None,
        observe: Arc::new(|_, _| {}),
    });
    let resume_start = Instant::now();
    client
        .resume("bench")
        .await
        .expect("resume seeded SQLite fixture");
    let resume_ns = resume_start.elapsed().as_nanos();

    *model.turn_started.lock().unwrap() = Some(Instant::now());
    client
        .turn("continue the session".into())
        .await
        .expect("scripted cold request");
    let cold_req = model.requests.lock().unwrap()[0].clone();
    assert!(cold_req.iter().any(|m| matches!(m, Message::Conversation(Entry::User(text)) if text.contains("A bounded fixture summary"))), "actual request omitted checkpoint summary");
    assert!(!cold_req.iter().any(|m| matches!(m, Message::Conversation(Entry::User(s)) if s.contains("refresh_token evidence"))), "folded archive text leaked into request");
    let cold_to_attempt_ns = model.attempt_ns.lock().unwrap()[0];

    *model.turn_started.lock().unwrap() = Some(Instant::now());
    client
        .turn("warm follow-up".into())
        .await
        .expect("scripted warm request");
    let warm_to_attempt_ns = model.attempt_ns.lock().unwrap()[1];

    *model.turn_started.lock().unwrap() = Some(Instant::now());
    client
        .turn("search folded evidence".into())
        .await
        .expect("scripted bounded search");
    let search_to_following_attempt_ns = model.attempt_ns.lock().unwrap()[3];
    let search_request = model.requests.lock().unwrap()[3].clone();
    let search_result = search_request
        .iter()
        .find_map(|message| match message {
            Message::Conversation(Entry::Tool(outcome)) if outcome.id == "search-1" => {
                Some(outcome)
            }
            _ => None,
        })
        .expect("request contains search-1 tool outcome");
    assert_eq!(
        search_result.status,
        Status::Succeeded,
        "search-1 must succeed"
    );
    assert!(
        search_result
            .content
            .contains("UNIQUE_REFRESH_TOKEN_NEEDLE"),
        "search-1 result must contain the unique evidence needle: {}",
        search_result.content
    );
    assert!(
        search_result.content.contains("block b1"),
        "search-1 result must identify block b1: {}",
        search_result.content
    );

    *model.turn_started.lock().unwrap() = Some(Instant::now());
    client
        .turn("recall one evidence item".into())
        .await
        .expect("scripted small recall");
    let recall_to_following_attempt_ns = model.attempt_ns.lock().unwrap()[5];
    let recall_request = model.requests.lock().unwrap()[5].clone();
    let recall_result = recall_request
        .iter()
        .find_map(|message| match message {
            Message::Conversation(Entry::Tool(outcome)) if outcome.id == "recall-1" => {
                Some(outcome)
            }
            _ => None,
        })
        .expect("request contains recall-1 tool outcome");
    assert_eq!(
        recall_result.status,
        Status::Succeeded,
        "recall-1 must succeed"
    );
    assert!(
        recall_result
            .content
            .contains("UNIQUE_REFRESH_TOKEN_NEEDLE"),
        "recall-1 result must contain the unique evidence needle: {}",
        recall_result.content
    );

    let db_bytes = std::fs::metadata(&db).unwrap().len();
    eprintln!(
        "10B mib={mib} fixture_bytes={fixture_bytes} sqlite_bytes={db_bytes} confirmed={confirmed} resume_open_ns={resume_ns} cold_turn_to_attempt_ns={cold_to_attempt_ns} warm_turn_to_attempt_ns={warm_to_attempt_ns} search_turn_to_following_attempt_ns={search_to_following_attempt_ns} recall_turn_to_following_attempt_ns={recall_to_following_attempt_ns} bytes_read=not_instrumented checkpoint_growth=seeded_fixture_only"
    );
    client.shutdown().await;
}
