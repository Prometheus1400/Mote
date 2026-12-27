//! Offline probe: time from a finished reply to the next request, with a large
//! unfolded context. MOTE_WINDOW_TOKENS sets its size; MOTE_MANAGER is
//! `memory` or `default`. See experiments/06-session-resume/memory.md.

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
        Call, CancelToken, Entry, Limits, Model, ModelAddress, ModelError, ModelResolver, Outcome,
        Pending, Record, RecordData, Reply, Request, ResultOf, Status,
    },
    headless::{PersistentConfig, PersistentHeadless},
};
use tempfile::TempDir;

const STEPS: usize = 12;

struct ScriptedModel {
    last_reply: Mutex<Option<Instant>>,
    gaps_us: Mutex<Vec<u128>>,
    items: Mutex<usize>,
    previous: Mutex<Vec<mote::contracts::Message>>,
    prefix_breaks: Mutex<usize>,
}

fn reply(text: &str, calls: Vec<Call>) -> Reply {
    Reply {
        sources: Vec::new(),
        effort: None,
        replay: None,
        text: text.into(),
        calls,
        usage: None,
        metadata: None,
    }
}

impl Model for ScriptedModel {
    fn attempt(
        &self,
        request: Arc<Request>,
        _: CancelToken,
        _: Arc<dyn Fn(mote::contracts::Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        let gap = self
            .last_reply
            .lock()
            .unwrap()
            .expect("started")
            .elapsed()
            .as_micros();
        self.gaps_us.lock().unwrap().push(gap);
        *self.items.lock().unwrap() = request.input.len();
        {
            let mut previous = self.previous.lock().unwrap();
            if !request.input.starts_with(&previous) {
                *self.prefix_breaks.lock().unwrap() += 1;
            }
            *previous = request.input.clone();
        }
        let index = self.gaps_us.lock().unwrap().len();
        let calls = if index < STEPS {
            vec![Call {
                id: format!("live-{index}"),
                name: "read".into(),
                args: r#"{"path":"small.txt"}"#.into(),
            }]
        } else {
            vec![]
        };
        Box::pin(async move {
            let out = reply("step", calls);
            *self.last_reply.lock().unwrap() = Some(Instant::now());
            Ok(out)
        })
    }
}

struct Resolver;
impl ModelResolver for Resolver {
    fn resolve(&self, _: Option<&str>) -> ResultOf<ModelAddress> {
        Ok(ModelAddress {
            model: "bench-script".into(),
            connection: "offline".into(),
        })
    }
}

fn seed(root: &std::path::Path, tokens: usize) -> (PathBuf, u64) {
    let store = root.join("store");
    std::fs::create_dir_all(&store).unwrap();
    let path = root.join("fixture.jsonl");
    let mut file = std::fs::File::create(&path).unwrap();
    file.write_all(b"{\"mote_header\":1,\"id\":\"bench\",\"directory\":\"/synthetic/work\"}\n")
        .unwrap();
    let (mut pos, mut chars) = (0u64, 0usize);
    let mut put = |entry: Entry| {
        pos += 1;
        let mut line = serde_json::to_vec(&RecordData::from(&Record { pos, entry })).unwrap();
        line.push(b'\n');
        file.write_all(&line).unwrap();
        pos
    };
    let mut turn = 0;
    let mut last = 0;
    // A coding-shaped turn: prompt, ten call/result pairs of ~3 KB, answer.
    while chars < tokens * 4 {
        turn += 1;
        put(Entry::User(format!(
            "task {turn}: {}",
            "please update the module ".repeat(8)
        )));
        for step in 0..10 {
            let id = format!("c{turn}-{step}");
            put(Entry::Assistant(reply(
                "Checking the next file.",
                vec![Call {
                    id: id.clone(),
                    name: "read".into(),
                    args: format!("{{\"path\":\"src/file_{step}.rs\"}}"),
                }],
            )));
            let content = "let value = compute(input); // example source line\n".repeat(60);
            chars += content.len();
            put(Entry::Tool(Outcome {
                images: Vec::new(),
                id,
                status: Status::Succeeded,
                content,
                children: vec![],
            }));
        }
        last = put(Entry::Assistant(reply(
            &"The change is complete and verified. ".repeat(12),
            vec![],
        )));
    }
    file.sync_all().unwrap();
    let seed = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("experiments/06-session-resume/seed_bundled_sqlite.py");
    let out = Command::new("python3")
        .arg(seed)
        .arg(store.join("sessions.sqlite3"))
        .arg("bench")
        .arg("/synthetic/work")
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    (store, last)
}

#[tokio::test]
#[ignore = "offline latency probe"]
async fn window_latency() {
    let tokens: usize = std::env::var("MOTE_WINDOW_TOKENS")
        .unwrap_or_else(|_| "100000".into())
        .parse()
        .unwrap();
    let manager = std::env::var("MOTE_MANAGER").unwrap_or_else(|_| "memory".into());
    let temp = TempDir::new().unwrap();
    let (store, records) = seed(temp.path(), tokens);
    let (work, home) = (temp.path().join("work"), temp.path().join("home"));
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(work.join("small.txt"), "hello\n").unwrap();
    let init = work.join("init.lua");
    let memory = if manager == "memory" {
        "{ dir = os.getenv('CARGO_MANIFEST_DIR'), plugins = { { 'mote.memory'} } },"
    } else {
        ""
    };
    std::fs::write(
        &init,
        format!("return {{{memory}{{name='bundled.store',opts={{backend='sqlite'}}}}}}\n"),
    )
    .unwrap();
    let model = Arc::new(ScriptedModel {
        last_reply: Mutex::new(None),
        gaps_us: Mutex::new(vec![]),
        items: Mutex::new(0),
        previous: Mutex::new(vec![]),
        prefix_breaks: Mutex::new(0),
    });
    let client = PersistentHeadless::new(PersistentConfig {
        init: Some(init),
        home: Some(home),
        store_root: store,
        directory: work,
        route: Some(PreparedRoute {
            model: model.clone(),
            resolver: Arc::new(Resolver),
            limits: Limits {
                window: tokens * 3,
                reserve: 1_000,
                framing: 100,
            },
        }),
        model_alias: None,
        observe: Arc::new(|_, _| {}),
    });
    client.resume("bench").await.expect("resume");
    *model.last_reply.lock().unwrap() = Some(Instant::now());
    client.turn("continue".into()).await.expect("turn");
    let gaps = model.gaps_us.lock().unwrap().clone();
    let mut warm = gaps[1..].to_vec();
    warm.sort();
    println!(
        "RESULT manager={manager} tokens={tokens} records={records} items={} cold_ms={:.1} step_median_ms={:.1} step_max_ms={:.1}",
        *model.items.lock().unwrap(),
        gaps[0] as f64 / 1e3,
        warm[warm.len() / 2] as f64 / 1e3,
        warm[warm.len() - 1] as f64 / 1e3
    );
    let last = model.previous.lock().unwrap();
    println!(
        "PREFIX breaks={} sample={:?}",
        *model.prefix_breaks.lock().unwrap(),
        last.iter()
            .rev()
            .take(2)
            .map(|m| format!("{m:?}").chars().take(150).collect::<String>())
            .collect::<Vec<_>>()
    );
    drop(last);
    client.shutdown().await;
}
