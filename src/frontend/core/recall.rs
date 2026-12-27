//! Reading saved prompts for Up and Down, and the Ctrl+R search over them.

use super::{Effect, NoticeLevel, TerminalCore};
use crate::contracts::ResultOf;
use crate::prompt_history::SavedPrompt;
use crate::session_list::{age, now_ms};
use crate::terminal::frontend::input::{InputEvent, PROMPT_SEARCH_KEY};
use crate::terminal::frontend::list_picker::{ListPicker, ListRow};
use crate::terminal::frontend::recall::{Load, Source};
use crate::terminal::frontend::render::fault_label;

/// Characters of a prompt that are shown and searched.
const TITLE_MAX_CHARS: usize = 2000;

/// The open prompt search. Row IDs are indices into `texts`.
#[derive(Clone, Debug)]
pub(super) struct PromptSearch {
    list: ListPicker,
    texts: Vec<String>,
    all_directories: bool,
}

impl TerminalCore {
    /// The open prompt search.
    pub fn prompt_search(&self) -> Option<&ListPicker> {
        self.prompt_search.as_ref().map(|search| &search.list)
    }

    /// Reads of saved prompts that keys since the last call asked for.
    pub fn take_prompt_loads(&mut self) -> Vec<Effect> {
        let loads = self.composer.prompts_mut().take_requests();
        loads.into_iter().map(Effect::LoadPrompts).collect()
    }

    pub fn on_saved_prompts(
        &mut self,
        load: Load,
        reply: ResultOf<Vec<SavedPrompt>>,
    ) -> Vec<Effect> {
        if !self.composer.prompts().is_current(load) {
            return Vec::new();
        }
        let failure = reply.as_ref().err().map(fault_label);
        self.composer.saved_prompts_loaded(load, reply.ok());
        if let Some(reason) = failure {
            self.post_notice(
                format!("cannot read earlier prompts: {reason}"),
                NoticeLevel::Warning,
            );
        }
        if let Some(search) = &self.prompt_search {
            // The rows already shown keep their places, so the highlight
            // can stay where it is.
            let selected: isize = search
                .list
                .selected_row()
                .and_then(|row| row.id.parse().ok())
                .unwrap_or(0);
            let query = search.list.query().to_string();
            self.fill_prompt_search(search.all_directories, query);
            if let Some(search) = &mut self.prompt_search {
                search.list.move_selection(selected);
            }
        }
        vec![self.live()]
    }

    /// Ctrl+R. The draft stays as it is until a prompt is chosen.
    pub fn open_prompt_search(&mut self) -> Vec<Effect> {
        self.composer.prompts_mut().want(false);
        self.fill_prompt_search(false, String::new());
        vec![self.live()]
    }

    fn fill_prompt_search(&mut self, all_directories: bool, query: String) {
        let prompts = self.composer.prompts();
        let now = now_ms();
        let mut rows = Vec::new();
        let mut texts = Vec::new();
        for offered in prompts.offered(all_directories) {
            let mut details = Vec::new();
            match offered.source {
                Source::Typed(at_ms) => details.push(age(now, at_ms)),
                Source::Saved(saved) => {
                    // Records have no time; their session does.
                    if let Some(used_at) = saved.session_used_at {
                        details.push(format!("session {}", age(now, used_at)));
                    }
                    if all_directories {
                        details.push(saved.directory.display().to_string());
                    }
                }
            }
            rows.push(ListRow {
                id: texts.len().to_string(),
                title: one_line(offered.text),
                detail: details.join(" · "),
                preview: String::new(),
                disabled: None,
            });
            texts.push(offered.text.to_string());
        }
        let (title, hint) = if all_directories {
            (
                "Prompt history · every directory",
                "Enter use · Ctrl+A this directory · Esc close",
            )
        } else {
            (
                "Prompt history · this directory",
                "Enter use · Ctrl+A every directory · Esc close",
            )
        };
        let empty = if prompts.is_read(all_directories) {
            "no earlier prompts"
        } else {
            "reading saved sessions…"
        };
        self.prompt_search = Some(PromptSearch {
            list: ListPicker::new(title, hint, empty, rows, query),
            texts,
            all_directories,
        });
    }

    pub(super) fn on_prompt_search_input(&mut self, input: InputEvent) -> Vec<Effect> {
        let Some(search) = &mut self.prompt_search else {
            return Vec::new();
        };
        let list = &mut search.list;
        match input {
            InputEvent::Resize { width, height } => {
                self.width = width.max(1);
                self.height = height.max(1);
                let resize = Effect::Resize {
                    width: self.width,
                    height: self.height,
                };
                return vec![resize, self.live()];
            }
            InputEvent::Char(c) => list.push_query(&c.to_string()),
            InputEvent::Paste(text) => list.push_query(&text),
            InputEvent::Backspace | InputEvent::Delete => list.pop_query(),
            InputEvent::Up => list.move_selection(-1),
            InputEvent::Down => list.move_selection(1),
            InputEvent::PageUp => list.move_selection(-10),
            InputEvent::PageDown => list.move_selection(10),
            InputEvent::Home => list.select_first(),
            InputEvent::End => list.select_last(),
            // Again for the next older match, as in shells.
            InputEvent::Key(stroke) if stroke.key == PROMPT_SEARCH_KEY => list.move_selection(1),
            InputEvent::Key(stroke) if stroke.key == "ctrl+a" => {
                let all_directories = !search.all_directories;
                let query = list.query().to_string();
                self.composer.prompts_mut().want(all_directories);
                self.fill_prompt_search(all_directories, query);
            }
            InputEvent::Enter => {
                let chosen = list
                    .selected_row()
                    .and_then(|row| row.id.parse::<usize>().ok())
                    .and_then(|index| search.texts.get(index).cloned());
                let Some(text) = chosen else {
                    return Vec::new();
                };
                self.prompt_search = None;
                self.composer.replace_draft(&text);
            }
            InputEvent::Escape | InputEvent::InterruptKey => self.prompt_search = None,
            _ => return Vec::new(),
        }
        vec![self.live()]
    }

    /// Remember a submitted command. Those about credentials are left out,
    /// so that nothing typed after them can come back.
    pub(super) fn record_command(&mut self, name: &str, original: &str) {
        if !matches!(name, "" | "login" | "logout") {
            self.record_prompt(original);
        }
    }

    pub(super) fn record_prompt(&mut self, text: &str) {
        self.composer.prompts_mut().record(text, now_ms());
    }
}

fn one_line(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(TITLE_MAX_CHARS)
        .collect()
}
