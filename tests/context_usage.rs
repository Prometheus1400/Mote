//! How full the context is, end to end: saved replies, resume, fork,
//! compaction, a model switch, `/session` and the notice. In-process scripted
//! models only.

use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use mote::{
    contracts::{
        CancelToken, Limits, Model, ModelAddress, ModelError, ModelResolver, Pending, Preview,
        Reply, Request, ResultOf, Usage,
    },
    headless::{PersistentConfig, PersistentHeadless},
    terminal::{SessionPort, frontend::session_port::SessionAppearance},
};
use tempfile::TempDir;

#[path = "support/jsonl.rs"]
mod jsonl;
#[path = "support/wait.rs"]
mod wait;

use wait::within;

/// Answers each request with the next scripted usage.
#[derive(Default)]
struct Metered(Mutex<VecDeque<Option<(u64, u64)>>>);

impl Metered {
    fn replies(&self, usages: &[Option<(u64, u64)>]) {
        self.0.lock().unwrap().extend(usages.iter().copied());
    }
}

impl Model for Metered {
    fn attempt(
        &self,
        _req: Arc<Request>,
        _cancel: CancelToken,
        _emit: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        let usage = self.0.lock().unwrap().pop_front().expect("scripted reply");
        Box::pin(async move {
            Ok(Reply {
                text: "ok".to_string(),
                effort: None,
                replay: None,
                calls: Vec::new(),
                usage: usage.map(|(input, output)| Usage {
                    input_tokens: Some(input),
                    output_tokens: Some(output),
                    cached_tokens: Some(input / 2),
                    ..Usage::default()
                }),
                metadata: None,
            })
        })
    }
}

struct Resolver;

impl ModelResolver for Resolver {
    fn resolve(&self, _alias: Option<&str>) -> ResultOf<ModelAddress> {
        Ok(ModelAddress {
            model: "metered".to_string(),
            connection: "metered".to_string(),
        })
    }
}

struct Fixture {
    root: TempDir,
    model: Arc<Metered>,
}

impl Fixture {
    fn new() -> Fixture {
        let root = TempDir::new().unwrap();
        for dir in ["work", "store", "home"] {
            std::fs::create_dir_all(root.path().join(dir)).unwrap();
        }
        Fixture {
            root,
            model: Arc::default(),
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    /// A headless client with a 100,000-token window.
    fn client(&self) -> Arc<PersistentHeadless> {
        Arc::new(PersistentHeadless::new(PersistentConfig {
            init: Some(jsonl::init(&self.path("store"), None)),
            home: Some(self.path("home")),
            store_root: self.path("store"),
            directory: self.path("work"),
            model: Arc::clone(&self.model) as Arc<dyn Model>,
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

fn appearance(client: &PersistentHeadless) -> SessionAppearance {
    SessionPort::session_appearance(client)
}

fn context(client: &PersistentHeadless) -> (Option<u64>, Option<&'static str>) {
    let shown = appearance(client);
    (shown.context_used, shown.context_unknown)
}

async fn turn(client: &PersistentHeadless, text: &str) {
    within(client.turn(text.to_string()))
        .await
        .expect("turn completes");
}

async fn info_line(client: &PersistentHeadless, label: &str) -> String {
    let info = within(client.session_info()).await.expect("session info");
    info.lines()
        .find_map(|line| line.strip_prefix(label))
        .unwrap_or_else(|| panic!("no {label} line in {info}"))
        .trim()
        .to_string()
}

#[tokio::test]
async fn follows_the_newest_reply_and_survives_resume() {
    let fixture = Fixture::new();
    fixture
        .model
        .replies(&[Some((10_000, 500)), Some((42_000, 700))]);
    let client = fixture.client();
    within(client.create("s")).await.unwrap();
    assert_eq!(context(&client), (None, None));
    assert_eq!(
        info_line(&client, "context").await,
        "no reply yet · 100k window"
    );
    assert_eq!(info_line(&client, "tokens").await, "none yet");

    turn(&client, "one").await;
    assert_eq!(context(&client), (Some(10_500), None));
    turn(&client, "two").await;
    assert_eq!(context(&client), (Some(42_700), None));
    assert_eq!(info_line(&client, "context").await, "42.7k of 100k (42%)");
    assert_eq!(
        info_line(&client, "tokens").await,
        "52k in (26k cached) · 1.2k out · 2 replies"
    );
    client.shutdown().await;

    // Read back from the store, before any prompt.
    let resumed = fixture.client();
    within(resumed.resume("s")).await.unwrap();
    assert_eq!(context(&resumed), (Some(42_700), None));
    resumed.shutdown().await;
}

#[tokio::test]
async fn a_reply_without_a_count_makes_it_unknown() {
    let fixture = Fixture::new();
    fixture.model.replies(&[Some((10_000, 500)), None]);
    let client = fixture.client();
    within(client.create("s")).await.unwrap();
    turn(&client, "one").await;
    turn(&client, "two").await;
    assert_eq!(context(&client), (None, Some("uncounted")));
    assert_eq!(
        info_line(&client, "context").await,
        "unknown · the provider sent no token count with the last reply · 100k window"
    );
    assert_eq!(
        info_line(&client, "tokens").await,
        "10k in (5k cached) · 500 out · 2 replies, 1 of them not counted"
    );
    client.shutdown().await;

    let resumed = fixture.client();
    within(resumed.resume("s")).await.unwrap();
    assert_eq!(context(&resumed), (None, Some("uncounted")));
    resumed.shutdown().await;
}

#[tokio::test]
async fn a_fork_keeps_the_context_and_counts_its_own_replies() {
    let fixture = Fixture::new();
    fixture.model.replies(&[
        Some((10_000, 500)),
        Some((42_000, 700)),
        Some((15_000, 100)),
    ]);
    let client = fixture.client();
    within(client.create("s")).await.unwrap();
    turn(&client, "one").await;
    turn(&client, "two").await;

    // Through the first reply: positions are 1 prompt, 2 reply.
    within(client.fork(2, None)).await.unwrap();
    assert_eq!(context(&client), (Some(10_500), None));
    assert_eq!(
        info_line(&client, "tokens").await,
        "none yet · since the fork"
    );
    turn(&client, "three").await;
    assert_eq!(context(&client), (Some(15_100), None));
    assert_eq!(
        info_line(&client, "tokens").await,
        "15k in (7.5k cached) · 100 out · 1 reply · since the fork"
    );
    client.shutdown().await;
}
