//! Offline probe: time from a finished reply to the next request, with a large
//! unfolded context, and the part of it that prepares the request, which is
//! where `context.select` runs. MOTE_WINDOW_TOKENS sets its size; MOTE_MANAGER is
//! `infinite-context` or `default`. See experiments/06-session-resume/infinite-context.md.

use mote::headless::PreparedRoute;
use std::{
    io::Write,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::{Layer, Registry, registry::LookupSpan};

use mote::{
    contracts::{
        Call, CancelToken, Entry, Limits, Model, ModelAddress, ModelError, ModelResolver, Outcome,
        Pending, Record, RecordData, Reply, Request, ResultOf, Status,
    },
    headless::{PersistentConfig, PersistentHeadless},
};
use tempfile::TempDir;

use crate::measure::{millis, times};
use crate::seeded_store::seed;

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
        thinking: String::new(),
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

/// The time from the start of each step's preparation to its finished request,
/// from the trace events that Mote logs.
struct Preparations(Arc<Mutex<Vec<Duration>>>);

impl<S> Layer<S> for Preparations
where
    S: tracing::Subscriber + for<'a> LookupSpan<'a>,
{
    fn on_new_span(
        &self,
        _: &tracing::span::Attributes<'_>,
        id: &tracing::span::Id,
        context: Context<'_, S>,
    ) {
        let span = context.span(id).expect("a new span");
        if span.name() == "prepare" {
            span.extensions_mut().insert(Instant::now());
        }
    }

    fn on_event(&self, event: &tracing::Event<'_>, context: Context<'_, S>) {
        if event.metadata().name() == "prepare.finished" {
            let span = context.event_span(event).expect("inside its span");
            let started = *span.extensions().get::<Instant>().expect("timed");
            self.0.lock().unwrap().push(started.elapsed());
        }
    }
}

async fn fixture(root: &std::path::Path, tokens: usize) -> (PathBuf, u64) {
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
        put(Entry::User(
            format!("task {turn}: {}", "please update the module ".repeat(8)).into(),
        ));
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
    let work = std::path::Path::new("/synthetic/work");
    assert_eq!(seed(&store, "bench", work, &path).await, last);
    (store, last)
}

#[tokio::test]
#[ignore = "offline latency probe"]
async fn window_latency() {
    let tokens: usize = std::env::var("MOTE_WINDOW_TOKENS")
        .unwrap_or_else(|_| "100000".into())
        .parse()
        .unwrap();
    let manager = std::env::var("MOTE_MANAGER").unwrap_or_else(|_| "infinite-context".into());
    let temp = TempDir::new().unwrap();
    let (store, records) = fixture(temp.path(), tokens).await;
    let (work, home) = (temp.path().join("work"), temp.path().join("home"));
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(work.join("small.txt"), "hello\n").unwrap();
    let init = work.join("init.lua");
    let plugin = if manager == "infinite-context" {
        "{ dir = os.getenv('CARGO_MANIFEST_DIR'), plugins = { { 'mote.infinite-context'} } },"
    } else {
        ""
    };
    std::fs::write(
        &init,
        format!("return {{{plugin}{{name='bundled.store',opts={{backend='sqlite'}}}}}}\n"),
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
            effort: Default::default(),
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
    let preparations = Arc::new(Mutex::new(Vec::new()));
    // The test's runtime has one thread, so this sees the whole turn.
    let _traced = tracing::subscriber::set_default(
        Registry::default().with(Preparations(Arc::clone(&preparations))),
    );
    *model.last_reply.lock().unwrap() = Some(Instant::now());
    client.turn("continue".into()).await.expect("turn");
    let gaps = model.gaps_us.lock().unwrap().clone();
    assert_eq!(gaps.len(), STEPS, "one request for each step");
    let gaps: Vec<f64> = gaps.iter().map(|gap| *gap as f64 / 1e3).collect();
    println!("{records} records, {} items", *model.items.lock().unwrap());
    let name = format!("window {manager} {tokens} tokens");
    millis(&format!("{name}: first request"), &gaps[..1]);
    millis(&format!("{name}: later requests"), &gaps[1..]);
    let preparations = preparations.lock().unwrap().clone();
    assert_eq!(preparations.len(), STEPS, "one preparation for each step");
    times(&format!("{name}: first preparation"), &preparations[..1]);
    times(&format!("{name}: later preparations"), &preparations[1..]);
    {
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
    }
    client.shutdown().await;
}
