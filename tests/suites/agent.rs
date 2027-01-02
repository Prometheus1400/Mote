//! Agent loop, providers, tools, extensions and storage.
//!
//! Core only: this passes without `plugins/`.
//!
//! Each file in `tests/` is a module here, so the suite links once.
//! Run one file with `cargo test --test agent <file>::`.

// Helpers, once for the whole suite. No suite uses all of each.
#[path = "../support/anthropic.rs"]
#[expect(
    dead_code,
    reason = "each suite uses its own part of the shared helpers"
)]
mod anthropic;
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
#[path = "../support/mcp.rs"]
#[expect(
    dead_code,
    reason = "each suite uses its own part of the shared helpers"
)]
mod mcp;
#[path = "../support/plugin_session.rs"]
#[expect(
    dead_code,
    reason = "each suite uses its own part of the shared helpers"
)]
mod plugin_session;
#[path = "../support/prepare.rs"]
mod prepare;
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
#[path = "../support/quote.rs"]
mod quote;
#[path = "../support/rex.rs"]
#[expect(
    dead_code,
    reason = "each suite uses its own part of the shared helpers"
)]
mod rex;
#[path = "../support/runner.rs"]
mod runner;
#[path = "../support/scripted.rs"]
#[expect(
    dead_code,
    reason = "each suite uses its own part of the shared helpers"
)]
mod scripted;
#[path = "../support/seeded_store.rs"]
mod seeded_store;
#[path = "../support/transport.rs"]
#[expect(
    dead_code,
    reason = "each suite uses its own part of the shared helpers"
)]
mod transport;
#[path = "../support/wait.rs"]
#[expect(
    dead_code,
    reason = "each suite uses its own part of the shared helpers"
)]
mod wait;

#[path = "../background_work.rs"]
mod background_work;
#[path = "../bench_fixtures.rs"]
mod bench_fixtures;
#[path = "../context_overflow.rs"]
mod context_overflow;
#[path = "../context_usage.rs"]
mod context_usage;
#[path = "../custom_endpoints.rs"]
mod custom_endpoints;
#[path = "../effort_contract.rs"]
mod effort_contract;
#[path = "../effort_routes.rs"]
mod effort_routes;
#[path = "../event_order.rs"]
mod event_order;
#[path = "../extensions_storage.rs"]
mod extensions_storage;
#[path = "../fixtures.rs"]
mod fixtures;
#[path = "../json_session.rs"]
mod json_session;
#[path = "../lua_native.rs"]
mod lua_native;
#[path = "../mcp_startup.rs"]
mod mcp_startup;
#[path = "../nested_tools.rs"]
mod nested_tools;
#[path = "../plugin_install.rs"]
mod plugin_install;
#[path = "../plugin_sessions.rs"]
mod plugin_sessions;
#[path = "../program_terminal.rs"]
mod program_terminal;
#[path = "../provider_management.rs"]
mod provider_management;
#[path = "../provider_roles.rs"]
mod provider_roles;
#[path = "../provider_tools.rs"]
mod provider_tools;
#[path = "../readme_turn.rs"]
mod readme_turn;
#[path = "../reasoning_effort.rs"]
mod reasoning_effort;
#[path = "../regex_api.rs"]
mod regex_api;
#[path = "../release_contracts.rs"]
mod release_contracts;
#[path = "../session_launch.rs"]
mod session_launch;
#[path = "../sqlite_bundled.rs"]
mod sqlite_bundled;
#[path = "../sqlite_store.rs"]
mod sqlite_store;
#[path = "../suite_layout.rs"]
mod suite_layout;
#[path = "../system_prompt.rs"]
mod system_prompt;
#[path = "../tail_message_wire.rs"]
mod tail_message_wire;
#[path = "../tracing_spans.rs"]
mod tracing_spans;
#[path = "../turn_events.rs"]
mod turn_events;
#[path = "../xdg_paths.rs"]
mod xdg_paths;
