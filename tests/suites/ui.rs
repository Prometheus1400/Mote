//! Terminal client: composer, transcript, themes, looks and controls.
//!
//! Each file in `tests/` is a module here, so the suite links once.
//! Run one file with `cargo test --test ui <file>::`.

#[path = "../action_conditions.rs"]
mod action_conditions;
#[path = "../activity_plugin.rs"]
mod activity_plugin;
#[path = "../ask_plugin.rs"]
mod ask_plugin;
#[path = "../composer_appearance.rs"]
mod composer_appearance;
#[path = "../composer_editing.rs"]
mod composer_editing;
#[path = "../composer_editor_contract.rs"]
mod composer_editor_contract;
#[path = "../editor_plugins.rs"]
mod editor_plugins;
#[path = "../escape_injection.rs"]
mod escape_injection;
#[path = "../external_editor.rs"]
mod external_editor;
#[path = "../file_mentions.rs"]
mod file_mentions;
#[path = "../group_trace.rs"]
mod group_trace;
#[path = "../history_plugin.rs"]
mod history_plugin;
#[path = "../keyboard_appearance.rs"]
mod keyboard_appearance;
#[path = "../line_plugin.rs"]
mod line_plugin;
#[path = "../looks.rs"]
mod looks;
#[path = "../markdown_stream.rs"]
mod markdown_stream;
#[path = "../markdown_terminal.rs"]
mod markdown_terminal;
#[path = "../plugin_picker.rs"]
mod plugin_picker;
#[path = "../plugin_saves.rs"]
mod plugin_saves;
#[path = "../processes_plugin.rs"]
mod processes_plugin;
#[path = "../queue_plugin.rs"]
mod queue_plugin;
#[path = "../quiet_tools.rs"]
mod quiet_tools;
#[path = "../quiet_transcript.rs"]
mod quiet_transcript;
#[path = "../reflow_scheduler.rs"]
mod reflow_scheduler;
#[path = "../reflow_source.rs"]
mod reflow_source;
#[path = "../running_tool_rows.rs"]
mod running_tool_rows;
#[path = "../spinner_trace.rs"]
mod spinner_trace;
#[path = "../startup_dashboard.rs"]
mod startup_dashboard;
#[path = "../stash_plugin.rs"]
mod stash_plugin;
#[path = "../stream_position.rs"]
mod stream_position;
#[path = "../terminal_appearance.rs"]
mod terminal_appearance;
#[path = "../terminal_controls.rs"]
mod terminal_controls;
#[path = "../terminal_geometry.rs"]
mod terminal_geometry;
#[path = "../terminal_reflow.rs"]
mod terminal_reflow;
#[path = "../themes.rs"]
mod themes;
#[path = "../todo_plugin.rs"]
mod todo_plugin;
#[path = "../tool_backgrounds.rs"]
mod tool_backgrounds;
#[path = "../tool_describe.rs"]
mod tool_describe;
#[path = "../tool_detail_rendering.rs"]
mod tool_detail_rendering;
#[path = "../tool_display.rs"]
mod tool_display;
#[path = "../tool_presentation.rs"]
mod tool_presentation;
#[path = "../tools_in_looks.rs"]
mod tools_in_looks;
#[path = "../transcript_expansion.rs"]
mod transcript_expansion;
#[path = "../transcript_expansion_terminal.rs"]
mod transcript_expansion_terminal;
#[path = "../transcript_spacing.rs"]
mod transcript_spacing;
#[path = "../ui_hooks.rs"]
mod ui_hooks;
#[path = "../ui_presets.rs"]
mod ui_presets;
#[path = "../web_search_plugin.rs"]
mod web_search_plugin;
#[path = "../widgets_plugin.rs"]
mod widgets_plugin;
