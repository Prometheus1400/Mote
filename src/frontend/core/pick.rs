//! The list a plugin opened with `mote.ui.pick`.

use super::{Effect, NoticeLevel, TerminalCore};
use crate::extensions::host::{PickLoad, PickRequest, PickRow, PickRows};
use crate::terminal::frontend::input::InputEvent;
use crate::terminal::frontend::list_picker::{ListPicker, ListRow};

#[derive(Debug)]
enum TabRows {
    /// A function gives them when the tab is first looked at.
    Unasked,
    /// The function runs. It is stopped with the list.
    Asked {
        _load: PickLoad,
    },
    Ready(Vec<PickRow>),
    Failed,
}

#[derive(Debug)]
pub(super) struct PluginPicker {
    request: PickRequest,
    rows: Vec<TabRows>,
    tab: usize,
    pub(super) list: ListPicker,
}

/// The row that was chosen.
#[derive(Clone, Debug, PartialEq)]
pub struct PickChoice {
    pub owner: String,
    pub id: u64,
    pub row: serde_json::Value,
    pub tab: usize,
    pub query: String,
}

impl PluginPicker {
    pub(super) fn style(&self) -> Option<&serde_json::Value> {
        self.request.style.as_ref()
    }

    /// Build the list for the tab, keeping what was typed.
    fn rebuild(&mut self) {
        let request = &self.request;
        let (rows, state, empty) = match &self.rows[self.tab] {
            TabRows::Ready(rows) => (rows.as_slice(), "", None),
            TabRows::Failed => (&[][..], "", Some("could not load".to_string())),
            _ => (&[][..], "loading…", Some("loading…".to_string())),
        };
        let title = [&request.title, &request.tabs[self.tab].title, state]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        let next = &request.tabs[(self.tab + 1) % request.tabs.len()].title;
        let hint = request.hint.clone().unwrap_or_else(|| {
            let tabs = if request.tabs.len() > 1 {
                format!("Tab {next} · ")
            } else {
                String::new()
            };
            format!("Enter choose · {tabs}Esc close")
        });
        let empty = empty.or_else(|| request.empty.clone());
        let rows = rows
            .iter()
            .enumerate()
            .map(|(index, row)| ListRow {
                id: index.to_string(),
                title: row.title.clone(),
                detail: row.detail.clone(),
                preview: row.preview.clone(),
                disabled: row.disabled.clone(),
            })
            .collect();
        let query = self.list.query().to_string();
        let empty = empty.as_deref().unwrap_or("nothing to choose from");
        let mut list =
            ListPicker::new(&title, &hint, empty, rows, query).with_preview(request.preview_rows);
        if let Some(prefix) = &request.query_prefix {
            list = list.with_query_prefix(prefix);
        }
        if let Some(text) = &request.empty_filtered {
            list = list.with_no_match(text);
        }
        self.list = list;
    }
}

impl TerminalCore {
    /// Open a list over the composer, in place of an earlier one of a plugin.
    /// One that Mote itself opened stays.
    pub fn open_pick(&mut self, mut request: PickRequest) {
        if self.provider_modal_active() && self.plugin_picker.is_none() {
            return;
        }
        let rows = request
            .tabs
            .iter_mut()
            .map(|tab| tab.rows.take().map_or(TabRows::Unasked, TabRows::Ready))
            .collect();
        let query = std::mem::take(&mut request.query);
        let mut picker = PluginPicker {
            rows,
            tab: request.tab,
            list: ListPicker::new("", "", "", Vec::new(), query),
            request,
        };
        picker.rebuild();
        self.plugin_picker = Some(picker);
    }

    pub fn close_pick(&mut self) {
        self.plugin_picker = None;
        self.pick_choice = None;
    }

    /// Ask `load` for the rows of the tab on screen, unless it has them or has
    /// asked. It is given the owner, the list and the tab.
    pub fn load_pick_tab(&mut self, load: impl FnOnce(String, u64, usize) -> PickLoad) {
        let Some(picker) = self.plugin_picker.as_mut() else {
            return;
        };
        let rows = &mut picker.rows[picker.tab];
        if matches!(rows, TabRows::Unasked) {
            let owner = picker.request.owner.clone();
            *rows = TabRows::Asked {
                _load: load(owner, picker.request.id, picker.tab),
            };
        }
    }

    /// Rows a function gave. Those of a list that has closed are dropped.
    pub fn on_pick_rows(&mut self, given: PickRows) {
        let Some(picker) = &mut self.plugin_picker else {
            return;
        };
        if picker.request.id != given.id {
            return;
        }
        let mut failure = None;
        picker.rows[given.tab] = match given.rows {
            Ok(rows) => TabRows::Ready(rows),
            Err(message) => {
                failure = Some(format!("{}: {message}", picker.request.owner));
                TabRows::Failed
            }
        };
        if picker.tab == given.tab {
            picker.rebuild();
        }
        if let Some(failure) = failure {
            self.post_notice(failure, NoticeLevel::Error);
        }
    }

    pub fn take_pick_choice(&mut self) -> Option<PickChoice> {
        self.pick_choice.take()
    }

    fn turn_pick_tab(&mut self, by: usize) {
        let Some(picker) = &mut self.plugin_picker else {
            return;
        };
        let count = picker.request.tabs.len();
        if count < 2 {
            return;
        }
        picker.tab = (picker.tab + by) % count;
        // Looking at it again tries again.
        if matches!(picker.rows[picker.tab], TabRows::Failed) {
            picker.rows[picker.tab] = TabRows::Unasked;
        }
        picker.rebuild();
    }

    pub(super) fn on_plugin_picker_input(&mut self, input: InputEvent) -> Vec<Effect> {
        let Some(picker) = &mut self.plugin_picker else {
            return Vec::new();
        };
        let list = &mut picker.list;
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
            InputEvent::Tab => self.turn_pick_tab(1),
            InputEvent::Key(stroke) => match stroke.key.as_str() {
                "shift+tab" => {
                    let back = picker.request.tabs.len() - 1;
                    self.turn_pick_tab(back);
                }
                "shift+up" => list.scroll_preview(false),
                "shift+down" => list.scroll_preview(true),
                _ => return Vec::new(),
            },
            InputEvent::Enter => {
                let Some(row) = list.selected_row() else {
                    return Vec::new();
                };
                if let Some(reason) = row.disabled.clone() {
                    self.post_notice(reason, NoticeLevel::Warning);
                    return vec![self.live()];
                }
                let index: usize = row.id.parse().unwrap_or_default();
                if let TabRows::Ready(rows) = &picker.rows[picker.tab] {
                    self.pick_choice = Some(PickChoice {
                        owner: picker.request.owner.clone(),
                        id: picker.request.id,
                        row: rows[index].given.clone(),
                        tab: picker.tab,
                        query: list.query().to_string(),
                    });
                }
                self.plugin_picker = None;
            }
            InputEvent::Escape | InputEvent::InterruptKey => self.plugin_picker = None,
            _ => return Vec::new(),
        }
        vec![self.live()]
    }
}
