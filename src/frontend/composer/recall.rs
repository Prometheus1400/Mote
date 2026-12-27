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
            Some(browse) => (browse.index + 1, browse.original.draft.as_str()),
            None => (0, self.draft.as_str()),
        };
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
        let newer = self
            .recall
            .prompts
            .offered(false)
            .enumerate()
            .take(browse.index)
            .filter(|(_, offered)| offered.text != browse.original.draft)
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
        self.draft = text;
        self.cursor = self.char_len();
        self.selection = None;
        self.typing_run = false;
        self.preferred_column = None;
        self.menu.close();
        self.recall.shown += 1;
    }
}
