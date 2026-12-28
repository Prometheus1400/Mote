//! The version that `mote --version` prints, and linker settings needed for
//! Lua 5.4 native modules.
//!
//! The vendored Lua interpreter is linked statically into the `mote`
//! executable. Native modules loaded with `require` resolve the Lua C API
//! from the host process, so the executable must export those symbols.

use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rustc-env=MOTE_VERSION={}", version());

    match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("macos") => {
            println!("cargo:rustc-link-arg-bins=-Wl,-export_dynamic");
        }
        Ok("linux" | "android" | "freebsd" | "netbsd" | "openbsd" | "dragonfly") => {
            println!("cargo:rustc-link-arg-bins=-Wl,--export-dynamic");
        }
        _ => {}
    }
}

/// The version, with the commit in a release build from a clone. A debug build
/// leaves the commit out, or each commit would build Mote again.
fn version() -> String {
    let version = std::env::var("CARGO_PKG_VERSION").unwrap();
    if std::env::var("PROFILE").as_deref() != Ok("release") {
        return version;
    }
    // Changes with every commit, checkout and reset.
    if let Some(log) = git(&["rev-parse", "--git-path", "logs/HEAD"]) {
        println!("cargo:rerun-if-changed={log}");
    }
    match git(&["rev-parse", "--short=7", "HEAD"]) {
        Some(commit) => format!("{version} ({commit})"),
        None => version,
    }
}

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    (output.status.success() && !text.trim().is_empty()).then(|| text.trim().to_string())
}
