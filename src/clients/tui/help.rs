use crate::clients::tui::composer::normalize_key;
use crate::clients::tui::input::{EXTERNAL_EDITOR_KEY, NEWLINE_KEY};
use crate::commands::{CommandDefinition, CommandTarget};
use crate::contracts::{ActionScope, ViewActionRegistration};

/// The focused surface `/help` describes. Contextual shortcuts are the
/// global bindings plus local bindings that match a focused view; the
/// modal pickers consume direct control keys before actions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HelpFocus {
    Composer,
    View { owner: String, view_id: String },
    ThemePicker,
    ModelPicker,
}

impl HelpFocus {
    pub fn composer() -> Self {
        HelpFocus::Composer
    }

    pub fn view(owner: impl Into<String>, view_id: impl Into<String>) -> Self {
        HelpFocus::View {
            owner: owner.into(),
            view_id: view_id.into(),
        }
    }

    pub fn label(&self) -> String {
        match self {
            HelpFocus::Composer => "composer".to_string(),
            HelpFocus::View { owner, view_id } => format!("view {owner}/{view_id}"),
            HelpFocus::ThemePicker => "theme picker".to_string(),
            HelpFocus::ModelPicker => "model picker".to_string(),
        }
    }

    fn accepts_shortcut_actions(&self) -> bool {
        matches!(self, HelpFocus::Composer | HelpFocus::View { .. })
    }

    fn matches_view(&self, owner: &str, view_id: Option<&str>) -> bool {
        match self {
            HelpFocus::View {
                owner: focused_owner,
                view_id: focused_view,
            } => {
                focused_owner == owner
                    && match view_id {
                        None => true,
                        Some(view_id) => view_id == focused_view,
                    }
            }
            _ => false,
        }
    }
}

/// One registered action as shown by `/help`. `key` is the normalized
/// binding text; `contextual` says it applies on the described focus
/// surface; `tied` means another applicable binding shares the key and
/// dispatch would warn and invoke neither (decision 0052).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HelpAction {
    pub owner: String,
    pub action: String,
    pub key: Option<String>,
    pub scope: ActionScope,
    pub view_id: Option<String>,
    pub contextual: bool,
    pub tied: bool,
}

impl HelpAction {
    pub fn label(&self) -> String {
        match &self.view_id {
            Some(view_id) => format!("{}.{} [view {view_id}]", self.owner, self.action),
            None => format!("{}.{}", self.owner, self.action),
        }
    }
}

/// One keyboard control on a focus surface, named by its normalized key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HelpControl {
    pub key: String,
    pub description: String,
}

impl HelpControl {
    fn new(key: &str, description: &str) -> Self {
        HelpControl {
            key: key.to_string(),
            description: description.to_string(),
        }
    }
}

/// Generated `/help` content: selected commands, annotated actions and
/// focus-specific keyboard controls. Rendering is deterministic and the
/// action list is sorted independently of registration/load order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HelpReport {
    pub focus: HelpFocus,
    pub commands: Vec<CommandDefinition>,
    pub actions: Vec<HelpAction>,
    pub controls: Vec<HelpControl>,
}

impl HelpReport {
    /// Plain lines for transcript/commit output. Styled presentation is
    /// layered by the frontend from these role-free strings.
    pub fn lines(&self) -> Vec<String> {
        let mut lines = vec![format!("focus: {}", self.focus.label()), String::new()];
        lines.push("keyboard:".to_string());
        for control in &self.controls {
            lines.push(format!("  {} — {}", control.key, control.description));
        }
        lines.push(String::new());
        lines.push("shortcuts here:".to_string());
        let contextual: Vec<&HelpAction> = self
            .actions
            .iter()
            .filter(|action| action.contextual && action.key.is_some())
            .collect();
        if contextual.is_empty() {
            lines.push("  (none)".to_string());
        } else {
            for action in contextual {
                let key = action.key.as_deref().unwrap_or("");
                let mut notes = vec![scope_label(action.scope)];
                if action.tied {
                    notes.push("tied: no action invoked");
                }
                lines.push(format!(
                    "  {key} — {} ({})",
                    action.label(),
                    notes.join(", ")
                ));
            }
        }
        let other: Vec<&HelpAction> = self
            .actions
            .iter()
            .filter(|action| !action.contextual || action.key.is_none())
            .collect();
        if !other.is_empty() {
            lines.push(String::new());
            lines.push("actions:".to_string());
            for action in other {
                let notes = if action.contextual {
                    "unbound".to_string()
                } else {
                    format!("{}, not active on this focus", scope_label(action.scope))
                };
                lines.push(format!("  {} — {}", action.label(), notes));
            }
        }
        lines.push(String::new());
        lines.push("commands:".to_string());
        for command in &self.commands {
            let mut suffix = String::new();
            if command.required_args > 0 {
                suffix.push_str(&format!(" (needs {} argument(s))", command.required_args));
            }
            if command.target == CommandTarget::Frontend {
                suffix.push_str(" [ui]");
            }
            lines.push(format!(
                "  /{} — {}{}",
                command.name, command.description, suffix
            ));
        }
        lines
    }
}

