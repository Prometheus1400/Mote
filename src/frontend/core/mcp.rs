//! The searchable server list and the actions on a selected server.

use super::{Effect, NoticeLevel, TerminalCore, fault_label};
use crate::contracts::ResultOf;
use crate::terminal::frontend::input::InputEvent;
use crate::terminal::frontend::list_picker::{ListPicker, ListRow};
use crate::tools::mcp::hub::{Action, Overview, Review, ServerStatus, State};

#[derive(Clone, Debug, PartialEq)]
pub struct ServerAction {
    pub action: Action,
    pub name: String,
    pub review: Option<Review>,
}

pub(super) struct McpPicker {
    id: u64,
    list: ListPicker,
    servers: Vec<ServerStatus>,
    /// The overview on screen.
    seen: Option<Overview>,
    menu: Option<ActionMenu>,
    busy: bool,
}

struct ActionMenu {
    /// `None` for the menu of a configuration error.
    server: Option<usize>,
    list: ListPicker,
    actions: Vec<Option<Action>>,
}

impl McpPicker {
    pub(super) fn list(&self) -> &ListPicker {
        self.menu.as_ref().map_or(&self.list, |menu| &menu.list)
    }

    /// Show what changed by itself, keeping an open menu over its server.
    fn refresh(&mut self, overview: Overview) {
        let menu = self.menu.take();
        let before = std::mem::take(&mut self.servers);
        self.show_overview(overview);
        self.menu = menu.and_then(|mut menu| {
            let Some(index) = menu.server else {
                return Some(menu);
            };
            let old = &before[index];
            let index = self
                .servers
                .iter()
                .position(|server| server.name == old.name)?;
            let new = &self.servers[index];
            if new.state != old.state {
                return Some(ActionMenu::new(index, new));
            }
            menu.server = Some(index);
            Some(menu)
        });
    }

    fn show_overview(&mut self, mut overview: Overview) {
        self.seen = Some(overview.clone());
        let selected = self.list.selected_row().map(|row| row.id.clone());
        overview.servers.sort_by_key(|server| match server.state {
            State::Unapproved | State::NeedsSignIn | State::Failed(_) => 0,
            State::Connecting | State::Connected => 1,
            State::Disabled => 2,
        });
        let rows = overview
            .servers
            .iter()
            .map(server_row)
            .chain(overview.problems.into_iter().map(|problem| ListRow {
                id: String::new(),
                title: "Configuration error".into(),
                detail: String::new(),
                preview: problem,
                disabled: None,
            }))
            .collect();
        self.list = ListPicker::new(
            "MCP servers",
            "↑↓ Move · Enter Open · Esc Close",
            "No MCP servers. Configure them in mcp.json or .mcp.json.",
            rows,
            self.list.query().to_string(),
        )
        .with_preview(4);
        if let Some(id) = selected {
            self.list.select_id(&id);
        }
        self.servers = overview.servers;
        self.menu = None;
    }

    fn open_selection(&mut self) {
        let Some(row) = self.list.selected_row() else {
            return;
        };
        let Some(server) = self.servers.iter().position(|server| server.name == row.id) else {
            self.menu = Some(ActionMenu {
                server: None,
                list: menu("Configuration error", [("Details", row.preview.clone())]),
                actions: vec![None],
            });
            return;
        };
        self.menu = Some(ActionMenu::new(server, &self.servers[server]));
    }
}

fn source_and_target(server: &ServerStatus) -> String {
    let mut text = format!("From {}", server.source);
    if !server.target.is_empty() {
        text.push('\n');
        text.push_str(&server.target);
    }
    if let State::Failed(reason) = &server.state {
        text.push('\n');
        text.push_str(reason);
    }
    text
}

fn server_row(server: &ServerStatus) -> ListRow {
    let detail = match &server.state {
        State::Connecting => "Connecting…".into(),
        State::Connected => {
            let count = server.tools.len();
            format!(
                "Connected · {count} {}",
                if count == 1 { "tool" } else { "tools" }
            )
        }
        State::Unapproved => "Needs approval".into(),
        State::NeedsSignIn => "Needs sign-in".into(),
        State::Failed(_) => "Failed".into(),
        State::Disabled => "Disabled".into(),
    };
    ListRow {
        id: server.name.clone(),
        title: server.name.clone(),
        detail,
        preview: source_and_target(server),
        disabled: None,
    }
}

fn menu<'a>(title: &str, rows: impl IntoIterator<Item = (&'a str, String)>) -> ListPicker {
    let rows = rows
        .into_iter()
        .enumerate()
        .map(|(index, (title, preview))| ListRow {
            id: index.to_string(),
            title: title.to_string(),
            detail: String::new(),
            preview,
            disabled: None,
        })
        .collect();
    ListPicker::new(
        title,
        "↑↓ Move · Enter Choose · Esc Back",
        "",
        rows,
        String::new(),
    )
    .with_detail_preview()
    .without_filter()
}

