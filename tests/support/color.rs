//! Tests that check colour output. crossterm reads `NO_COLOR` once per process
//! and then drops every colour, so a test that injects its colour capability
//! runs in a child process without `NO_COLOR` when the parent has it set.

use std::process::Command;

/// Whether the test named `test` in `module` (its `module_path!()`) runs in
/// this process. When `NO_COLOR` is set, it runs alone in a child without it,
/// which must pass, and this returns false. The parent's environment is never
/// changed.
pub fn runs_with_color(module: &str, test: &str) -> bool {
    if std::env::var_os("NO_COLOR").is_none() {
        return true;
    }
    // The crate name is not part of the libtest name.
    let module = module.split_once("::").map_or(module, |(_, rest)| rest);
    let name = format!("{module}::{test}");
    let output = Command::new(std::env::current_exe().expect("the test binary"))
        .args(["--exact", &name])
        .env_remove("NO_COLOR")
        .output()
        .expect("the test binary starts");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{name} without NO_COLOR:\n{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(stdout.contains("1 passed"), "{name} did not run:\n{stdout}");
    false
}
