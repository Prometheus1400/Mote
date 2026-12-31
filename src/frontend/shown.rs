//! Another session in place of the open one.
//!
//! The terminal belongs to one Mote, whose plugins, look and keys it uses. A
//! plugin can let it show a second session, such as one that runs in another
//! process: its transcript replaces the open session's, and prompts and
//! interrupts go to it. The open session goes on by itself meanwhile.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::commands::CommandDefinition;
use crate::contracts::{
    CancelToken, ControlReply, EffortStatus, Fault, InvokeOutcome, Page, Pending, PendingInput,
    Pos, QueueChange, ResultOf, SessionId, TurnId, UserText,
};
use crate::extensions::host::Loaded;
use crate::prompt_history::SavedPrompt;
use crate::providers::catalog::management::ModelKey;
use crate::rewind::{RewindTarget, Rewound};
use crate::sanitize::sanitize_text;
use crate::session_list::SessionRow;
use crate::terminal::frontend::picker::{ProviderActionReply, ProviderOverview};
use crate::terminal::frontend::render::fault_label;
use crate::terminal::frontend::session_port::{Attached, SessionAppearance, SessionPort};
use crate::terminal::frontend::styled::{self, Attributes, SemanticToken, Span, StyledLine, Token};
use crate::tools::mcp::hub::{Action as McpAction, Overview as McpOverview, Review as McpReview};
use crate::user_shell::{ShellCommand, ShellDone, ShellOutputSink};

/// How long a session may take to say where it stands. The terminal waits.
const ATTACH_LIMIT: Duration = Duration::from_secs(5);

/// What the terminal calls a session it shows, and how it tells it apart.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShownAs {
    pub title: String,
    /// More about it, such as its model.
    pub detail: Option<String>,
    /// The colour of what sets it apart. The accent colour by default.
    pub token: Option<SemanticToken>,
    /// What an empty composer says.
    pub placeholder: Option<String>,
}

impl ShownAs {
    pub fn token(&self) -> SemanticToken {
        self.token.unwrap_or(SemanticToken::Accent)
    }

    /// Its title and detail, or as much of them as fits.
    fn label(&self, width: usize) -> String {
        let mut label = sanitize_text(&self.title);
        if let Some(detail) = &self.detail {
            label = format!("{label} · {}", sanitize_text(detail));
        }
        styled::truncate_text(&label, width.max(1), true)
    }

    /// A bar over the whole width, right above the composer.
    pub(super) fn bar(&self, width: usize) -> StyledLine {
        let hint = "esc to go back ";
        let room = width.saturating_sub(hint.len() + 2);
        let (label, hint) = match room < MIN_TITLE {
            true => (self.label(width.saturating_sub(1)), ""),
            false => (self.label(room), hint),
        };
        let used = 1 + styled::display_width(&label) + hint.len();
        let space = " ".repeat(width.saturating_sub(used));
        let filled = |text: String, bold| Span {
            attributes: Attributes {
                reverse: true,
                bold,
                ..Attributes::NONE
            },
            ..Span::new(text, Token::from(self.token()))
        };
        StyledLine::new(vec![
            filled(format!(" {label}"), true),
            filled(format!("{space}{hint}"), false),
        ])
    }

    /// The first rows of its transcript.
    pub(super) fn heading(&self, width: usize) -> Vec<StyledLine> {
        let label = self.label(width.saturating_sub(8));
        let used = 4 + styled::display_width(&label);
        let rest = "─".repeat(width.saturating_sub(used));
        let bold = Span {
            attributes: Attributes::bold(),
            ..Span::new(label, Token::from(self.token()))
        };
        let rule = |text: String| Span::new(text, Token::from(self.token()));
        vec![
            StyledLine::new(vec![rule("── ".into()), bold, rule(format!(" {rest}"))]),
            StyledLine::default(),
        ]
    }
}

/// With fewer cells than this for the title, the hint goes.
const MIN_TITLE: usize = 12;

/// A session to show in place of the open one.
pub struct Shown {
    pub session: Arc<dyn SessionPort>,
    pub label: ShownAs,
}

impl Shown {
    /// What to say when it left the screen because attaching to it failed.
    pub(super) fn lost(&self, fault: &Fault) -> String {
        let title = &self.label.title;
        if self.session.ended() {
            return format!("{title} has ended");
        }
        let why = match fault {
            Fault::Invalid(message) => message.clone(),
            fault => fault_label(fault),
        };
        format!("{title} cannot be shown: {why}")
    }
}

/// The open session, and the one shown in its place. What concerns only the
/// transcript goes to the shown one, everything else to the open one.
pub(super) struct Stage<P> {
    open: Arc<P>,
    shown: Mutex<Option<Arc<Shown>>>,
}

