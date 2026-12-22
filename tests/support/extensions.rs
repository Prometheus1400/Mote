//! Shared fixtures for Phase 6B editor/input + autocomplete tests.
//!
//! Re-exports the real composer surface from
//! `mote::terminal::frontend::composer`, plus the test-only Luau
//! fixture plugins from [`editor_fixtures`] (kept out of production
//! code) and `load` helpers. All fixtures are offline and
//! deterministic (ADR 0080): they run through the real extension
//! host (`mote::extensions::host::load`) with scripted sources and
//! never touch a model provider or the network.
//!
//! Usable standalone from a test crate root via
//! `#[path = "support/extensions.rs"] mod extensions;` (the
//! [`editor_fixtures`] submodule resolves alongside this file), or
//! through `tests/support/mod.rs` once it declares this module.

pub use mote::terminal::frontend::composer::{
    AutocompleteOutcome, CommandCompletionContext, CommandCompletionKind, Composer, DefaultAction,
    EditOp, EditorResponse, KeyStroke, MenuAction, MenuState, RouteContext, RouteOutcome,
    ShortcutResolution, ShortcutStage, Suggestion, UndoGroupDirective, ViewFocus,
    command_argument_suggestions, command_argument_suggestions_dynamic, command_completion_context,
    command_name_suggestions, default_rank, normalize_key, parse_edit_ops, parse_suggestions,
    resolve_global_shortcut, resolve_local_shortcut, resolve_shortcut,
};

pub mod editor_fixtures;

pub use editor_fixtures::{
    DROP_BETA_FILTER_OWNER, DROP_BETA_FILTER_SOURCE, REVERSE_RANKER_OWNER, REVERSE_RANKER_SOURCE,
    VIM_EDITOR_OWNER, VIM_EDITOR_SOURCE, WORDS_CONTRIBUTOR_OWNER, WORDS_CONTRIBUTOR_SOURCE,
};

use mote::extensions::host::Loaded;

/// Load bundled Luau fixture plugins through the real host. Pass
/// `(owner, source)` pairs; the returned [`Loaded`] is ready for
/// `Composer::route_key` / `refresh_suggestions`.
pub async fn load_fixture_plugins(plugins: &[(&str, &str)]) -> Loaded {
    let bundled: Vec<(String, String)> = plugins
        .iter()
        .map(|(owner, source)| (owner.to_string(), source.to_string()))
        .collect();
    mote::extensions::host::load(None, bundled)
        .await
        .expect("fixture plugins load")
}

/// The standard 6B fixture set: Vim editor, words contributor,
/// drop-beta filter and reverse ranker.
pub async fn load_standard_fixtures() -> Loaded {
    load_fixture_plugins(&[
        (VIM_EDITOR_OWNER, VIM_EDITOR_SOURCE),
        (WORDS_CONTRIBUTOR_OWNER, WORDS_CONTRIBUTOR_SOURCE),
        (DROP_BETA_FILTER_OWNER, DROP_BETA_FILTER_SOURCE),
        (REVERSE_RANKER_OWNER, REVERSE_RANKER_SOURCE),
    ])
    .await
}
