//! `mote.activity` and the turn events it is built on, through a real session
//! with a scripted model.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mote::contracts::{
    Call, CancelToken, Limits, Model, ModelAddress, ModelError, ModelResolver, Pending, Preview,
    Reply, Request, ResultOf, Stop, Usage,
};
use mote::extensions::host::Loaded;
use mote::headless::{PersistentConfig, PersistentHeadless, PreparedRoute};
use mote::retry::RetryPolicy;
use mote::terminal::SessionPort;
use mote::terminal::frontend::views::parse_ui_lines;
use serde_json::{Value, json};
use tokio::sync::Notify;

#[path = "support/jsonl.rs"]
mod jsonl;

type Attempt = (Option<Arc<Notify>>, Result<Reply, ModelError>);

struct Script(Mutex<VecDeque<Attempt>>);

impl Model for Script {
    fn attempt(
        &self,
        _req: Arc<Request>,
        _cancel: CancelToken,
        _emit: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        let (gate, reply) = self
            .0
            .lock()
            .unwrap()
            .pop_front()
            .expect("a scripted reply");
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.notified().await;
            }
            reply
        })
    }
}

struct Resolver;

impl ModelResolver for Resolver {
    fn resolve(&self, _alias: Option<&str>) -> ResultOf<ModelAddress> {
        Ok(ModelAddress {
            model: "scripted".into(),
            connection: "scripted".into(),
        })
    }
}

fn reply(text: &str, calls: Vec<Call>, tokens: Option<(u64, u64, u64)>) -> Reply {
    Reply {
        sources: Vec::new(),
        text: text.into(),
        effort: None,
        replay: None,
        calls,
        usage: tokens.map(|(input, cached, output)| Usage {
            input_tokens: Some(input),
            cached_tokens: Some(cached),
            output_tokens: Some(output),
            ..Usage::default()
        }),
        metadata: None,
    }
}