impl ActionMenu {
    fn new(server: usize, info: &ServerStatus) -> Self {
        let actions: &[(&str, Action)] = match info.state {
            State::Unapproved => &[
                ("Approve and connect", Action::Approve),
                ("Disable", Action::Disable),
            ],
            State::Disabled => &[("Enable", Action::Enable)],
            State::NeedsSignIn => &[
                ("Sign in", Action::Login),
                ("Reconnect", Action::Reconnect),
                ("Disable", Action::Disable),
            ],
            State::Connecting | State::Failed(_) | State::Connected => &[
                ("Reconnect", Action::Reconnect),
                ("Disable", Action::Disable),
            ],
        };
        let mut actions = actions.to_vec();
        if info.browser_login && info.state != State::NeedsSignIn {
            actions.extend([("Sign in", Action::Login), ("Sign out", Action::Logout)]);
        }
        let detail = source_and_target(info);
        let mut rows: Vec<_> = actions
            .iter()
            .map(|&(title, action)| {
                let preview = if action == Action::Approve {
                    let entry = info
                        .review
                        .as_ref()
                        .expect("unapproved servers have a declaration")
                        .entry();
                    let json =
                        serde_json::to_string_pretty(entry).expect("JSON value is serializable");
                    format!("From {}\n{json}", info.source)
                } else {
                    detail.clone()
                };
                (title, preview)
            })
            .collect();
        if !info.tools.is_empty() {
            rows.push(("Tools", info.tools.join("\n")));
        }
        Self {
            server: Some(server),
            list: menu(&info.name, rows),
            actions: actions
                .into_iter()
                .map(|(_, action)| Some(action))
                .chain([None])
                .collect(),
        }
    }
}

impl TerminalCore {
    pub(super) fn open_mcp_picker(&mut self) -> Vec<Effect> {
        self.mcp_picker_id = self.mcp_picker_id.wrapping_add(1);
        let id = self.mcp_picker_id;
        self.mcp_picker = Some(McpPicker {
            id,
            list: ListPicker::new(
                "MCP servers",
                "Esc Close",
                "Loading servers…",
                Vec::new(),
                String::new(),
            ),
            servers: Vec::new(),
            seen: None,
            menu: None,
            busy: true,
        });
        vec![Effect::McpPicker { id, action: None }, self.live()]
    }

    pub fn on_mcp_picker_reply(
        &mut self,
        id: u64,
        action: ResultOf<()>,
        overview: ResultOf<Overview>,
    ) -> Vec<Effect> {
        if let Err(fault) = action {
            self.post_notice(fault_label(&fault), NoticeLevel::Error);
        }
        if let Some(picker) = self.mcp_picker.as_mut().filter(|picker| picker.id == id) {
            picker.busy = false;
            match overview {
                Ok(overview) => picker.show_overview(overview),
                Err(fault) => {
                    self.mcp_picker = None;
                    self.post_notice(fault_label(&fault), NoticeLevel::Error);
                }
            }
        }
        vec![self.live()]
    }

    /// The open picker and what it shows, while a server on it connects.
    pub fn mcp_picker_connecting(&self) -> Option<(u64, Overview)> {
        let picker = self.mcp_picker.as_ref().filter(|picker| !picker.busy)?;
        let seen = picker.seen.as_ref()?;
        seen.servers
            .iter()
            .any(|server| server.state == State::Connecting)
            .then(|| (picker.id, seen.clone()))
    }

    pub fn on_mcp_picker_change(&mut self, id: u64, overview: ResultOf<Overview>) -> Vec<Effect> {
        let picker = self
            .mcp_picker
            .as_mut()
            .filter(|picker| picker.id == id && !picker.busy);
        match (picker, overview) {
            (Some(picker), Ok(overview)) => {
                picker.refresh(overview);
                vec![self.live()]
            }
            _ => Vec::new(),
        }
    }

    pub(super) fn on_mcp_picker_input(&mut self, input: InputEvent) -> Vec<Effect> {
        let Some(picker) = &mut self.mcp_picker else {
            return Vec::new();
        };
        let filtering = picker.menu.is_none();
        let list = picker
            .menu
            .as_mut()
            .map_or(&mut picker.list, |menu| &mut menu.list);
        match input {
            InputEvent::Resize { width, height } => {
                self.width = width.max(1);
                self.height = height.max(1);
                return vec![
                    Effect::Resize {
                        width: self.width,
                        height: self.height,
                    },
                    self.live(),
                ];
            }
            InputEvent::Char(c) if filtering => list.push_query(&c.to_string()),
            InputEvent::Paste(text) if filtering => list.push_query(&text),
            InputEvent::Backspace | InputEvent::Delete if filtering => list.pop_query(),
            InputEvent::Up => list.move_selection(-1),
            InputEvent::Down => list.move_selection(1),
            InputEvent::PageUp => list.move_selection(-10),
            InputEvent::PageDown => list.move_selection(10),
            InputEvent::Home => list.select_first(),
            InputEvent::End => list.select_last(),
            InputEvent::Key(stroke) if stroke.key == "shift+up" => list.scroll_preview(false),
            InputEvent::Key(stroke) if stroke.key == "shift+down" => list.scroll_preview(true),
            InputEvent::Enter if !picker.busy => {
                if let Some(menu) = &picker.menu {
                    let action = menu
                        .list
                        .selected_row()
                        .and_then(|row| row.id.parse::<usize>().ok())
                        .and_then(|index| menu.actions.get(index))
                        .copied()
                        .flatten();
                    let Some(action) = action else {
                        return Vec::new();
                    };
                    let Some(index) = menu.server else {
                        return Vec::new();
                    };
                    let server = &picker.servers[index];
                    let request = ServerAction {
                        action,
                        name: server.name.clone(),
                        review: server.review.clone().filter(|_| action == Action::Approve),
                    };
                    let id = picker.id;
                    picker.busy = true;
                    if action == Action::Login {
                        self.mcp_picker = None;
                    } else if let Some(menu) = &mut picker.menu {
                        menu.list.set_title(format!("{} · Working…", request.name));
                    }
                    return vec![
                        Effect::McpPicker {
                            id,
                            action: Some(request),
                        },
                        self.live(),
                    ];
                }
                picker.open_selection();
            }
            InputEvent::Escape => {
                if picker.menu.take().is_none() {
                    self.mcp_picker = None;
                }
            }
            InputEvent::InterruptKey => self.mcp_picker = None,
            _ => return Vec::new(),
        }
        vec![self.live()]
    }
}
