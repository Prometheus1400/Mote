//! Terminal client: composer, transcript, themes and controls.
//!
//! Core only: this passes without `plugins/`.
//!
//! Each file in `tests/` is a module here, so the suite links once.
//! Run one file with `cargo test --test ui <file>::`.

// Helpers, once for the whole suite. No suite uses all of each.
#[path = "../support/caret.rs"]
mod caret;
#[path = "../support/color.rs"]
mod color;
#[path = "../support/escapes.rs"]
mod escapes;
#[path = "../support/jsonl.rs"]
mod jsonl;
#[path = "../support/measure.rs"]
mod measure;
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
#[path = "../support/port.rs"]
#[expect(
    dead_code,
    reason = "each suite uses its own part of the shared helpers"
)]
mod port;
#[path = "../support/quote.rs"]
mod quote;
#[path = "../support/replay.rs"]
#[expect(
    dead_code,
    reason = "each suite uses its own part of the shared helpers"
)]
mod replay;
#[path = "../support/scripted.rs"]
#[expect(
    dead_code,
    reason = "each suite uses its own part of the shared helpers"
)]
mod scripted;
#[path = "../support/statuses.rs"]
mod statuses;
#[path = "../support/wait.rs"]
mod wait;
#[path = "../support/writer.rs"]
mod writer;

#[path = "../action_conditions.rs"]
mod action_conditions;
#[path = "../agent_messages.rs"]
mod agent_messages;
#[path = "../appearance_matrix.rs"]
mod appearance_matrix;
#[path = "../block_spacing.rs"]
mod block_spacing;
#[path = "../composer_appearance.rs"]
mod composer_appearance;
#[path = "../composer_editing.rs"]
mod composer_editing;
#[path = "../composer_editor_contract.rs"]
mod composer_editor_contract;
#[path = "../escape_injection.rs"]
mod escape_injection;
#[path = "../external_editor.rs"]
mod external_editor;
#[path = "../file_mentions.rs"]
mod file_mentions;
#[path = "../group_trace.rs"]
mod group_trace;
#[path = "../keyboard_appearance.rs"]
mod keyboard_appearance;
#[path = "../links.rs"]
mod links;
#[path = "../looks.rs"]
mod looks;
#[path = "../markdown_stream.rs"]
mod markdown_stream;
#[path = "../markdown_terminal.rs"]
mod markdown_terminal;
#[path = "../message_prefixes.rs"]
mod message_prefixes;
#[path = "../notices.rs"]
mod notices;
#[path = "../plugin_picker.rs"]
mod plugin_picker;
#[path = "../program_status.rs"]
mod program_status;
#[path = "../quit_guard.rs"]
mod quit_guard;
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
#[path = "../transcript_expansion.rs"]
mod transcript_expansion;
#[path = "../transcript_expansion_terminal.rs"]
mod transcript_expansion_terminal;
#[path = "../transcript_replay.rs"]
mod transcript_replay;
#[path = "../ui_hooks.rs"]
mod ui_hooks;
#[path = "../view_layout.rs"]
mod view_layout;
#[path = "../wrap_allocations.rs"]
mod wrap_allocations;
#[path = "../writing_extensions.rs"]
mod writing_extensions;