/// Records every event in order, for the test to read.
const PROBE: &str = r#"return { setup = function()
    local seen = mote.json.array()
    for _, name in ipairs({ "turn_started", "reply_accepted", "step_retrying", "turn_ended", "activity.changed" }) do
        mote.on(name, function(payload) seen[#seen + 1] = { name = name, payload = payload } end)
    end
    mote.ui.register_view({ id = "probe", area = "above-composer", render = function()
        local turn = mote.extensions.get("mote.activity", "get")()
        return { text = mote.json.encode({ seen = seen, turn = turn }) }
    end })
    mote.extensions.export("activity_label", function()
        local turn = mote.extensions.get("mote.activity", "get")()
        return turn and turn.call and turn.call.argument == "label.txt" and "waiting" or nil
    end)
end }"#;

struct Session {
    _root: tempfile::TempDir,
    headless: Arc<PersistentHeadless>,
}

impl Session {
    async fn open(opts: &str, script: Vec<Attempt>) -> Session {
        let root = tempfile::tempdir().unwrap();
        let path = |name: &str| -> PathBuf { root.path().join(name) };
        for dir in ["work", "store", "home"] {
            std::fs::create_dir_all(path(dir)).unwrap();
        }
        std::fs::write(path("work/a.txt"), "body\n").unwrap();
        std::fs::write(path("probe.lua"), PROBE).unwrap();
        std::fs::write(
            path("user.lua"),
            format!(
                "return {{ {{ dir = {:?}, plugins = {{ {{ 'mote.activity', opts = {opts} }} }} }}, './probe.lua' }}",
                env!("CARGO_MANIFEST_DIR")
            ),
        )
        .unwrap();
        let headless = Arc::new(PersistentHeadless::new(PersistentConfig {
            init: Some(jsonl::init(&path("store"), Some(path("user.lua")))),
            home: Some(path("home")),
            store_root: path("store"),
            directory: path("work"),
            route: Some(PreparedRoute {
                model: Arc::new(Script(Mutex::new(script.into()))),
                resolver: Arc::new(Resolver),
                limits: Limits {
                    window: 100_000,
                    reserve: 1_000,
                    framing: 100,
                },
            }),
            model_alias: None,
            observe: Arc::new(|_, _| {}),
        }));
        headless.create("s1").await.unwrap();
        let session = Session {
            _root: root,
            headless,
        };
        let problems = session.host().live_diagnostics();
        assert!(problems.is_empty(), "{problems:?}");
        session
    }

    fn host(&self) -> Arc<Loaded> {
        self.headless.ui_host().unwrap()
    }

    async fn row(&self, now_ms: u64, width: usize) -> String {
        self.row_with(json!({}), now_ms, width).await
    }

    /// The row while Mote says this about the turn.
    async fn row_with(&self, turn: Value, now_ms: u64, width: usize) -> String {
        let arg = json!({ "width": width, "now_ms": now_ms, "data": { "turn": turn } });
        let view = self
            .host()
            .refresh_view("mote.activity", "activity", vec![arg], None)
            .await
            .unwrap();
        let lines = parse_ui_lines(&view.tree).unwrap();
        let (row, above) = lines.split_last().unwrap();
        let text = row.plain_text();
        assert!(above.iter().all(|line| line.plain_text().is_empty()));
        // The same place during and after a turn, so the composer stays put.
        assert_eq!(above.len(), usize::from(!text.is_empty()), "{text}");
        assert!(text.is_empty() || text.starts_with(' '), "{text}");
        assert!(text.chars().count() <= width, "{text}");
        text.trim_start().to_string()
    }

    async fn probe(&self) -> Value {
        let host = self.host();
        let owner = host
            .owners()
            .iter()
            .find(|owner| owner.ends_with("probe.lua"))
            .unwrap()
            .clone();
        let view = host
            .refresh_view(&owner, "probe", vec![json!({})], None)
            .await
            .unwrap();
        serde_json::from_str(view.tree["text"].as_str().unwrap()).unwrap()
    }

    /// Events reach Lua after the session has moved on, so wait for them.
    async fn until(&self, ready: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..500 {
            let probe = self.probe().await;
            if ready(&probe) {
                return probe;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("never ready: {}", self.probe().await);
    }
}

fn events<'a>(probe: &'a Value, name: &str) -> Vec<&'a Value> {
    probe["seen"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| event["name"] == name)
        .map(|event| &event["payload"])
        .collect()
}

#[tokio::test]
async fn a_turn_is_shown_while_it_runs_and_summed_up_after() {
    let gate = Arc::new(Notify::new());
    let read = Call {
        id: "c1".into(),
        name: "read".into(),
        args: json!({ "path": "a.txt" }).to_string(),
    };
    let session = Session::open(
        "{}",
        vec![
            (None, Ok(reply("", vec![read], Some((10_000, 5_000, 200))))),
            (
                Some(Arc::clone(&gate)),
                Ok(reply("done", vec![], Some((12_000, 11_500, 1_060)))),
            ),
        ],
    )
    .await;
    assert_eq!(session.row(0, 80).await, "");

    let headless = Arc::clone(&session.headless);
    let turn = tokio::spawn(async move { headless.turn("go".into()).await });
    session
        .until(|probe| probe["turn"]["step"] == 1 && probe["turn"]["text"]["tools"].is_null())
        .await;
    assert_eq!(session.row(1_000, 80).await, "⠋ working · 0s · 200 out");
    assert_eq!(
        session.row(63_300, 80).await,
        "⠸ working · 1m 02s · 200 out"
    );

    gate.notify_one();
    turn.await.unwrap().unwrap();
    let probe = session
        .until(|probe| probe["turn"]["status"] == "completed")
        .await;
    let elapsed = probe["turn"]["text"]["elapsed"].as_str().unwrap();
    let full = format!("22K in · 1.3K out · cache 75% · {elapsed}");
    assert_eq!(session.row(70_000, 80).await, full);
    assert_eq!(session.row(260_000, 80).await, format!("{full} · 3m ago"));
    let narrow = session.row(260_000, 15).await;
    assert_eq!(narrow, format!("{elapsed} · 3m ago"));

    assert_eq!(events(&probe, "turn_started")[0]["text"], "go");
    let replies = events(&probe, "reply_accepted");
    assert_eq!(replies.len(), 2);
    assert_eq!(
        replies[0]["calls"],
        json!([{ "id": "c1", "name": "read", "argument": "a.txt" }])
    );
    assert_eq!(replies[1]["usage"]["input_tokens"], 12_000);
    assert_eq!(replies[1]["turn_usage"]["input_tokens"], 22_000);
    let ended = events(&probe, "turn_ended");
    assert_eq!(ended.len(), 1);
    assert_eq!(
        (&ended[0]["steps"], &ended[0]["tools"]),
        (&json!(2), &json!(1))
    );
    let named: Vec<_> = events(&probe, "activity.changed")
        .iter()
        .filter_map(|turn| turn["text"]["tools"].as_str())
        .collect();
    assert_eq!(named, ["read"], "the running tool was announced");
}

/// With `working.call` the row says what runs, for how long and what waits,
/// and keeps the last call until the next reply.
#[tokio::test]
async fn the_running_call_is_shown_with_its_own_time() {
    let gates: [Arc<Notify>; 2] = Default::default();
    let call = |id: &str, name: &str, args: Value| Call {
        id: id.into(),
        name: name.into(),
        args: args.to_string(),
    };
    let wait = "until [ -e go ]; do sleep 0.01; done; exit 3";
    let session = Session::open(
        "{ working = { call = { icons = { shell = '$', read = 'R' } } } }",
        vec![
            (
                None,
                Ok(reply(
                    "",
                    vec![
                        call("c1", "shell", json!({ "command": wait })),
                        call("c2", "read", json!({ "path": "missing.txt" })),
                    ],
                    None,
                )),
            ),
            (
                Some(Arc::clone(&gates[0])),
                Ok(reply(
                    "",
                    vec![call("c3", "read", json!({ "path": "label.txt" }))],
                    None,
                )),
            ),
            (Some(Arc::clone(&gates[1])), Ok(reply("done", vec![], None))),
        ],
    )
    .await;
    let headless = Arc::clone(&session.headless);
    let turn = tokio::spawn(async move { headless.turn("go".into()).await });
    let probe = session
        .until(|probe| probe["turn"]["call"]["id"] == "c1")
        .await;
    assert_eq!(probe["turn"]["call"]["status"], "running");
    assert_eq!(
        session.row(1_000, 80).await,
        format!("⠋ 0s · $ {wait} · +1")
    );
    assert_eq!(
        session.row(5_000, 80).await,
        format!("⠋ 4s · $ {wait} · 4s · +1")
    );
    assert_eq!(
        session.row(5_000, 32).await,
        "⠋ 4s · $ until [ -e … · 4s · +1",
        "the command is what gets cut"
    );

    std::fs::write(session._root.path().join("work/go"), "").unwrap();
    session
        .until(|probe| probe["turn"]["call"]["status"] == "failed")
        .await;
    assert_eq!(session.row(6_000, 80).await, "⠋ 5s · R missing.txt");
    // Its time stands still once it is done.
    assert_eq!(session.row(9_000, 80).await, "⠋ 8s · R missing.txt");

    // What another plugin says comes before the call.
    gates[0].notify_one();
    session
        .until(|probe| probe["turn"]["call"]["id"] == "c3")
        .await;
    assert_eq!(session.row(9_000, 80).await, "⠋ waiting · 8s");

    gates[1].notify_one();
    turn.await.unwrap().unwrap();
    let probe = session
        .until(|probe| probe["turn"]["status"] == "completed")
        .await;
    assert!(probe["turn"]["call"].is_null(), "{probe}");
}

#[tokio::test]
async fn failures_and_the_users_own_drawing() {
    let session = Session::open(
        r#"{ separator = " | ", working = false, summary = {
            parts = { "status", "elapsed" },
            render = function(turn, ctx, default)
                return { spans = { { text = "[" .. turn.status .. "] " }, default.spans[1] } }
            end,
        } }"#,
        vec![(None, Err(ModelError::from(Stop::AuthDenied)))],
    )
    .await;
    assert!(session.headless.turn("go".into()).await.is_err());
    let probe = session
        .until(|probe| probe["turn"]["status"] == "failed")
        .await;
    assert!(probe["turn"]["error"].is_string());
    assert!(probe["turn"]["usage"]["input_tokens"].is_null());
    let row = session.row(0, 80).await;
    assert!(row.starts_with("[failed] failed | "), "{row}");
}

