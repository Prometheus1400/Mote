use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};

use tempfile::TempDir;

use crate::fixture_provider;
use fixture_provider::{FixtureProvider, SELECT};

fn run_mote(root: &TempDir, extra_args: &[&str]) -> std::process::Output {
    let work = root.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    Command::new(env!("CARGO_BIN_EXE_mote"))
        .current_dir(root.path())
        .args(["--headless", "--dir", "work"])
        .args(extra_args)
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
fn launch_saves_sessions_under_private_xdg_data() {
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
    assert_eq!(
        std::fs::metadata(&data).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert!(data.join("sessions/sessions.sqlite3").is_file());
    assert!(!root.path().join("work/.mote").exists());
    assert!(!root.path().join(".mote").exists());
    assert!(!root.path().join("config-home/mote/settings.json").exists());
    assert!(
        !root
            .path()
            .join("cache-home/mote/models-cache.json")
            .exists()
    );
    assert!(
        !data.join("settings.json").exists(),
        "config must not live under data"
    );
}

#[test]
fn a_relative_store_override_is_relative_to_the_launch_directory() {
    let root = TempDir::new().unwrap();
    let output = run_mote(&root, &["--store", "other sessions", "--new", "s1"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        root.path()
            .join("other sessions/sessions.sqlite3")
            .is_file()
    );
    assert!(!root.path().join("work/other sessions").exists());
    assert!(!root.path().join("data-home/mote/sessions").exists());
}

#[test]
fn help_and_model_listing_do_not_open_a_store() {
    let root = TempDir::new().unwrap();
    for flag in ["-h", "--help", "--list-models"] {
        let output = run_mote(&root, &[flag, "--dir", "unused"]);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        if flag != "--list-models" {
            assert!(output.stderr.is_empty(), "{:?}", output.stderr);
            let help = String::from_utf8_lossy(&output.stdout);
            assert!(help.contains("Usage: mote [OPTIONS]"), "{help}");
            assert!(help.contains("$XDG_DATA_HOME/mote/sessions"), "{help}");
        }
        assert!(!root.path().join("data-home/mote/sessions").exists());
        assert!(!root.path().join("unused").exists());
    }
}

#[test]
fn plugins_know_the_home_folder_and_can_be_given_another() {
    let root = TempDir::new().unwrap();
    let init = root.path().join("home.lua");
    std::fs::write(&init, "error('home is ' .. tostring(mote.env.home()))").unwrap();
    let init = init.to_str().unwrap();
    let other = root.path().join("other");
    for (args, home) in [
        (vec!["--init", init], root.path().join("home")),
        (
            vec!["--init", init, "--home", other.to_str().unwrap()],
            other.clone(),
        ),
    ] {
        let output = run_mote(&root, &args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains(&format!("home is {}", home.display())),
            "{stderr}"
        );
    }
}