impl<P: SessionPort + 'static> Stage<P> {
    pub fn new(open: Arc<P>) -> Stage<P> {
        Stage {
            open,
            shown: Mutex::default(),
        }
    }

    pub fn shown(&self) -> Option<Arc<Shown>> {
        self.shown.lock().unwrap().clone()
    }

    /// Returns whether the next attach reaches another session.
    pub fn show(&self, wanted: Option<Arc<Shown>>) -> bool {
        let mut shown = self.shown.lock().unwrap();
        let same = match (&*shown, &wanted) {
            (Some(shown), Some(wanted)) => Arc::ptr_eq(shown, wanted),
            (None, None) => true,
            _ => false,
        };
        *shown = wanted;
        !same
    }

    fn current(&self) -> Arc<dyn SessionPort> {
        match self.shown() {
            Some(shown) => Arc::clone(&shown.session),
            None => Arc::clone(&self.open) as Arc<dyn SessionPort>,
        }
    }

    /// Run `work` on the open session, unless another one is shown.
    fn only_open<'a, T: Send + 'a>(
        &'a self,
        work: impl FnOnce(&'a P) -> Pending<'a, ResultOf<T>>,
    ) -> Pending<'a, ResultOf<T>> {
        if self.shown().is_some() {
            return Box::pin(async {
                Err(Fault::Invalid(
                    "this belongs to the main conversation; go back to it first".to_string(),
                ))
            });
        }
        work(&self.open)
    }
}