fn scope_label(scope: ActionScope) -> &'static str {
    match scope {
        ActionScope::Local => "local",
        ActionScope::Global => "global",
    }
}

fn normalized_shortcut(shortcut: Option<&str>) -> Option<String> {
    shortcut
        .map(normalize_key)
        .filter(|normalized| !normalized.is_empty())
}

fn help_controls(focus: &HelpFocus) -> Vec<HelpControl> {
    match focus {
        HelpFocus::Composer => vec![
            HelpControl::new(
                "enter",
                "submit the draft; focused component, editor and menu bindings run first",
            ),
            HelpControl::new(NEWLINE_KEY, "insert a newline (LF); Enter or CR submits"),
            HelpControl::new(
                "shift+enter",
                "insert a newline in terminals that report the key",
            ),
            HelpControl::new(
                "\\ then enter",
                "replace the backslash before the cursor with a newline",
            ),
            HelpControl::new("alt+enter", "submit as a follow-up"),
            HelpControl::new(
                "!command",
                "run a shell command; the model sees it with your next message",
            ),
            HelpControl::new(
                "!!command",
                "run a shell command the model never sees; a leading space sends ! as text",
            ),
            HelpControl::new(
                EXTERNAL_EDITOR_KEY,
                "edit the draft in $VISUAL or $EDITOR, unless a global external-editor action is registered",
            ),
            HelpControl::new("tab", "complete or move through an open menu"),
            HelpControl::new(
                "up",
                "move up one line, or previous item in an open menu; on the first line, recall the previous prompt",
            ),
            HelpControl::new(
                "down",
                "move down one line, or next item in an open menu; on the last line, return toward your draft",
            ),
            HelpControl::new(
                "ctrl+r",
                "search earlier prompts, unless a global search-history action is registered",
            ),
            HelpControl::new(
                "escape",
                "dismiss an open menu, otherwise interrupt an active turn or stop a ! command and keep the draft, otherwise clear the draft; twice on an empty draft opens /rewind",
            ),
            HelpControl::new(
                "ctrl+c",
                "interrupt an active turn or stop a ! command, otherwise clear the draft, otherwise quit when pressed twice",
            ),
            HelpControl::new(
                "ctrl+o",
                "expand or collapse tool output in the transcript (also f2)",
            ),
            HelpControl::new("ctrl+t", "show or hide provider thinking in the transcript"),
            HelpControl::new("backspace", "delete before the cursor"),
            HelpControl::new("delete", "delete at the cursor"),
            HelpControl::new(
                "ctrl+d",
                "delete at the cursor; leave Mote when the draft is empty and no turn runs, pressed twice if messages are queued",
            ),
            HelpControl::new("left", "move the cursor left (also ctrl+b)"),
            HelpControl::new("right", "move the cursor right (also ctrl+f)"),
            HelpControl::new("home", "move to the start of the line (also ctrl+a)"),
            HelpControl::new("end", "move to the end of the line (also ctrl+e)"),
            HelpControl::new("ctrl+home", "move to the start of the draft"),
            HelpControl::new("ctrl+end", "move to the end of the draft"),
            HelpControl::new("alt+left", "move back one word (also ctrl+left, alt+b)"),
            HelpControl::new(
                "alt+right",
                "move forward one word (also ctrl+right, alt+f)",
            ),
            HelpControl::new(
                "ctrl+w",
                "delete back to the previous space, such as a whole path",
            ),
            HelpControl::new(
                "alt+backspace",
                "delete back one word (also ctrl+backspace)",
            ),
            HelpControl::new(
                "alt+d",
                "delete forward one word (also alt+delete, ctrl+delete)",
            ),
            HelpControl::new("ctrl+u", "delete to the start of the line"),
            HelpControl::new("ctrl+k", "delete to the end of the line"),
            HelpControl::new("ctrl+y", "insert the last deleted word or line"),
            HelpControl::new("ctrl+-", "undo the last edit (also ctrl+_)"),
            HelpControl::new("alt+-", "redo the last undone edit (also alt+_)"),
        ],
        HelpFocus::View { .. } => vec![
            HelpControl::new(
                "escape",
                "return focus to the composer when no local or global shortcut handles it",
            ),
            HelpControl::new(
                "enter",
                "send direct input to the focused view after local shortcuts",
            ),
        ],
        HelpFocus::ThemePicker => vec![
            HelpControl::new("printable characters", "filter themes"),
            HelpControl::new("backspace", "edit the filter"),
            HelpControl::new("delete", "edit the filter"),
            HelpControl::new("up", "previous theme"),
            HelpControl::new("down", "next theme"),
            HelpControl::new("pageup", "previous page of themes"),
            HelpControl::new("pagedown", "next page of themes"),
            HelpControl::new("home", "first theme"),
            HelpControl::new("end", "last theme"),
            HelpControl::new("enter", "save the selected theme"),
            HelpControl::new("escape", "cancel preview and restore the prior theme"),
            HelpControl::new("ctrl+c", "cancel preview and restore the prior theme"),
        ],
        HelpFocus::ModelPicker => vec![
            HelpControl::new("printable characters", "filter models"),
            HelpControl::new("backspace", "edit the filter"),
            HelpControl::new("delete", "edit the filter"),
            HelpControl::new("up", "previous model"),
            HelpControl::new("down", "next model"),
            HelpControl::new("pageup", "previous page of models"),
            HelpControl::new("pagedown", "next page of models"),
            HelpControl::new("home", "first model"),
            HelpControl::new("end", "last model"),
            HelpControl::new("enter", "save the selected model as default"),
            HelpControl::new("ctrl+s", "save the selected model as default"),
            HelpControl::new(
                "ctrl+p",
                "close the picker, cycle provider, and save as default",
            ),
            HelpControl::new("escape", "dismiss the picker and the submitted command"),
            HelpControl::new("ctrl+c", "dismiss the picker and the submitted command"),
        ],
    }
}

