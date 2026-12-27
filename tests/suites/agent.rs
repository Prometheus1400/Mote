//! Agent loop, providers, tools, extensions, storage and memory.
//!
//! Each file in `tests/` is a module here, so the suite links once.
//! Run one file with `cargo test --test agent <file>::`.

#[path = "../background_work.rs"]
mod background_work;
#[path = "../context_usage.rs"]
mod context_usage;
#[path = "../custom_endpoints.rs"]
mod custom_endpoints;
#[path = "../effort_contract.rs"]
mod effort_contract;
#[path = "../effort_routes.rs"]
mod effort_routes;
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
#[path = "../memory_echo.rs"]
mod memory_echo;
#[path = "../memory_guidance.rs"]
mod memory_guidance;
#[path = "../memory_host.rs"]
mod memory_host;
#[path = "../memory_invariants.rs"]
mod memory_invariants;
#[path = "../memory_ledger.rs"]
mod memory_ledger;
#[path = "../memory_policy.rs"]
mod memory_policy;
#[path = "../memory_status.rs"]
mod memory_status;
#[path = "../memory_wire.rs"]
mod memory_wire;
#[path = "../nested_tools.rs"]
mod nested_tools;
#[path = "../plugin_sessions.rs"]
mod plugin_sessions;
#[path = "../provider_management.rs"]
mod provider_management;
#[path = "../provider_tools.rs"]
mod provider_tools;
#[path = "../readme_turn.rs"]
mod readme_turn;
#[path = "../reasoning_effort.rs"]
mod reasoning_effort;
#[path = "../release_contracts.rs"]
mod release_contracts;
#[path = "../reversible_memory.rs"]
mod reversible_memory;
#[path = "../session_launch.rs"]
mod session_launch;
#[path = "../sqlite_bundled.rs"]
mod sqlite_bundled;
#[path = "../sqlite_store.rs"]
mod sqlite_store;
#[path = "../subagents_plugin.rs"]
mod subagents_plugin;
#[path = "../suite_layout.rs"]
mod suite_layout;
#[path = "../xdg_paths.rs"]
mod xdg_paths;