impl<P: SessionPort + 'static> SessionPort for Stage<P> {
    fn attach(&self) -> Pending<'_, ResultOf<Attached>> {
        let Some(shown) = self.shown() else {
            return self.open.attach();
        };
        Box::pin(async move {
            match tokio::time::timeout(ATTACH_LIMIT, shown.session.attach()).await {
                Ok(attached) => attached,
                Err(_) => Err(Fault::Invalid("it does not answer".to_string())),
            }
        })
    }

    fn page(
        &self,
        session: Option<SessionId>,
        through: Pos,
        cursor: Pos,
        limit: usize,
    ) -> Pending<'_, ResultOf<Page>> {
        let current = self.current();
        Box::pin(async move { current.page(session, through, cursor, limit).await })
    }

    fn prompt(&self, text: UserText) -> Pending<'_, ResultOf<ControlReply>> {
        let current = self.current();
        Box::pin(async move { current.prompt(text).await })
    }

    fn steer(&self, turn: TurnId, text: UserText) -> Pending<'_, ResultOf<ControlReply>> {
        let current = self.current();
        Box::pin(async move { current.steer(turn, text).await })
    }

    fn followup(&self, text: UserText) -> Pending<'_, ResultOf<ControlReply>> {
        let current = self.current();
        Box::pin(async move { current.followup(text).await })
    }

    fn interrupt(&self, turn: TurnId) -> Pending<'_, ResultOf<ControlReply>> {
        let current = self.current();
        Box::pin(async move { current.interrupt(turn).await })
    }

    fn ended(&self) -> bool {
        self.current().ended()
    }

    fn retry_turn(&self) -> Pending<'_, ResultOf<ControlReply>> {
        let current = self.current();
        Box::pin(async move { current.retry_turn().await })
    }

    fn run_shell(
        &self,
        shell: ShellCommand,
        cancel: CancelToken,
        sink: ShellOutputSink,
    ) -> Pending<'_, ResultOf<ShellDone>> {
        let current = self.current();
        Box::pin(async move { current.run_shell(shell, cancel, sink).await })
    }

    fn model_missing(&self) -> Option<String> {
        self.current().model_missing()
    }

    fn resume_followups(&self) -> Pending<'_, ResultOf<()>> {
        let current = self.current();
        Box::pin(async move { current.resume_followups().await })
    }

    fn queue(&self) -> Vec<PendingInput> {
        self.current().queue()
    }

    fn change_queue(&self, change: QueueChange) -> Pending<'_, ResultOf<Vec<String>>> {
        let current = self.current();
        Box::pin(async move { current.change_queue(change).await })
    }

    fn session_id(&self) -> Option<SessionId> {
        self.current().session_id()
    }

    fn session_fresh(&self) -> bool {
        self.current().session_fresh()
    }

    fn session_appearance(&self) -> SessionAppearance {
        let open = self.open.session_appearance();
        let Some(shown) = self.shown() else {
            return open;
        };
        let mut appearance = shown.session.session_appearance();
        if appearance.cwd == open.cwd {
            appearance.branch = open.branch;
        }
        appearance
    }

    fn ui_host(&self) -> Option<Arc<Loaded>> {
        self.open.ui_host()
    }

    fn invoke(&self, name: &str, arguments: Vec<String>) -> Pending<'_, ResultOf<InvokeOutcome>> {
        self.open.invoke(name, arguments)
    }

    fn mcp_overview(&self) -> Pending<'_, ResultOf<McpOverview>> {
        self.open.mcp_overview()
    }

    fn mcp_overview_after(&self, seen: McpOverview) -> Pending<'_, ResultOf<McpOverview>> {
        self.open.mcp_overview_after(seen)
    }

    fn mcp_action(
        &self,
        action: McpAction,
        name: String,
        review: Option<McpReview>,
    ) -> Pending<'_, ResultOf<()>> {
        self.open.mcp_action(action, name, review)
    }

    fn command_definitions(&self) -> Pending<'_, ResultOf<Vec<CommandDefinition>>> {
        self.open.command_definitions()
    }

    fn complete_argument(
        &self,
        name: &str,
        prefix: &str,
        preceding: Vec<String>,
    ) -> Pending<'_, ResultOf<Vec<String>>> {
        self.open.complete_argument(name, prefix, preceding)
    }

    fn ui_command(
        &self,
        name: &str,
        arguments: Vec<String>,
        draft: String,
    ) -> Pending<'_, ResultOf<Option<String>>> {
        self.open.ui_command(name, arguments, draft)
    }

    fn save_notice(&self, payload: serde_json::Value) -> Pending<'_, ResultOf<Pos>> {
        self.open.save_notice(payload)
    }

    fn session_rows(&self, all_directories: bool) -> Pending<'_, ResultOf<Vec<SessionRow>>> {
        self.open.session_rows(all_directories)
    }

    fn saved_prompts(&self, all_directories: bool) -> Pending<'_, ResultOf<Vec<SavedPrompt>>> {
        self.open.saved_prompts(all_directories)
    }

    fn take_session_picker(&self) -> Option<String> {
        self.open.take_session_picker()
    }

    fn provider_secret(&self, secret: String) -> Pending<'_, ResultOf<ProviderActionReply>> {
        self.open.provider_secret(secret)
    }

    fn provider_cancel_secret(&self) -> Pending<'_, ResultOf<()>> {
        self.open.provider_cancel_secret()
    }

    fn session_switch(&self, id: SessionId) -> Pending<'_, ResultOf<()>> {
        self.only_open(|open| open.session_switch(id))
    }

    fn session_new(&self, title: Option<String>) -> Pending<'_, ResultOf<()>> {
        self.only_open(|open| open.session_new(title))
    }

    fn session_name(&self, title: Option<String>) -> Pending<'_, ResultOf<String>> {
        self.only_open(|open| open.session_name(title))
    }

    fn session_info(&self) -> Pending<'_, ResultOf<String>> {
        self.only_open(|open| open.session_info())
    }

    fn rewind_targets(&self) -> Pending<'_, ResultOf<Vec<RewindTarget>>> {
        self.only_open(|open| open.rewind_targets())
    }

    fn session_rewind(&self, prompt: Pos) -> Pending<'_, ResultOf<Rewound>> {
        self.only_open(|open| open.session_rewind(prompt))
    }

    fn provider_overview(&self, refresh: bool) -> Pending<'_, ResultOf<ProviderOverview>> {
        self.only_open(|open| open.provider_overview(refresh))
    }

    fn provider_select(&self, key: ModelKey, save_default: bool) -> Pending<'_, ResultOf<String>> {
        self.only_open(|open| open.provider_select(key, save_default))
    }

    fn provider_cycle(&self) -> Pending<'_, ResultOf<String>> {
        self.only_open(|open| open.provider_cycle())
    }

    fn provider_model(&self, arguments: Vec<String>) -> Pending<'_, ResultOf<String>> {
        self.only_open(|open| open.provider_model(arguments))
    }

    fn provider_login(&self, arguments: Vec<String>) -> Pending<'_, ResultOf<ProviderActionReply>> {
        self.only_open(|open| open.provider_login(arguments))
    }

    fn provider_logout(&self, arguments: Vec<String>) -> Pending<'_, ResultOf<String>> {
        self.only_open(|open| open.provider_logout(arguments))
    }

    fn effort_status(&self) -> Pending<'_, ResultOf<EffortStatus>> {
        self.only_open(|open| open.effort_status())
    }

    fn effort_command(&self, arguments: Vec<String>) -> Pending<'_, ResultOf<String>> {
        self.only_open(|open| open.effort_command(arguments))
    }
}

#[cfg(test)]
mod tests {
    /// The names of the methods that follow `start` in `source`.
    fn methods<'a>(source: &'a str, start: &str) -> Vec<&'a str> {
        let (_, body) = source.split_once(start).unwrap();
        let body = body.split_once("\n}\n").unwrap().0;
        body.lines()
            .filter_map(|line| line.strip_prefix("    fn "))
            .map(|line| line.split(['(', '<']).next().unwrap())
            .collect()
    }

    /// The default bodies in the trait refuse, so a method that is not passed
    /// on would compile and never work.
    #[test]
    fn every_method_of_a_session_is_passed_on() {
        let wanted = methods(include_str!("session_port.rs"), "pub trait SessionPort");
        let passed_on = methods(include_str!("shown.rs"), "> SessionPort for Stage<P> {");
        assert!(wanted.len() > 30, "{wanted:?}");
        for name in wanted {
            assert!(passed_on.contains(&name), "{name}");
        }
    }
}
