//! First-party plugins: the harness that runs `plugins/NAME/tests/*.lua`, loads
//! the examples of the documentation and checks the manifest. No Rust here
//! names a plugin.
//!
//! Each file in `tests/` is a module here, so the suite links once.
//! Run one file with `cargo test --test plugins <file>::`.

// Helpers, once for the whole suite. No suite uses all of each.
#[path = "../support/caret.rs"]
#[expect(
    dead_code,
    reason = "each suite uses its own part of the shared helpers"
)]
mod caret;
#[path = "../support/editor_cases.rs"]
mod editor_cases;
#[path = "../support/escapes.rs"]
#[expect(
    dead_code,
    reason = "each suite uses its own part of the shared helpers"
)]
mod escapes;
#[path = "../support/fixture_provider.rs"]
#[expect(
    dead_code,
    reason = "each suite uses its own part of the shared helpers"
)]
mod fixture_provider;
#[path = "../support/jsonl.rs"]
#[expect(
    dead_code,
    reason = "each suite uses its own part of the shared helpers"
)]
mod jsonl;
#[path = "../support/listener.rs"]
mod listener;
#[path = "../support/loopback.rs"]
#[expect(
    dead_code,
    reason = "each suite uses its own part of the shared helpers"
)]
mod loopback;
#[path = "../support/lua_driver.rs"]
#[expect(
    dead_code,
    reason = "each suite uses its own part of the shared helpers"
)]
mod lua_driver;
#[path = "../support/lua_program.rs"]
#[expect(
    dead_code,
    reason = "each suite uses its own part of the shared helpers"
)]
mod lua_program;
#[path = "../support/plugin_session.rs"]
#[expect(
    dead_code,
    reason = "each suite uses its own part of the shared helpers"
)]
mod plugin_session;
#[path = "../support/plugin_terminal.rs"]
#[expect(
    dead_code,
    reason = "each suite uses its own part of the shared helpers"
)]
mod plugin_terminal;
#[path = "../support/program.rs"]
#[expect(
    dead_code,
    reason = "each suite uses its own part of the shared helpers"
)]
mod program;
#[path = "../support/pty.rs"]
#[expect(
    dead_code,
    reason = "each suite uses its own part of the shared helpers"
)]
mod pty;
#[path = "../support/rex.rs"]
#[expect(
    dead_code,
    reason = "each suite uses its own part of the shared helpers"
)]
mod rex;
#[path = "../support/saves.rs"]
#[expect(
    dead_code,
    reason = "each suite uses its own part of the shared helpers"
)]
mod saves;
#[path = "../support/scripted.rs"]
#[expect(
    dead_code,
    reason = "each suite uses its own part of the shared helpers"
)]
mod scripted;
#[path = "../support/statuses.rs"]
#[expect(
    dead_code,
    reason = "each suite uses its own part of the shared helpers"
)]
mod statuses;
#[path = "../support/wait.rs"]
#[expect(
    dead_code,
    reason = "each suite uses its own part of the shared helpers"
)]
mod wait;

#[path = "../doc_examples.rs"]
mod doc_examples;
#[path = "../plugin_manifest.rs"]
mod plugin_manifest;
#[path = "../plugin_tests.rs"]
mod plugin_tests;
