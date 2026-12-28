//! First-party plugins, alone and together, through the public API.
//!
//! Each file in `tests/` is a module here, so the suite links once.
//! Run one file with `cargo test --test plugins <file>::`.

#[path = "../activity_plugin.rs"]
mod activity_plugin;
#[path = "../ask_plugin.rs"]
mod ask_plugin;
#[path = "../editor_plugins.rs"]
mod editor_plugins;
#[path = "../history_plugin.rs"]
mod history_plugin;
#[path = "../line_plugin.rs"]
mod line_plugin;
#[path = "../look_blocks.rs"]
mod look_blocks;
#[path = "../look_composer.rs"]
mod look_composer;
#[path = "../look_escapes.rs"]
mod look_escapes;
#[path = "../look_groups.rs"]
mod look_groups;
#[path = "../look_matrix.rs"]
mod look_matrix;
#[path = "../look_options.rs"]
mod look_options;
#[path = "../looks.rs"]
mod looks;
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
#[path = "../plugin_manifest.rs"]
mod plugin_manifest;
#[path = "../plugins_together.rs"]
mod plugins_together;
#[path = "../processes_plugin.rs"]
mod processes_plugin;
#[path = "../queue_plugin.rs"]
mod queue_plugin;
#[path = "../quiet_tools.rs"]
mod quiet_tools;
#[path = "../quiet_transcript.rs"]
mod quiet_transcript;
#[path = "../reversible_memory.rs"]
mod reversible_memory;
#[path = "../stash_plugin.rs"]
mod stash_plugin;
#[path = "../subagents_plugin.rs"]
mod subagents_plugin;
#[path = "../todo_plugin.rs"]
mod todo_plugin;
#[path = "../tools_in_looks.rs"]
mod tools_in_looks;
#[path = "../transcript_spacing.rs"]
mod transcript_spacing;
#[path = "../ui_presets.rs"]
mod ui_presets;
#[path = "../web_search_plugin.rs"]
mod web_search_plugin;
#[path = "../widgets_plugin.rs"]
mod widgets_plugin;
