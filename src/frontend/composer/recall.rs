//! Walking earlier prompts from the composer. The draft being written is kept
//! aside and comes back unchanged, undo history included. Editing a recalled
//! prompt ends the walk and leaves one undo step back to the draft.

use super::{Composer, ComposerLayout, Snapshot};
use crate::prompt_history::SavedPrompt;
use crate::terminal::frontend::recall::{Load, Prompts};

/// A walk through the earlier prompts.
#[derive(Clone, Debug)]
struct Browse {
    /// Position among the offered prompts, newest first.
    index: usize,
    /// The draft the walk started from.
    original: Snapshot,
    redo: Vec<Snapshot>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Recall {
    prompts: Prompts,
    browse: Option<Browse>,
    /// Up found nothing older while the saved prompts were being read.
    waiting: bool,
    /// Counts the drafts the walk has put in, so a caller can tell a recall
    /// from an edit.
    shown: u64,
}

impl Composer {
    pub fn prompts(&self) -> &Prompts {
        &self.recall.prompts
    }

    pub fn prompts_mut(&mut self) -> &mut Prompts {
        &mut self.recall.prompts
    }

    /// Changes whenever the walk replaces the draft. A recalled prompt is not
    /// being typed, so it must not open the suggestion menu.
    pub fn recall_count(&self) -> u64 {
        self.recall.shown
    }

    /// Show the next older prompt. At the oldest one nothing happens.
    pub fn history_previous(&mut self) {
        self.recall.prompts.want(false);
        let (from, keep) = match &self.recall.browse {
            Some(browse) => (browse.index + 1, &browse.original.draft),
            None => (0, &self.draft),
        };
        let keep = self.elements.expand(keep);
        let older = self
            .recall
            .prompts
            .offered(false)
            .enumerate()
            .skip(from)
            .find(|(_, offered)| offered.text != keep)
            .map(|(index, offered)| (index, offered.text.to_string()));
        let Some((index, text)) = older else {
            self.recall.waiting = !self.recall.prompts.is_read(false);
            return;
        };
        match &mut self.recall.browse {
            Some(browse) => browse.index = index,
            None => {
                self.end_undo_group();
                let original = self.snapshot();
                self.undo_stack.push(original.clone());
                let redo = std::mem::take(&mut self.redo_stack);
                self.recall.browse = Some(Browse {
                    index,
                    original,
                    redo,
                });
            }
        }
        self.show_prompt(text);
        // At the end of the first row, so that Up carries on to older ones.
        let width = match self.layout_width.get() {
            0 => usize::MAX / 4,
            width => width,
        };
        let layout = ComposerLayout::new(
            &self.draft,
            width,
            0,
            self.layout_cursor_width.get().max(1),
            self.editor_presentation.block_cursor,
            self.elements.labels(&self.draft),
        );
        self.cursor = layout.cursor_in_row(&self.draft, 0, usize::MAX);
    }

    /// Show the next newer prompt, and after the newest the draft the walk
    /// started from. Without a walk nothing happens.
    pub fn history_next(&mut self) {
        self.recall.waiting = false;
        let Some(browse) = &self.recall.browse else {
            return;
        };
        let original = self.elements.expand(&browse.original.draft);
        let newer = self
            .recall
            .prompts
            .offered(false)
            .enumerate()
            .take(browse.index)
            .filter(|(_, offered)| offered.text != original)
            .last()
            .map(|(index, offered)| (index, offered.text.to_string()));
        if let Some((index, text)) = newer {
            if let Some(browse) = &mut self.recall.browse {
                browse.index = index;
            }
            self.show_prompt(text);
        } else if let Some(browse) = self.recall.browse.take() {
            self.undo_stack.pop();
            self.redo_stack = browse.redo;
            self.restore(browse.original);
            self.preferred_column = None;
            self.menu.close();
            self.recall.shown += 1;
        }
    }

    /// Saved prompts arrived. An Up that was waiting for them happens now.
    pub fn saved_prompts_loaded(&mut self, load: Load, saved: Option<Vec<SavedPrompt>>) {
        let read = saved.is_some();
        if self.recall.prompts.loaded(load, saved)
            && !load.all_directories
            && std::mem::take(&mut self.recall.waiting)
            && read
        {
            self.history_previous();
        }
    }

    /// The draft changed by other means: it is the user's now.
    pub(super) fn end_browsing(&mut self) {
        self.recall.browse = None;
        self.recall.waiting = false;
    }

