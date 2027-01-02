//! First-party plugins: the harness that runs `plugins/NAME/tests/*.lua`, loads
//! the examples of the documentation and checks the manifest. No Rust here
//! names a plugin.
//!
//! Each file in `tests/` is a module here, so the suite links once.
//! Run one file with `cargo test --test plugins <file>::`.

// Helpers, once for the whole suite. No suite uses all of each.
#[path = "../support/caret.rs"]
#[allow(dead_code)]
mod caret;
#[path = "../support/editor_cases.rs"]
#[allow(dead_code)]
mod editor_cases;
#[path = "../support/escapes.rs"]
#[allow(dead_code)]
mod escapes;
#[path = "../support/fixture_provider.rs"]
#[allow(dead_code)]
mod fixture_provider;
#[path = "../support/jsonl.rs"]
#[allow(dead_code)]
mod jsonl;
#[path = "../support/listener.rs"]
mod listener;
#[path = "../support/loopback.rs"]
#[allow(dead_code)]
mod loopback;
#[path = "../support/lua_driver.rs"]
#[allow(dead_code)]
mod lua_driver;
#[path = "../support/lua_program.rs"]
#[allow(dead_code)]
mod lua_program;
#[path = "../support/plugin_session.rs"]
#[allow(dead_code)]
mod plugin_session;
#[path = "../support/plugin_terminal.rs"]
#[allow(dead_code)]
mod plugin_terminal;
#[path = "../support/program.rs"]
#[allow(dead_code)]
mod program;
#[path = "../support/pty.rs"]
#[allow(dead_code)]
mod pty;
#[path = "../support/rex.rs"]
#[allow(dead_code)]
mod rex;
#[path = "../support/saves.rs"]
#[allow(dead_code)]
mod saves;
#[path = "../support/scripted.rs"]
#[allow(dead_code)]
mod scripted;
#[path = "../support/statuses.rs"]
#[allow(dead_code)]
mod statuses;
#[path = "../support/wait.rs"]
#[allow(dead_code)]
mod wait;

#[path = "../doc_examples.rs"]
mod doc_examples;
#[path = "../plugin_manifest.rs"]
mod plugin_manifest;
#[path = "../plugin_tests.rs"]
mod plugin_tests;
