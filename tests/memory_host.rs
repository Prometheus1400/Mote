//! A1 host-capability probes for memory policy integration; scripted model only.

use mote::headless::PreparedRoute;
use mote::{
    contracts::{
        CancelToken, Limits, Model, ModelAddress, ModelError, ModelResolver, Pending, Reply,
        Request, ResultOf,
    },
    headless::{PersistentConfig, PersistentHeadless},
};
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tempfile::TempDir;

struct Script {
    replies: Mutex<VecDeque<Reply>>,
    requests: Mutex<Vec<Request>>,
}

impl Model for Script {
    fn attempt(
        &self,
        request: Arc<Request>,
        _: CancelToken,
        _: Arc<dyn Fn(mote::contracts::Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        self.requests.lock().unwrap().push((*request).clone());
        let reply = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected model attempt");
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

struct Fixture {
    _temp: TempDir,
    work: PathBuf,
    store: PathBuf,
    home: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let work = temp.path().join("work");
        let store = temp.path().join("store");
        let home = temp.path().join("home");
        for path in [&work, &store, &home] {
            std::fs::create_dir_all(path).unwrap();
        }
        Self {
            _temp: temp,
            work,
            store,
            home,
        }
    }
}

#[tokio::test]
async fn replacement_manager_sees_limits_clock_and_real_json_tier_roundtrip() {
    let fx = Fixture::new();
    let plugin_dir = fx.work.join("plugins");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    let policy_source = include_str!("../plugins/memory/policy.lua");
    assert!(
        !policy_source.contains("]=]"),
        "policy source conflicts with Lua test delimiter"
    );
    let manager_source = r#"local policy = assert(load([==[
__POLICY_SOURCE__
]==]))()
return { setup = function()
    mote.register_context({
        select = function(ctx)
            assert(type(os.time()) == "number", "safe Lua os.time unavailable")
            local limits = assert(ctx.model and ctx.model.limits, "model limits unavailable")
            local restored = mote.json.decode(mote.json.encode({
                base = 100000, revision = 0, by_tier = { [2] = 130000 },
            }))
            assert(type(restored.by_tier["2"]) == "number", "mote.json did not stringify sparse numeric tier key")
            local observed = policy.observe(restored, { id = 1, kind = "activity", now_ms = 1000000 })
            assert(observed.by_tier[2] == 130000 and observed.by_tier["2"] == nil,
                "policy.observe did not normalize persisted T2 key")
            local decision = policy.decide(observed, {
                session_id = "s1", step = 1, through = ctx.through, turn = ctx.through, route = "scripted",
                now_ms = 1000000, tools_ready = true, compacting = false, overflow = false, fits = true,
                meter = { used = 130000, estimate = 130000, source = "usage", window = 200000,
                    judging = 180000, allowance = 178000, fallback = false },
                candidates = {
                    spans = { { first = 10, last = 19, tier = 2, tokens = 75000, chars = 5000, ids = {} } },
                    protected = {}, pending = { 0, 75000, 0 }, counts = { 0, 1, 0 },
                },
            })
            assert(decision.action == "hold" and decision.reason == "cadence",
                "persisted T2 stamp did not enforce cadence")
            return {
                { kind = "new", message = { kind = "instruction", text = string.format(
                    "host-limits=%d/%d/%d; clock=%d; t2-cadence-preserved", limits.window, limits.reserve,
                    limits.framing, os.time()) } },
                { kind = "history", first = 1, last = ctx.through },
            }
        end,
    })
end }"#
    .replace("__POLICY_SOURCE__", policy_source);
    std::fs::write(plugin_dir.join("manager.lua"), manager_source).unwrap();
    let init = fx.work.join("init.lua");
    std::fs::write(
        &init,
        "return {{name='./plugins/manager.lua'}, {name='bundled.store',opts={backend='jsonl'}}}",
    )
    .unwrap();

    let script = Arc::new(Script {
        replies: Mutex::new(VecDeque::from([Reply {
            sources: Vec::new(),
            effort: None,
            replay: None,
            usage: None,
            metadata: None,
            text: "ready".into(),
            calls: vec![],
        }])),
        requests: Mutex::new(Vec::new()),
    });
    let headless = PersistentHeadless::new(PersistentConfig {
        init: Some(init),
        home: Some(fx.home.clone()),
        store_root: fx.store.clone(),
        directory: fx.work.clone(),
        route: Some(PreparedRoute {
            model: script.clone() as Arc<dyn Model>,
            resolver: Arc::new(Resolver),
            limits: Limits {
                window: 100_000,
                reserve: 8_000,
                framing: 300,
            },
        }),
        model_alias: None,
        observe: Arc::new(|_, _| {}),
    });
    headless.create("s1").await.unwrap();
    headless.turn("inspect host context".into()).await.unwrap();

    let requests = script.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    let input = format!("{:?}", requests[0].input);
    assert!(
        input.contains("host-limits=100000/8000/300"),
        "manager context lacks actual limits: {input}"
    );
    assert!(
        input.contains("clock="),
        "manager context lacks Lua os.time result: {input}"
    );
    assert!(
        input.contains("t2-cadence-preserved"),
        "request omitted passing real-JSON T2 cadence check: {input}"
    );
    drop(requests);
    headless.shutdown().await;
}