    fn show_prompt(&mut self, text: String) {
        self.draft = self.elements.collapse(&text, |_| true);
        self.cursor = self.char_len();
        self.selection = None;
        self.typing_run = false;
        self.preferred_column = None;
        self.menu.close();
        self.recall.shown += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::super::{DefaultAction, KeyStroke};
    use super::*;

    fn composer(submitted: &[&str]) -> Composer {
        let mut composer = Composer::new();
        for (at, text) in submitted.iter().enumerate() {
            composer.prompts_mut().record(text, at as i64);
        }
        composer
    }

    fn press(composer: &mut Composer, key: &str) {
        let stroke = KeyStroke::named(key, None);
        assert_eq!(composer.apply_default_key(&stroke), DefaultAction::Edited);
    }

    fn state(composer: &Composer) -> (&str, usize) {
        (composer.draft(), composer.cursor())
    }

    fn saved(text: &str) -> SavedPrompt {
        SavedPrompt {
            text: text.to_string(),
            session_used_at: None,
            directory: "/work".into(),
        }
    }

    #[test]
    fn up_then_down_returns_the_draft_cursor_and_undo_history() {
        let mut composer = composer(&["first", "second"]);
        composer.insert_text("half");
        composer.insert_text(" typed");
        composer.undo();
        composer.set_cursor(2);

        press(&mut composer, "up");
        assert_eq!(state(&composer), ("second", 6));
        press(&mut composer, "up");
        assert_eq!(state(&composer), ("first", 5));
        press(&mut composer, "up");
        assert_eq!(state(&composer), ("first", 5), "the oldest stays");
        press(&mut composer, "down");
        assert_eq!(state(&composer), ("second", 6));
        press(&mut composer, "down");
        assert_eq!(state(&composer), ("half", 2));
        press(&mut composer, "down");
        assert_eq!(state(&composer), ("half", 2));

        assert!(composer.redo(), "what could be redone still can");
        assert_eq!(composer.draft(), "half typed");
        assert!(composer.undo() && composer.undo());
        assert_eq!(composer.draft(), "", "the walk left no undo steps");
    }

    #[test]
    fn a_draft_uses_its_own_rows_first_and_long_prompts_are_passed() {
        let mut composer = composer(&["one\ntwo", "three\nfour"]);
        composer.insert_text("a\nb");
        press(&mut composer, "up");
        assert_eq!(state(&composer), ("a\nb", 1), "Up moved within the draft");
        press(&mut composer, "up");
        assert_eq!(state(&composer), ("three\nfour", 5));
        press(&mut composer, "up");
        assert_eq!(state(&composer), ("one\ntwo", 3));
        press(&mut composer, "down");
        assert_eq!(state(&composer), ("one\ntwo", 7), "within the prompt");
        press(&mut composer, "down");
        assert_eq!(state(&composer), ("three\nfour", 10));
        press(&mut composer, "down");
        assert_eq!(state(&composer), ("a\nb", 1));
    }

    #[test]
    fn a_wrapped_first_row_keeps_the_cursor_on_it() {
        use crate::terminal::frontend::composer::ComposerPresentation;
        let long = "alpha beta gamma delta epsilon";
        let mut composer = composer(&["older", long]);
        let presentation = ComposerPresentation {
            prompt: String::new(),
            border: false,
            ..ComposerPresentation::default()
        };
        composer.styled_frame(10, 10, &presentation);
        press(&mut composer, "up");
        assert!(composer.cursor() <= 10, "{}", composer.cursor());
        press(&mut composer, "up");
        assert_eq!(composer.draft(), "older");
    }

    #[test]
    fn editing_a_recalled_prompt_ends_the_walk_with_one_step_back() {
        let mut composer = composer(&["first", "second"]);
        composer.insert_text("draft");
        press(&mut composer, "up");
        press(&mut composer, "up");
        composer.insert_text(" again");
        press(&mut composer, "down");
        assert_eq!(composer.draft(), "first again", "no way forward now");
        composer.undo();
        assert_eq!(composer.draft(), "first");
        composer.undo();
        assert_eq!(composer.draft(), "draft");
        press(&mut composer, "up");
        assert_eq!(composer.draft(), "second", "from the newest again");
    }

    #[test]
    fn a_prompt_equal_to_the_draft_is_passed_over() {
        let mut composer = composer(&["older", "refused"]);
        composer.insert_text("refused");
        press(&mut composer, "up");
        assert_eq!(composer.draft(), "older");
        press(&mut composer, "down");
        assert_eq!(composer.draft(), "refused");
    }

    #[test]
    fn an_up_made_while_reading_happens_when_the_prompts_arrive() {
        let mut composer = Composer::new();
        composer.insert_text("draft");
        press(&mut composer, "up");
        let load = composer.prompts_mut().take_requests()[0];
        composer.saved_prompts_loaded(load, Some(vec![saved("kept")]));
        assert_eq!(composer.draft(), "kept");
        press(&mut composer, "down");
        assert_eq!(composer.draft(), "draft");
    }

    #[test]
    fn typing_while_reading_cancels_the_waiting_up() {
        let mut composer = Composer::new();
        press(&mut composer, "up");
        let load = composer.prompts_mut().take_requests()[0];
        composer.insert_text("new");
        composer.saved_prompts_loaded(load, Some(vec![saved("kept")]));
        assert_eq!(composer.draft(), "new");
    }
}
