//! Running a `!` command for the terminal: in the open session's directory,
//! while no turn or other operation is under way, then saved as a record
//! unless it is hidden.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::HeadlessCore;
use crate::contracts::{CancelToken, Fault, ResultOf};
use crate::user_shell::{ShellCommand, ShellDone, ShellOutputSink, ShellRecord, ShellResult};

/// Set while a command runs, and cleared however its future ends.
struct Running<'a>(&'a AtomicBool);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl HeadlessCore {
    /// Refuse what would start a turn while a command runs: it holds the
    /// operation guard, and its output belongs before the next prompt.
    pub(super) fn refuse_during_shell(&self) -> ResultOf<()> {
        if self.shell_running.load(Ordering::SeqCst) {
            return Err(Fault::Invalid("a shell command is running".to_string()));
        }
        Ok(())
    }

    /// Run `shell` and reply when it has ended. Fails with [`Fault::Busy`]
    /// while a turn runs, so the user's command and the agent's never change
    /// files at the same time.
    pub async fn run_shell(
        &self,
        shell: ShellCommand,
        cancel: CancelToken,
        sink: ShellOutputSink,
    ) -> ResultOf<ShellDone> {
        let _op = match self.try_op() {
            Ok(guard) => guard,
            // Between turns the driver that just finished may still hold it.
            Err(Fault::Busy) if !self.is_busy() => Arc::clone(&self.op_lock).lock_owned().await,
            Err(fault) => return Err(fault),
        };
        if self.is_busy() {
            return Err(Fault::Busy);
        }
        let session = self.open_session_arc()?;
        self.shell_running.store(true, Ordering::SeqCst);
        let _running = Running(&self.shell_running);
        let (status, output) =
            crate::tools::shell::run_user(&self.directory(), &shell.command, &cancel, Some(sink))
                .await;
        let saved = if shell.hidden {
            Ok(None)
        } else {
            let record = ShellRecord {
                command: shell.command,
                status: status.clone(),
                output: output.clone(),
            };
            match session.append_entry(record.entry()).await {
                Ok(pos) => session.wait_confirmed(pos).await.map(|()| Some(pos)),
                Err(fault) => Err(fault),
            }
        };
        Ok(ShellDone {
            result: ShellResult { status, output },
            saved,
        })
    }
}
