//! Getting to a model: holding a prompt back while none is connected, and the
//! `/login` list.

use super::{Effect, NoticeLevel, TerminalCore};
use crate::terminal::frontend::input::InputEvent;
use crate::terminal::frontend::list_picker::{ListPicker, ListRow};
use crate::terminal::frontend::picker::LoginChoice;

/// The open `/login` list.
#[derive(Clone, Debug)]
pub(super) struct LoginPicker {
    pub(super) list: ListPicker,
    choices: Vec<LoginChoice>,
}

/// The `/models` filter that shows one connection.
fn models_of(connection: &str) -> Effect {
    Effect::ProviderOverview {
        query: Some(format!("{connection}:")),
    }
}

impl TerminalCore {
    /// Why a prompt cannot be sent for lack of a model. The loop supplies the
    /// session port's answer before each input.
    pub fn set_model_missing(&mut self, reason: Option<String>) {
        self.model_missing = reason;
    }

    /// The open `/login` list, for focused tests.
    pub fn login_list(&self) -> Option<&ListPicker> {
        self.login_picker.as_ref().map(|picker| &picker.list)
    }

    /// With no model, keep the draft where it is and offer to connect one.
    pub(super) fn hold_for_model(&mut self) -> Option<Vec<Effect>> {
        match self.model_missing.clone() {
            Some(reason) => Some(self.held_for_model(&reason)),
            None => {
                self.awaiting_model = false;
                None
            }
        }
    }

    /// A prompt is waiting for a model: say why and open the `/login` list.
    pub(super) fn held_for_model(&mut self, reason: &str) -> Vec<Effect> {
        self.awaiting_model = true;
        self.post_notice(
            format!("{reason} · your draft is kept"),
            NoticeLevel::Warning,
        );
        vec![
            Effect::ProviderLogin {
                arguments: Vec::new(),
            },
            self.live(),
        ]
    }

    /// A model is in use. If a prompt was held back for one, say that it is
    /// still to be sent; Mote never sends it by itself.
    pub(super) fn model_ready(&mut self, message: String) -> String {
        self.model_missing = None;
        if std::mem::take(&mut self.awaiting_model) && !self.composer.draft().is_empty() {
            format!("{message} · press Enter to send")
        } else {
            message
        }
    }

    pub(super) fn open_login_list(&mut self, mut choices: Vec<LoginChoice>) {
        // What works already comes first.
        choices.sort_by_key(|choice| choice.connected.is_none());
        let rows = choices
            .iter()
            .map(|choice| ListRow {
                id: choice.connection.clone(),
                title: choice.title.clone(),
                detail: match &choice.connected {
                    Some(how) => format!("{how} · {}", choice.detail),
                    None => choice.detail.clone(),
                },
                preview: String::new(),
                disabled: None,
            })
            .collect();
        self.login_picker = Some(LoginPicker {
            list: ListPicker::new(
                "Connect a provider",
                "Enter choose · Esc close · your own endpoints go in connections.json",
                "nothing to connect",
                rows,
                String::new(),
            ),
            choices,
        });
    }

    pub(super) fn on_connected(
        &mut self,
        connection: &str,
        message: String,
        model: Option<String>,
    ) -> Vec<Effect> {
        self.post_notice(message, NoticeLevel::Info);
        match model {
            Some(model) => {
                if self.awaiting_model {
                    let ready = self.model_ready(format!("connected: {model}"));
                    self.post_notice(ready, NoticeLevel::Info);
                }
                vec![Effect::EffortRefresh, self.live()]
            }
            None => vec![models_of(connection), self.live()],
        }
    }

    pub(super) fn on_login_list_input(&mut self, input: InputEvent) -> Vec<Effect> {
        let Some(picker) = &mut self.login_picker else {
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
            InputEvent::Home => list.select_first(),
            InputEvent::End => list.select_last(),
            InputEvent::Enter => {
                let Some(row) = list.selected_row() else {
                    return Vec::new();
                };
                let connection = row.id.clone();
                let connected = picker
                    .choices
                    .iter()
                    .any(|choice| choice.connection == connection && choice.connected.is_some());
                self.login_picker = None;
                let effect = if connected {
                    models_of(&connection)
                } else {
                    Effect::ProviderLogin {
                        arguments: vec![connection],
                    }
                };
                return vec![effect, self.live()];
            }
            InputEvent::Escape | InputEvent::InterruptKey => self.login_picker = None,
            _ => return Vec::new(),
        }
        vec![self.live()]
    }
}
