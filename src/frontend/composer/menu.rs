//! What the suggestion menu remembers between keys: that it was dismissed,
//! that an accept asked for more, and what a late answer was asked for.

use super::{AutocompleteOutcome, Composer, Suggestion};
use crate::commands::CommandDefinition;
use crate::extensions::host::Loaded;

/// The text of the cursor's line up to the cursor.
pub(super) fn line_before_cursor(draft: &str, cursor: usize) -> String {
    let end = draft
        .char_indices()
        .nth(cursor)
        .map_or(draft.len(), |(at, _)| at);
    let before = &draft[..end];
    before[before.rfind('\n').map_or(0, |at| at + 1)..].to_string()
}

impl Composer {
    /// Close the menu, and keep it closed for the word it was offered for.
    pub(super) fn dismiss_menu(&mut self) {
        let offered = self
            .menu
            .selected_suggestion()
            .or_else(|| self.menu.suggestions.first());
        if let Some((start, _)) = offered.and_then(|suggestion| suggestion.replace_range) {
            self.dismissed = Some((start, self.draft.chars().take(start + 1).collect()));
        }
        self.menu.dismiss();
    }

    /// Offer suggestions for a dismissed word again, as Tab does.
    pub fn undismiss_menu(&mut self) {
        self.dismissed = None;
    }

    pub(super) fn drop_dismissed(&mut self, suggestions: &mut Vec<Suggestion>) {
        let Some((start, text)) = &self.dismissed else {
            return;
        };
        if self.draft.starts_with(text.as_str()) {
            suggestions.retain(|s| s.replace_range.is_none_or(|(at, _)| at != *start));
        } else {
            self.dismissed = None;
        }
    }

    /// Whether the suggestion just accepted asked for the menu to stay open.
    /// Asking clears it.
    pub fn take_reopen(&mut self) -> bool {
        std::mem::take(&mut self.reopen)
    }

    /// Ask for suggestions again because an answer has changed since. Does
    /// nothing once the draft or cursor has moved on, or the menu was closed.
    /// A row the user moved to stays highlighted.
    pub async fn refresh_late_suggestions(
        &mut self,
        loaded: &Loaded,
        definitions: Option<&[CommandDefinition]>,
    ) -> Option<AutocompleteOutcome> {
        let anchor = self.menu.anchor.as_ref();
        if !anchor.is_some_and(|(draft, cursor)| *draft == self.draft && *cursor == self.cursor) {
            loaded.supersede_suggestions();
            return None;
        }
        let chosen = self
            .menu
            .selected_suggestion()
            .filter(|_| self.menu.selected != Some(0))
            .map(|suggestion| suggestion.insert_text.clone());
        let outcome = self.refresh_suggestions_for(loaded, definitions).await;
        if let Some(chosen) = chosen
            && let Some(at) = self
                .menu
                .suggestions
                .iter()
                .position(|suggestion| suggestion.insert_text == chosen)
        {
            self.menu.selected = Some(at);
        }
        Some(outcome)
    }
}