#[tokio::test]
async fn a_wait_before_another_request_says_why_and_counts_down() {
    let busy = ModelError::new(Stop::Transient)
        .with_http_status(429)
        .with_provider("openai");
    let opts = "{ working = { parts = { 'retry', 'elapsed' } } }";
    let session = Session::open(opts, vec![(None, Err(busy))]).await;
    session.headless.set_retry_policy(RetryPolicy {
        base: Duration::from_secs(20),
        jitter: 0.0,
        ..RetryPolicy::DEFAULT
    });
    let headless = Arc::clone(&session.headless);
    let turn = tokio::spawn(async move { headless.turn("go".into()).await });
    let probe = session
        .until(|probe| !probe["turn"]["retry"].is_null())
        .await;
    assert_eq!(
        *events(&probe, "step_retrying")[0],
        json!({ "turn": 1, "step": 1, "attempt": 2, "reason": "openai rate limited",
            "max_attempts": 5, "delay_ms": 20_000 })
    );
    let row = |left: u64, elapsed: u64| {
        format!(
            "⠋ working · openai rate limited · retrying in {left}s · attempt 2 of 5 · {elapsed}s"
        )
    };
    // The countdown is Mote's own, and gone from the data once it is over.
    let waiting = json!({ "retry": { "reason": "openai rate limited", "attempt": 2,
        "max_attempts": 5, "due_ms": 21_000 } });
    let shown = session.row_with(waiting.clone(), 1_000, 90).await;
    assert_eq!(shown, row(20, 0));
    let shown = session.row_with(waiting, 16_000, 90).await;
    assert_eq!(shown, row(5, 15));
    assert_eq!(session.row(21_000, 90).await, "⠋ working · 20s");
    session.headless.interrupt(1).await.unwrap();
    let _ = turn.await.unwrap();
}
