use std::path::Path;
use std::process::{Command, Stdio};

use tempfile::TempDir;

#[path = "support/fixture_provider.rs"]
mod fixture_provider;
use fixture_provider::{FixtureProvider, SELECT};

fn run_mote(root: &TempDir, extra_args: &[&str]) -> std::process::Output {
    let work = root.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    let sessions = root.path().join("sessions");
    let mut args = vec![
        "--headless",
        "--store",
        sessions.to_str().unwrap(),
        "--dir",
        work.to_str().unwrap(),
    ];
    args.extend_from_slice(extra_args);
    Command::new(env!("CARGO_BIN_EXE_mote"))
        .args(args)
        .env("XDG_CONFIG_HOME", root.path().join("config-home"))
        .env("XDG_DATA_HOME", root.path().join("data-home"))
        .env("XDG_CACHE_HOME", root.path().join("cache-home"))
        .env("HOME", root.path().join("home"))
        .env_remove("OPENAI_API_KEY")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("OPENCODE_GO_API_KEY")
        .stdin(Stdio::null())
        .output()
        .expect("run mote")
}

#[test]
fn actual_launch_loads_default_config_init_quietly_when_missing_and_loudly_when_broken() {
    let root = TempDir::new().unwrap();
    let missing = run_mote(&root, &[]);
    assert!(
        missing.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&missing.stderr)
    );
    assert!(!String::from_utf8_lossy(&missing.stderr).contains("init.lua"));

    let config = root.path().join("config-home/mote");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("init.lua"), "error(\"default-init-marker\")").unwrap();
    let loaded = run_mote(&root, &[]);
    let stderr = String::from_utf8_lossy(&loaded.stderr);
    assert!(
        loaded.status.success(),
        "init diagnostics do not abort launch; stderr: {stderr}"
    );
    assert!(
        stderr.contains("default-init-marker") && stderr.contains("init.lua"),
        "stderr: {stderr}"
    );
}

#[test]
fn explicit_init_overrides_existing_default_config_init() {
    let root = TempDir::new().unwrap();
    let config = root.path().join("config-home/mote");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("init.lua"), "error(\"default-init-marker\")").unwrap();
    let explicit = root.path().join("explicit.lua");
    std::fs::write(&explicit, "error(\"explicit-init-marker\")").unwrap();

    let output = run_mote(&root, &["--init", explicit.to_str().unwrap()]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    assert!(
        stderr.contains("explicit-init-marker") && stderr.contains("explicit.lua"),
        "stderr: {stderr}"
    );
    assert!(
        !stderr.contains("default-init-marker"),
        "explicit init must win: {stderr}"
    );
}

#[test]
fn launch_writes_only_session_store_and_leaves_xdg_data_private() {
    let root = TempDir::new().unwrap();
    let provider = FixtureProvider::start();
    provider.connect(&root.path().join("config-home"));
    provider.reply("answer");
    let output = run_mote(&root, &[&["--prompt", "hello"][..], &SELECT].concat());
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    provider.check_exhausted();
    let data = root.path().join("data-home/mote");
    assert!(data.is_dir());
    assert!(root.path().join("sessions").exists());
    assert!(!root.path().join("config-home/mote/settings.json").exists());
    assert!(
        !root
            .path()
            .join("cache-home/mote/models-cache.json")
            .exists()
    );
    assert!(
        !Path::new(&data).join("settings.json").exists(),
        "config must not live under data"
    );
}
