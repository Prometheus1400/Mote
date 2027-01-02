//! `/plugins` installs what `init.lua` names from git.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use mote::contracts::{InvokeOutcome, Limits};
use mote::headless::{PersistentConfig, PersistentHeadless, PreparedRoute};
use mote::plugins::PluginPaths;

use crate::jsonl;
use crate::scripted::{QueueModel, Resolver};

fn git(repo: &Path, args: &[&str]) {
    let output = std::process::Command::new("git")
        .args(["-c", "user.name=T", "-c", "user.email=t@example.invalid"])
        .args(["-c", "commit.gpgsign=false", "-C"])
        .arg(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

/// `/plugins` in a session installs from git, says to reload, and the plugin
/// works after `/reload`.
#[tokio::test]
async fn plugins_command_installs_and_reload_enables_the_plugin() {
    let root = tempfile::tempdir().unwrap();
    let path = |name: &str| root.path().join(name);
    for dir in ["work", "store", "home"] {
        std::fs::create_dir_all(path(dir)).unwrap();
    }
    // Mote names the checkout after the URL's path and takes only plain
    // characters there, which the temporary directory need not have.
    let hosted = tempfile::tempdir_in("/tmp").unwrap();
    let remote = hosted.path().join("remote");
    std::fs::create_dir(&remote).unwrap();
    git(&remote, &["init", "-q", "-b", "main"]);
    std::fs::write(
        remote.join("init.lua"),
        "return { setup = function(opts) mote.commands.register('greet', function() mote.ui.notify(opts.text()) end) end }",
    )
    .unwrap();
    git(&remote, &["add", "."]);
    git(&remote, &["commit", "-qm", "one"]);
    std::fs::write(
        path("user.lua"),
        format!(
            "return {{ {{ url = 'file://{}', opts = {{ text = function() return 'hello' end }} }} }}",
            remote.display()
        ),
    )
    .unwrap();

    let model = QueueModel::new();
    let headless = PersistentHeadless::new(PersistentConfig {
        init: Some(jsonl::init(&path("store"), Some(path("user.lua")))),
        home: Some(path("home")),
        store_root: path("store"),
        directory: path("work"),
        route: Some(PreparedRoute {
            effort: Default::default(),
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
    })
    .with_settings_root(path("settings"))
    .with_plugin_paths(PluginPaths {
        checkouts: path("checkouts"),
        lockfile: path("plugins.lock.json"),
    });
    headless.create("s1").await.unwrap();

    let invoke = async |name: &str, args: &[&str]| {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let work = headless.invoke_command(name, args);
        let outcome = tokio::time::timeout(Duration::from_secs(20), work)
            .await
            .expect("timed out");
        let host = headless.ui_host().unwrap();
        let texts: Vec<String> = host.take_notices().into_iter().map(|n| n.text).collect();
        (outcome, texts.join("\n"))
    };

    let (_, listed) = invoke("plugins", &[]).await;
    assert!(listed.contains("not installed"), "{listed}");
    assert!(invoke("plugins", &["bogus"]).await.0.is_err());
    let (outcome, installed) = invoke("plugins", &["install"]).await;
    assert_eq!(outcome.unwrap(), InvokeOutcome::Handled);
    assert!(installed.contains("  installed "), "{installed}");
    assert!(installed.contains("/reload"), "{installed}");
    assert_eq!(
        invoke("greet", &[]).await.0.unwrap(),
        InvokeOutcome::Unavailable
    );
    invoke("reload", &[]).await.0.unwrap();
    assert_eq!(invoke("greet", &[]).await.1, "hello");
}
