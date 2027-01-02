//! Shell mode: a command the user runs from the composer with `!`.
//!
//! This module holds what the parts that take part must agree on: how a
//! draft is read, how a run is saved and how the model sees it. Running it
//! is `clients::local::shell`; drawing it is `clients::tui::core::shell`.
//!
//! A `!` run is saved as an extension entry owned by [`SHELL_OWNER`], so it
//! is never a tool call and opens no call group. A `!!` run is not saved at
//! all, which is why no request, summary or memory search can contain it.

use std::sync::Arc;

use serde_json::{Value, json};

use crate::contracts::{Entry, ExtensionEntry, Pos, ResultOf, SHELL_KIND, SHELL_OWNER, Status};

/// Sink for output while a command runs. Called from the reading tasks.
pub type ShellOutputSink = Arc<dyn Fn(String) + Send + Sync>;

/// One command typed in the composer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellCommand {
    pub command: String,
    /// `!!`: the model never sees the command or its output.
    pub hidden: bool,
}

impl ShellCommand {
    /// Read a draft. `None` when it is a message: it does not start with `!`.
    /// A leading space therefore sends text that starts with `!`. The command
    /// is empty for `!` or `!!` alone.
    pub fn parse(draft: &str) -> Option<ShellCommand> {
        let rest = draft.strip_prefix('!')?;
        let (rest, hidden) = match rest.strip_prefix('!') {
            Some(rest) => (rest, true),
            None => (rest, false),
        };
        Some(ShellCommand {
            command: rest.trim().to_string(),
            hidden,
        })
    }

    /// The marker the user typed.
    pub fn marker(&self) -> &'static str {
        if self.hidden { "!!" } else { "!" }
    }
}

/// What a run produced. `output` is what the `shell` tool would report: the
/// bounded stdout, a `[stderr]` section and a last line with the exit status
/// or the cancellation.
#[derive(Clone, Debug, PartialEq)]
pub struct ShellResult {
    pub status: Status,
    pub output: String,
}

/// The reply to running a command through the session port.
#[derive(Clone, Debug)]
pub struct ShellDone {
    pub result: ShellResult,
    /// Where the run was saved. `Ok(None)` for `!!`, which is not saved.
    pub saved: ResultOf<Option<Pos>>,
}

/// A saved `!` run.
#[derive(Clone, Debug, PartialEq)]
pub struct ShellRecord {
    pub command: String,
    pub status: Status,
    pub output: String,
}

impl ShellRecord {
    pub fn payload(&self) -> Value {
        json!({
            "command": self.command,
            "status": self.status,
            "output": self.output,
        })
    }

    pub fn entry(&self) -> Entry {
        Entry::Extension(ExtensionEntry {
            owner: SHELL_OWNER.to_string(),
            kind: SHELL_KIND.to_string(),
            payload: self.payload(),
        })
    }

    /// The run saved in `entry`, if it is one.
    pub fn from_entry(entry: &Entry) -> Option<ShellRecord> {
        let Entry::Extension(extension) = entry else {
            return None;
        };
        if extension.owner != SHELL_OWNER || extension.kind != SHELL_KIND {
            return None;
        }
        let text = |key: &str| Some(extension.payload.get(key)?.as_str()?.to_string());
        Some(ShellRecord {
            command: text("command")?,
            status: serde_json::from_value(extension.payload.get("status")?.clone()).ok()?,
            output: text("output")?,
        })
    }

    /// The user message a request carries for this run.
    pub fn model_text(&self) -> String {
        format!(
            "<user_shell_command>\n$ {}\n{}\n</user_shell_command>",
            self.command, self.output
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(draft: &str) -> Option<(String, bool)> {
        ShellCommand::parse(draft).map(|shell| (shell.command, shell.hidden))
    }

    #[test]
    fn a_draft_starting_with_a_bang_is_a_command() {
        assert_eq!(parsed("!ls -a "), Some(("ls -a".into(), false)));
        assert_eq!(parsed("! ls"), Some(("ls".into(), false)));
        assert_eq!(parsed("!!ls"), Some(("ls".into(), true)));
        assert_eq!(parsed("!! ls"), Some(("ls".into(), true)));
        assert_eq!(parsed("!a\nb"), Some(("a\nb".into(), false)));
        assert_eq!(parsed("!"), Some((String::new(), false)));
        assert_eq!(parsed("!! "), Some((String::new(), true)));
        assert_eq!(parsed(" !important"), None, "a space sends it");
        assert_eq!(parsed("hi!"), None);
        assert_eq!(parsed("/help"), None);
    }

    #[test]
    fn a_saved_run_reads_back_and_other_entries_do_not() {
        let record = ShellRecord {
            command: "printf hi".into(),
            status: Status::Failed,
            output: "hi\nexit status: 1".into(),
        };
        assert_eq!(
            ShellRecord::from_entry(&record.entry()),
            Some(record.clone())
        );
        assert_eq!(
            record.model_text(),
            "<user_shell_command>\n$ printf hi\nhi\nexit status: 1\n</user_shell_command>"
        );
        let Entry::Extension(mut extension) = record.entry() else {
            unreachable!()
        };
        extension.owner = "plugin".into();
        assert_eq!(
            ShellRecord::from_entry(&Entry::Extension(extension)),
            None,
            "a plugin cannot put words in the user's mouth"
        );
    }
}
