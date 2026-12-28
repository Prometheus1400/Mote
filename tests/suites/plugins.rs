//! First-party plugins, alone and together, through the public API.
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
#[path = "../support/lua_driver.rs"]
#[allow(dead_code)]
mod lua_driver;
#[path = "../support/lua_program.rs"]
#[allow(dead_code)]
mod lua_program;
#[path = "../support/measure.rs"]
#[allow(dead_code)]
mod measure;
#[path = "../support/plugin_session.rs"]
#[allow(dead_code)]
mod plugin_session;
#[path = "../support/plugin_terminal.rs"]
#[allow(dead_code)]
mod plugin_terminal;
#[path = "../support/presets.rs"]
#[allow(dead_code)]
mod presets;
#[path = "../support/program.rs"]
#[allow(dead_code)]
mod program;
#[path = "../support/pty.rs"]
#[allow(dead_code)]
mod pty;
#[path = "../support/rex.rs"]
#[allow(dead_code)]
mod rex;
#[path = "../support/scripted.rs"]
#[allow(dead_code)]
mod scripted;
#[path = "../support/mod.rs"]
#[allow(dead_code)]
mod support;
#[path = "../support/wait.rs"]
#[allow(dead_code)]
mod wait;

#[path = "../activity_plugin.rs"]
mod activity_plugin;
#[path = "../editor_plugins.rs"]
mod editor_plugins;
#[path = "../infinite_context.rs"]
mod infinite_context;
#[path = "../infinite_context_wire.rs"]
mod infinite_context_wire;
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
#[path = "../plugin_manifest.rs"]
mod plugin_manifest;
#[path = "../plugin_saves.rs"]
mod plugin_saves;
#[path = "../plugin_tests.rs"]
mod plugin_tests;
#[path = "../plugins_together.rs"]
mod plugins_together;
#[path = "../quiet_tools.rs"]
mod quiet_tools;
#[path = "../quiet_transcript.rs"]
mod quiet_transcript;
#[path = "../subagents_plugin.rs"]
mod subagents_plugin;
#[path = "../tools_in_looks.rs"]
mod tools_in_looks;
#[path = "../transcript_spacing.rs"]
mod transcript_spacing;
#[path = "../ui_presets.rs"]
mod ui_presets;
