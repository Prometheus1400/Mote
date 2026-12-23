//! Proves the production Mote binary loads a Lua 5.4 C module.

use std::path::PathBuf;
use std::process::{Command, Stdio};

use tempfile::TempDir;

const MARKER: &str = "mote-native-lua54";

fn compile_native_module(dir: &std::path::Path) -> PathBuf {
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("native")
        .join("mote_native.c");
    let output = dir.join("mote_native.so");

    let mut cc = Command::new("cc");
    cc.arg("-fPIC");
    if cfg!(target_os = "macos") {
        cc.arg("-bundle").arg("-undefined").arg("dynamic_lookup");
    } else {
        cc.arg("-shared");
    }
    let status = cc
        .arg("-o")
        .arg(&output)
        .arg(&source)
        .status()
        .expect("invoke C compiler");
    assert!(status.success(), "compiling {}", source.display());
    output
}

fn lua_quote(text: &str) -> String {
    let mut quoted = String::from("\"");
    for ch in text.chars() {
        match ch {
            '\\' | '"' => {
                quoted.push('\\');
                quoted.push(ch);
            }
            '\n' => quoted.push_str("\\n"),
            _ => quoted.push(ch),
        }
    }
    quoted.push('"');
    quoted
}

#[test]
fn production_binary_loads_lua54_native_module_through_package_cpath() {
    if !cfg!(any(target_os = "macos", target_os = "linux")) {
        panic!("native module probe currently supports macOS and Linux");
    }

    let root = TempDir::new().unwrap();
    let module_dir = root.path().join("modules");
    std::fs::create_dir_all(&module_dir).unwrap();
    compile_native_module(&module_dir);

    let init = root.path().join("init.lua");
    let cpath = format!("{}/?.so", module_dir.display());
    let init_source = format!(
        "package.cpath = {} .. \";\" .. package.cpath\n\
         local native = require(\"mote_native\")\n\
         print(\"MOTE_NATIVE_PROBE \" .. native.marker .. \" \" .. tostring(native.version))\n",
        lua_quote(&cpath)
    );
    std::fs::write(&init, init_source).unwrap();

    let work = root.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    let sessions = root.path().join("sessions");

    let output = Command::new(env!("CARGO_BIN_EXE_mote"))
        .args([
            "--headless",
            "--prompt",
            "hello",
            "--store",
            sessions.to_str().unwrap(),
            "--dir",
            work.to_str().unwrap(),
            "--init",
            init.to_str().unwrap(),
        ])
        .env_clear()
        .env("HOME", root.path().join("home"))
        .env("XDG_CONFIG_HOME", root.path().join("config-home"))
        .env("XDG_DATA_HOME", root.path().join("data-home"))
        .env("XDG_CACHE_HOME", root.path().join("cache-home"))
        .stdin(Stdio::null())
        .output()
        .expect("run mote");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "mote failed\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    let expected = format!("MOTE_NATIVE_PROBE {MARKER} 504");
    assert!(
        stdout.lines().any(|line| line == expected),
        "missing {expected:?}\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        !stderr.contains("init.lua failed") && !stderr.contains("module 'mote_native'"),
        "native module did not load cleanly\nstderr:\n{stderr}"
    );
}
