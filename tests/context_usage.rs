//! How full the context is, end to end: saved replies, resume, fork,
//! compaction, a model switch, `/session` and the notice. In-process scripted
//! models only.

use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use mote::{
    context_usage::WindowSource,
    contracts::{
        CancelToken, Fault, Limits, Model, ModelAddress, ModelError, ModelResolver, Pending,
        Preview, ProviderMetadata, Reply, Request, ResultOf, Usage,
    },
    headless::{PersistentConfig, PersistentHeadless, PreparedRoute, ProviderActions},
    providers::catalog::management::{ModelEntry, ModelKey},
    terminal::{ProviderActionReply, SessionPort, frontend::session_port::SessionAppearance},
};
use tempfile::TempDir;

use crate::jsonl;
use crate::runner::Runner;
use crate::wait;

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
        req: Arc<Request>,
        _cancel: CancelToken,
        _emit: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        let usage = self.0.lock().unwrap().pop_front().expect("scripted reply");
        Box::pin(async move {
            Ok(Reply {
                thinking: String::new(),
                sources: Vec::new(),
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
                metadata: Some(Box::new(ProviderMetadata {
                    provider: req.connection.clone(),
                    model: req.model.clone(),
                    connection: req.connection.clone(),
                    response_id: None,
                })),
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
            route: Some(mote::headless::PreparedRoute {
                effort: Default::default(),
                model: Arc::clone(&self.model) as Arc<dyn Model>,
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

#[tokio::test]
async fn a_compaction_makes_it_unknown_until_the_next_reply() {
    let fixture = Fixture::new();
    // The third reply is the summary.
    fixture.model.replies(&[
        Some((20_000, 10)),
        Some((40_000, 10)),
        Some((30_000, 10)),
        Some((9_000, 10)),
    ]);
    let client = fixture.client();
    within(client.create("s")).await.unwrap();
    turn(&client, &"a".repeat(60_000)).await;
    turn(&client, &"b".repeat(60_000)).await;

    within(client.compact())
        .await
        .unwrap()
        .expect("something to compact");
    assert_eq!(context(&client), (None, Some("compacted")));
    assert_eq!(
        info_line(&client, "context").await,
        "unknown until the next reply · history was compacted · 100k window"
    );
    client.shutdown().await;

    let resumed = fixture.client();
    within(resumed.resume("s")).await.unwrap();
    assert_eq!(context(&resumed), (None, Some("compacted")));
    turn(&resumed, "next").await;
    assert_eq!(context(&resumed), (Some(9_010), None));
    resumed.shutdown().await;
}

/// Two models to switch to: a built-in one, budgeted at 20k, and a
/// configured endpoint's that gives no window.
struct Switch(Arc<Metered>);

fn not_here<T>() -> ResultOf<T> {
    Err(Fault::Invalid("not in this test".to_string()))
}

impl ProviderActions for Switch {
    fn list_models(&self, _refresh: bool) -> Pending<'_, ResultOf<Vec<ModelEntry>>> {
        let entry = |connection: &str, model: &str| ModelEntry {
            key: ModelKey::new(connection, None, model),
            provider: connection.to_string(),
            account_label: None,
            available: true,
        };
        // One model that two accounts of a connection offer.
        let account = |name: &str| ModelEntry {
            key: ModelKey::new("chatgpt", Some(name.to_string()), "twice"),
            ..entry("chatgpt", "twice")
        };
        let entries = vec![
            entry("api-key", "small"),
            entry("box", "unlisted"),
            account("a"),
            account("b"),
        ];
        Box::pin(async move { Ok(entries) })
    }
    fn prepare_route(&self, _key: &ModelKey) -> Pending<'_, ResultOf<PreparedRoute>> {
        let model = Arc::clone(&self.0) as Arc<dyn Model>;
        Box::pin(async move {
            Ok(PreparedRoute {
                effort: Default::default(),
                model,
                resolver: Arc::new(Resolver),
                limits: Limits {
                    window: 20_000,
                    reserve: 1_000,
                    framing: 100,
                },
            })
        })
    }
    fn window_source(&self, key: &ModelKey) -> WindowSource {
        match key.connection.as_str() {
            "box" => WindowSource::Unknown,
            _ => WindowSource::Budget,
        }
    }
    fn default_model(&self) -> ResultOf<Option<ModelKey>> {
        Ok(None)
    }
    fn preferred(&self) -> ResultOf<Vec<ModelKey>> {
        // The first two are preferred but not offered: one model is gone, and
        // the other is offered, but not by that account.
        Ok(vec![
            ModelKey::new("chatgpt", Some("c".to_string()), "twice"),
            ModelKey::new("box", None, "gone"),
            ModelKey::new("box", None, "unlisted"),
        ])
    }
    fn save_default(&self, _key: Option<&ModelKey>) -> ResultOf<()> {
        Ok(())
    }
    fn login(&self, _arguments: Vec<String>) -> Pending<'_, ResultOf<ProviderActionReply>> {
        Box::pin(async { not_here() })
    }
    fn submit_secret(&self, _secret: String) -> Pending<'_, ResultOf<ProviderActionReply>> {
        Box::pin(async { not_here() })
    }
    fn cancel_secret(&self) -> Pending<'_, ResultOf<()>> {
        Box::pin(async { Ok(()) })
    }
    fn logout(&self, _arguments: Vec<String>) -> Pending<'_, ResultOf<String>> {
        Box::pin(async { not_here() })
    }
}

