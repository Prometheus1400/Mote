//! Ignored, offline PTY benchmark for real session resume. The external driver
//! creates isolated fixture files and launches this test executable under a PTY.

use mote::headless::PreparedRoute;
use std::{env, path::PathBuf, sync::Arc};

use mote::contracts::{
    CancelToken, DirectModel, DirectRequest, Limits, Model, ModelAddress, ModelError,
    ModelResolver, Pending, Preview, Reply, Request, ResultOf,
};
use mote::headless::{PersistentConfig, PersistentHeadless};
use mote::terminal::{LoopConfig, run_real_with_startup_lines};

struct ScriptedModel;

impl Model for ScriptedModel {
    fn attempt(
        &self,
        req: Arc<Request>,
        _cancel: CancelToken,
        emit: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        let reply = Reply {
            sources: Vec::new(),
            effort: None,
            replay: None,
            text: "offline scripted response".into(),
            calls: Vec::new(),
            usage: None,
            metadata: None,
        };
        let _ = req;
        emit(Preview::Text(reply.text.clone()));
        Box::pin(async move { Ok(reply) })
    }
}

impl DirectModel for ScriptedModel {
    fn request(&self, req: DirectRequest, cancel: CancelToken) -> Pending<'_, ResultOf<Reply>> {
        let _ = req;
        Box::pin(async move {
            cancel.check()?;
            Ok(Reply {
                sources: Vec::new(),
                effort: None,
                replay: None,
                text: "offline scripted response".into(),
                calls: Vec::new(),
                usage: None,
                metadata: None,
            })
        })
    }
}

struct ScriptedResolver;
impl ModelResolver for ScriptedResolver {
    fn resolve(&self, alias: Option<&str>) -> ResultOf<ModelAddress> {
        Ok(ModelAddress {
            model: alias.unwrap_or("resume-bench").to_owned(),
            connection: "offline".into(),
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "PTY-only: run via experiments/06-session-resume/interactive/run.py"]
async fn interactive_resume_probe() {
    let root = PathBuf::from(env::var_os("MOTE_RESUME_ROOT").expect("MOTE_RESUME_ROOT"));
    let store = env::var("MOTE_RESUME_STORE").expect("MOTE_RESUME_STORE");
    let init_path = root.join("init.lua");
    let init_source = std::fs::read_to_string(&init_path).expect("fixture init.lua");
    match store.as_str() {
        "jsonl" => assert!(init_source.contains("opts={backend='jsonl'}")),
        "sqlite" => assert!(init_source.contains("name='bundled.store',opts={backend='sqlite'}")),
        "sqlite-example" => assert!(init_source.contains("name='interactive-resume-example'")),
        other => panic!("unknown fixture store: {other}"),
    }
    let session = env::var("MOTE_RESUME_SESSION").unwrap_or_else(|_| "bench".into());
    let mode = env::var("MOTE_RESUME_MODE").unwrap_or_else(|_| "resume".into());
    let work = root.join("work");
    let store_root = root.join("store");
    let init = Some(init_path);
    assert!(
        work.is_dir() && store_root.is_dir(),
        "fixture paths missing"
    );
    assert!(
        root.join("ready").is_file(),
        "fixture was not fully prepared"
    );

    let client = Arc::new(PersistentHeadless::new(PersistentConfig {
        init,
        home: Some(root.join("home")),
        store_root,
        directory: work,
        route: Some(PreparedRoute {
            model: Arc::new(ScriptedModel),
            resolver: Arc::new(ScriptedResolver),
            limits: Limits {
                window: 100_000,
                reserve: 1_000,
                framing: 100,
            },
        }),
        model_alias: None,
        observe: Arc::new(|_, _| {}),
    }));
    match mode.as_str() {
        "fresh" => {
            client
                .create(&session)
                .await
                .expect("create fresh fixture session");
        }
        "resume" => {
            client
                .resume(&session)
                .await
                .expect("resume fixture session");
        }
        other => panic!("unknown fixture mode: {other}"),
    }
    run_real_with_startup_lines(client.clone(), LoopConfig::default(), Vec::new())
        .await
        .expect("interactive terminal returned an error");
    client.shutdown().await;
}
