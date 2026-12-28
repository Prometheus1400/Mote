//! Agent loop, providers, tools, extensions and storage.
//!
//! Core only: this passes without `plugins/`.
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
#[path = "../nested_tools.rs"]
mod nested_tools;
#[path = "../plugin_sessions.rs"]
mod plugin_sessions;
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
#[path = "../xdg_paths.rs"]
mod xdg_paths;