#[tokio::test]
async fn a_model_switch_keeps_the_count_and_takes_the_new_window() {
    let fixture = Fixture::new();
    fixture.model.replies(&[Some((10_000, 500))]);
    let client = Arc::try_unwrap(fixture.client())
        .ok()
        .expect("sole owner")
        .with_provider_actions(Arc::new(Switch(Arc::clone(&fixture.model))));
    within(client.create("s")).await.unwrap();
    turn(&client, "one").await;
    assert_eq!(appearance(&client).context_window, Some(100_000));

    within(SessionPort::provider_model(&client, vec!["small".into()]))
        .await
        .unwrap();
    assert_eq!(appearance(&client).context_window, Some(20_000));
    assert_eq!(context(&client), (Some(10_500), None));
    assert_eq!(
        info_line(&client, "context").await,
        "10.5k of 20k (52%) · counted by metered · Mote's budget, not the model's own window"
    );

    // Nothing says how big this one is, so there is no share of it.
    within(SessionPort::provider_model(
        &client,
        vec!["unlisted".into()],
    ))
    .await
    .unwrap();
    assert_eq!(appearance(&client).context_window, None);
    assert_eq!(context(&client), (Some(10_500), None));
    assert_eq!(
        info_line(&client, "context").await,
        "10.5k · window unknown · counted by metered"
    );
    client.shutdown().await;
}

#[tokio::test]
async fn a_plugin_can_list_the_models_that_model_offers() {
    let model = Arc::new(Metered::default());
    let runner = Runner::open(model.clone(), |_, headless| {
        headless.with_provider_actions(Arc::new(Switch(model)))
    })
    .await;
    let list = "out.models = {} for i, one in ipairs(mote.model.list()) do
        out.models[i] = one.connection .. '/' .. one.model .. (one.current and ' now' or '')
    end";
    runner.run(list).await;
    let before = runner.out().await["models"].clone();
    // The one in use is there although nothing lists it, preferred ones come
    // before the others, and each model is there once.
    assert_eq!(before.as_array().unwrap().len(), 4, "{before}");
    assert!(before[0].as_str().unwrap().ends_with(" now"), "{before}");
    assert_eq!(
        before.as_array().unwrap()[1..],
        ["box/unlisted", "api-key/small", "chatgpt/twice"]
    );

    within(SessionPort::provider_model(
        &*runner.headless,
        vec!["small".into()],
    ))
    .await
    .unwrap();
    runner.run(list).await;
    assert_eq!(
        runner.out().await["models"],
        serde_json::json!(["box/unlisted", "api-key/small now", "chatgpt/twice"])
    );
}
