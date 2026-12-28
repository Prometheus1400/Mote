//! A session with a plugin that runs whatever Lua a test hands it, so checks of
//! the plugin API depend on no first-party plugin.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use mote::contracts::{InvokeOutcome, Limits, Model, ModelAddress, ModelResolver, ResultOf};
use mote::extensions::host::Loaded;
use mote::headless::{PersistentConfig, PersistentHeadless, PreparedRoute};
use serde_json::{Value, json};

#[path = "jsonl.rs"]
mod jsonl;

struct Resolver;

impl ModelResolver for Resolver {
    fn resolve(&self, _alias: Option<&str>) -> ResultOf<ModelAddress> {
        Ok(ModelAddress {
            model: "scripted".into(),
            connection: "scripted".into(),
        })
    }
}

/// `/run <lua>` runs code whose `out` table the `out` view shows.
const PLUGIN: &str = r#"return { setup = function()
    local out = {}
    local setup_errors = {
        process = select(2, pcall(mote.process.spawn, { command = "true" })),
        session = select(2, pcall(mote.session.start, {})),
    }
    mote.commands.register("run", function(ctx)
        local env = setmetatable({ out = out, mote = mote, setup_errors = setup_errors }, { __index = _G })
        assert(load(ctx.arguments[1], "test", "t", env))()
    end)
    mote.ui.register_view({ id = "out", area = "above-composer", render = function()
        return { text = mote.json.encode(out) }
    end })
end }"#;

pub struct Runner {
    pub root: tempfile::TempDir,
    pub headless: Arc<PersistentHeadless>,
}

impl Runner {
    /// Open session `s1` in the folder `work`. `finish` adds what the test
    /// needs before that.
    pub async fn open(
        model: Arc<dyn Model>,
        finish: impl FnOnce(&std::path::Path, PersistentHeadless) -> PersistentHeadless,
    ) -> Runner {
        let root = tempfile::tempdir().unwrap();
        let path = |name: &str| -> PathBuf { root.path().join(name) };
        for dir in ["work/sub", "store", "home"] {
            std::fs::create_dir_all(path(dir)).unwrap();
        }
        std::fs::write(path("runner.lua"), PLUGIN).unwrap();
        std::fs::write(path("user.lua"), "return { './runner.lua' }").unwrap();
        let headless = PersistentHeadless::new(PersistentConfig {
            init: Some(jsonl::init(&path("store"), Some(path("user.lua")))),
            home: Some(path("home")),
            store_root: path("store"),
            directory: path("work"),
            route: Some(PreparedRoute {
                model,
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
        let headless = Arc::new(finish(root.path(), headless));
        headless.create("s1").await.unwrap();
        Runner { root, headless }
    }

    pub fn host(&self) -> Arc<Loaded> {
        self.headless.ui_host().unwrap()
    }

    pub async fn run(&self, code: &str) {
        let outcome = self
            .headless
            .invoke_command("run", vec![code.to_string()])
            .await;
        assert_eq!(outcome, Ok(InvokeOutcome::Handled), "{code}");
    }

    pub async fn out(&self) -> Value {
        let host = self.host();
        let owners = host.owners();
        let owner = owners.iter().find(|owner| owner.ends_with("runner.lua"));
        let view = host
            .refresh_view(owner.unwrap(), "out", vec![json!({})], None)
            .await
            .unwrap();
        serde_json::from_str(view.tree["text"].as_str().unwrap()).unwrap()
    }

    pub async fn until(&self, ready: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..800 {
            let out = self.out().await;
            if ready(&out) {
                return out;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("never ready: {}", self.out().await);
    }
}

/// Whether a process still runs.
pub fn alive(pid: &Value) -> bool {
    let pid = pid.to_string();
    let state = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid])
        .output()
        .unwrap();
    let state = String::from_utf8_lossy(&state.stdout).trim().to_string();
    !state.is_empty() && !state.starts_with('Z')
}