/// Build `/help` from the selected command definitions and all
/// registered actions for one focus surface. Ties are reported rather
/// than resolved by registration order, matching shortcut dispatch.
pub fn help_report(
    definitions: &[CommandDefinition],
    actions: &[ViewActionRegistration],
    focus: HelpFocus,
) -> HelpReport {
    let mut commands = definitions.to_vec();
    commands.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.owner.cmp(&b.owner)));

    let mut help_actions: Vec<HelpAction> = actions
        .iter()
        .map(|registration| {
            let key = normalized_shortcut(registration.shortcut.as_deref());
            let contextual = match registration.scope {
                ActionScope::Global => focus.accepts_shortcut_actions(),
                ActionScope::Local => {
                    focus.matches_view(&registration.owner, registration.view_id.as_deref())
                }
            };
            HelpAction {
                owner: registration.owner.clone(),
                action: registration.action_name.clone(),
                key,
                scope: registration.scope,
                view_id: registration.view_id.clone(),
                contextual,
                tied: false,
            }
        })
        .collect();

    for index in 0..help_actions.len() {
        let action = &help_actions[index];
        let Some(key) = action.key.as_deref() else {
            continue;
        };
        let tied = help_actions.iter().enumerate().any(|(other_index, other)| {
            if other_index == index || other.scope != action.scope {
                return false;
            }
            if other.key.as_deref() != Some(key) {
                return false;
            }
            match action.scope {
                ActionScope::Global => true,
                ActionScope::Local if action.contextual && other.contextual => true,
                ActionScope::Local => {
                    action.owner == other.owner && action.view_id == other.view_id
                }
            }
        });
        help_actions[index].tied = tied;
    }

    help_actions.sort_by(|a, b| {
        b.contextual
            .cmp(&a.contextual)
            .then_with(|| {
                let rank = |scope| match scope {
                    ActionScope::Local => 0,
                    ActionScope::Global => 1,
                };
                rank(a.scope).cmp(&rank(b.scope))
            })
            .then_with(|| a.owner.cmp(&b.owner))
            .then_with(|| a.action.cmp(&b.action))
            .then_with(|| a.view_id.cmp(&b.view_id))
            .then_with(|| a.key.cmp(&b.key))
    });

    HelpReport {
        controls: help_controls(&focus),
        focus,
        commands,
        actions: help_actions,
    }
}
