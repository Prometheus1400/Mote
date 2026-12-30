//! Interactive terminal frontend (Phase 3C): an injectable core state
//! machine plus the event loop connecting it to a session port, an
//! input source, a clock, and an output sink. The terminal depends
//! only on the contracts and the command registry types; Phase 3D
//! supplies the production [`SessionPort`] over its headless core
//! and owns `main`/the real-binary event loop.

pub(crate) mod action_reply;
pub mod clock;
pub mod composer;
pub mod composer_elements;
pub mod core;
pub mod external_editor;
pub mod graphics;
pub mod input;
pub mod link;
pub mod list_picker;
#[path = "loop.rs"]
pub mod loop_;
pub mod native;
pub mod picker;
pub mod program_status;
pub mod recall;
pub mod render;
pub mod session_port;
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
pub use core::{Effect, PagePurpose, PageToken, TerminalCore};
pub use input::{CrosstermInput, InputEvent, InputSource, QueueInput, SharedQueueInput};
pub use link::Link;
pub use loop_::{LoopConfig, run_terminal};
pub use picker::{
    MaskedPrompt, ModelPicker, ProviderActionReply, ProviderOverview, SecretInput, model_label,
};
pub use program_status::{ProgramStatus, StatusReport};
pub use session_port::{Attached, LiveSource, ReceiverSource, SessionPort};
pub use styled::{
    Alignment, Attributes, Border, BorderKind, Color, DefaultPalette, Padding, Palette,
    ResolvedStyle, Rule, Span, StyledBlock, StyledLine, Token, TypedCell, TypedLine, tokens,
};
pub use ui::UiBridge;
pub use writer::{CaptureSink, OutputSink, RatatuiSink, TraceEntry, TypedTraceEntry, WriteKind};
