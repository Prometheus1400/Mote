//! Interactive terminal client.

pub(crate) mod action_reply;
pub mod clock;
pub mod composer;
pub mod composer_elements;
pub mod core;
pub mod event_loop;
pub mod external_editor;
pub mod graphics;
pub mod help;
pub mod input;
pub mod link;
pub mod list_picker;
pub mod native;
pub mod picker;
pub mod program_status;
pub mod recall;
pub mod render;
pub mod runner;
pub mod shell_view;
pub mod shown;
pub mod spacing;
pub mod styled;
pub mod terminal_modes;
pub mod theme;
pub mod tool_presentation;
pub mod ui;
pub mod ui_helpers;
pub mod views;
pub mod writer;

pub use clock::{Clock, ManualClock, SystemClock};
pub use core::{
    Effect, PagePurpose, PageToken, TRANSCRIPT_ROW_BUDGET, TerminalCore, TranscriptBoundary,
    TranscriptPreview, TranscriptReplay,
};
pub use event_loop::{LoopConfig, run_terminal, run_terminal_with_theme};
pub use input::{CrosstermInput, InputEvent, InputSource, QueueInput, SharedQueueInput};
pub use link::Link;
pub use picker::{MaskedPrompt, ModelPicker, SecretInput, model_label};
pub use program_status::{ProgramStatus, StatusReport};
pub use render::{render_call_styled, render_record_styled, wrap_styled_text};
pub use runner::{
    run_real, run_real_with_startup_lines, run_real_with_startup_lines_and_theme,
    run_real_with_writer_and_startup_lines, run_real_with_writer_and_theme,
};
pub use styled::{
    Alignment, Attributes, Border, BorderKind, Caret, Color, DefaultPalette, Padding, Palette,
    ResolvedStyle, Rule, SemanticToken, Span, StyledBlock, StyledLine, Token, TypedCell, TypedLine,
    display_width, from_plain_lines, layout_styled_line, layout_styled_lines, rule_line,
    sanitize_styled_lines, to_plain_lines, tokens, wrap_styled_line,
};
pub use theme::{ColorCapability, ThemeCatalog, ThemePalette, ThemePicker, ThemeSession};
pub use ui::UiBridge;
pub use writer::{CaptureSink, OutputSink, RatatuiSink, TraceEntry, TypedTraceEntry, WriteKind};
