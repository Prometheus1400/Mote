//! Terminal-facing adapter over the persistent headless lifecycle.

use std::sync::Arc;

use super::{HeadlessCore, PersistentHeadless};
use crate::commands::{CommandDefinition, FrontendInvokeOutcome};
use crate::contracts::{
    CancelToken, ControlReply, EffortStatus, Fault, InvokeOutcome, Pending, PendingInput, Pos,
    QueueChange, ResultOf, SessionId, TurnId, UserText,
};
use crate::prompt_history::SavedPrompt;
use crate::providers::catalog::management::ModelKey;
use crate::rewind::{RewindTarget, Rewound};
use crate::session_list::SessionRow;
use crate::terminal::frontend::picker::{ProviderActionReply, ProviderOverview};
use crate::terminal::frontend::session_port::SessionAppearance;
use crate::terminal::{Attached, ReceiverSource, SessionPort};
use crate::tools::mcp::hub::{Action as McpAction, Overview as McpOverview, Review as McpReview};
use crate::user_shell::{ShellCommand, ShellDone, ShellOutputSink};

/// Production terminal port over the persistent headless.
///
/// `attach`/`page`/`invoke` delegate to the session/registry
/// without holding the operation guard; `prompt` is acknowledged
/// on acceptance and driven by a spawned driver (see
/// `drive_loop`); `steer`/`followup`/`interrupt` are the session's
/// own inbox controls, so unmatched controls error and the
/// terminal keeps the draft. `Arc<PersistentHeadless>` is supplied
/// to `terminal::run_terminal`/`run_real`.
impl SessionPort for PersistentHeadless {
    fn attach(&self) -> Pending<'_, ResultOf<Attached>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move {
            let session = core.open_session_arc()?;
            let attachment = session.attach().await?;
            Ok(Attached {
                snapshot: attachment.snapshot,
                source: Box::new(ReceiverSource(attachment.receiver)),
            })
        })
    }

    fn page(
        &self,
        session: Option<SessionId>,
        through: Pos,
        cursor: Pos,
        limit: usize,
    ) -> Pending<'_, ResultOf<crate::contracts::Page>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move {
            let handle = core.open_session_arc()?;
            handle.page(session, through, cursor, limit).await
        })
    }

    fn invoke(&self, name: &str, arguments: Vec<String>) -> Pending<'_, ResultOf<InvokeOutcome>> {
        let core = Arc::clone(&self.core);
        let name = name.to_string();
        Box::pin(async move { core.invoke_command(&name, arguments).await })
    }

    fn mcp_overview(&self) -> Pending<'_, ResultOf<McpOverview>> {
        Box::pin(async { Ok(self.core.managed_mcp()?.overview().await) })
    }

    fn mcp_overview_after(&self, seen: McpOverview) -> Pending<'_, ResultOf<McpOverview>> {
        Box::pin(async move { Ok(self.core.managed_mcp()?.overview_after(&seen).await) })
    }

    fn mcp_action(
        &self,
        action: McpAction,
        name: String,
        review: Option<McpReview>,
    ) -> Pending<'_, ResultOf<()>> {
        Box::pin(async move {
            let reply = self
                .core
                .managed_mcp()?
                .run_action(action, &name, review.as_ref())
                .await
                .map_err(|error| Fault::Invalid(format!("{error:#}")))?;
            self.core.notice_mcp_reply(reply);
            Ok(())
        })
    }

    fn command_definitions(&self) -> Pending<'_, ResultOf<Vec<CommandDefinition>>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { Ok(core.command_definitions()) })
    }

    fn complete_argument(
        &self,
        name: &str,
        prefix: &str,
        preceding: Vec<String>,
    ) -> Pending<'_, ResultOf<Vec<String>>> {
        let core = Arc::clone(&self.core);
        let name = name.to_string();
        let prefix = prefix.to_string();
        Box::pin(async move {
            core.complete_command_argument(&name, &prefix, preceding)
                .await
        })
    }

    fn ui_command(
        &self,
        name: &str,
        arguments: Vec<String>,
        draft: String,
    ) -> Pending<'_, ResultOf<Option<String>>> {
        let core = Arc::clone(&self.core);
        let name = name.to_string();
        Box::pin(async move {
            match core
                .invoke_frontend_command(&name, arguments, Some(&draft))
                .await?
            {
                FrontendInvokeOutcome::Handled { replacement_draft } => Ok(replacement_draft),
                FrontendInvokeOutcome::MissingArgs => {
                    Err(Fault::Invalid(format!("/{name} needs arguments")))
                }
                FrontendInvokeOutcome::Unavailable => {
                    Err(Fault::Invalid(format!("/{name} unavailable")))
                }
            }
        })
    }

    fn prompt(&self, text: UserText) -> Pending<'_, ResultOf<ControlReply>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.submit_and_drive(text).await })
    }

    fn steer(&self, turn: TurnId, text: UserText) -> Pending<'_, ResultOf<ControlReply>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move {
            let session = core.open_session_arc()?;
            session.steer(turn, text).await
        })
    }

    fn followup(&self, text: UserText) -> Pending<'_, ResultOf<ControlReply>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.port_follow_up(text).await })
    }

    fn retry_turn(&self) -> Pending<'_, ResultOf<ControlReply>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.retry_and_drive().await })
    }

    fn interrupt(&self, turn: TurnId) -> Pending<'_, ResultOf<ControlReply>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move {
            let session = core.open_session_arc()?;
            session.interrupt(turn).await
        })
    }

    fn resume_followups(&self) -> Pending<'_, ResultOf<()>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.port_resume_follow_ups().await })
    }

    fn run_shell(
        &self,
        shell: ShellCommand,
        cancel: CancelToken,
        sink: ShellOutputSink,
    ) -> Pending<'_, ResultOf<ShellDone>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.run_shell(shell, cancel, sink).await })
    }

    fn save_notice(
        &self,
        payload: serde_json::Value,
    ) -> Pending<'_, ResultOf<crate::contracts::Pos>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.open_session_arc()?.record_notice(payload).await })
    }

    fn queue(&self) -> Vec<PendingInput> {
        self.core.port_queue()
    }

    fn change_queue(&self, change: QueueChange) -> Pending<'_, ResultOf<Vec<String>>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.port_change_queue(change).await })
    }

    fn provider_overview(&self, refresh: bool) -> Pending<'_, ResultOf<ProviderOverview>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.provider_overview(refresh).await })
    }

    fn provider_select(&self, key: ModelKey, save_default: bool) -> Pending<'_, ResultOf<String>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.provider_select(key, save_default).await })
    }

    fn provider_cycle(&self) -> Pending<'_, ResultOf<String>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.provider_cycle().await })
    }

    fn effort_status(&self) -> Pending<'_, ResultOf<EffortStatus>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.effort_status().await })
    }

    fn effort_command(&self, arguments: Vec<String>) -> Pending<'_, ResultOf<String>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.effort_command(arguments).await })
    }

    fn provider_model(&self, arguments: Vec<String>) -> Pending<'_, ResultOf<String>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.provider_model(arguments).await })
    }

    fn provider_login(&self, arguments: Vec<String>) -> Pending<'_, ResultOf<ProviderActionReply>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.provider_login(arguments).await })
    }

    fn provider_secret(&self, secret: String) -> Pending<'_, ResultOf<ProviderActionReply>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.provider_secret(secret).await })
    }

    fn provider_cancel_secret(&self) -> Pending<'_, ResultOf<()>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.provider_cancel_secret().await })
    }

    fn provider_logout(&self, arguments: Vec<String>) -> Pending<'_, ResultOf<String>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.provider_logout(arguments).await })
    }

    fn session_id(&self) -> Option<SessionId> {
        HeadlessCore::session_id(&self.core)
    }

    fn ui_host(&self) -> Option<std::sync::Arc<crate::extensions::host::Loaded>> {
        // Delegate to the inherent snapshot accessor: a clone of
        // the installed `Arc<Loaded>` (a fresh identity after any
        // reload/fork/resume), taken without holding the state lock.
        PersistentHeadless::ui_host(self)
    }

    fn session_appearance(&self) -> SessionAppearance {
        HeadlessCore::session_appearance(&self.core)
    }

    fn model_missing(&self) -> Option<String> {
        HeadlessCore::model_missing(&self.core)
    }

    fn session_fresh(&self) -> bool {
        HeadlessCore::session_fresh(&self.core)
    }

    fn session_rows(&self, all_directories: bool) -> Pending<'_, ResultOf<Vec<SessionRow>>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.session_rows(all_directories).await })
    }

    fn saved_prompts(&self, all_directories: bool) -> Pending<'_, ResultOf<Vec<SavedPrompt>>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.saved_prompts(all_directories).await })
    }

    fn session_switch(&self, id: crate::contracts::SessionId) -> Pending<'_, ResultOf<()>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.switch_session(&id).await.map(|_| ()) })
    }

    fn session_new(&self, title: Option<String>) -> Pending<'_, ResultOf<()>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.new_session(title).await.map(|_| ()) })
    }

    fn session_name(&self, title: Option<String>) -> Pending<'_, ResultOf<String>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move {
            match title {
                Some(title) => {
                    let title = core.rename_session(&title).await?;
                    Ok(format!("session named: {title}"))
                }
                None => Ok(match core.session_title().await? {
                    Some(title) => format!("session name: {title}"),
                    None => "this session has no name · /name TEXT sets one".to_string(),
                }),
            }
        })
    }

    fn session_info(&self) -> Pending<'_, ResultOf<String>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.session_info().await })
    }

    fn rewind_targets(&self) -> Pending<'_, ResultOf<Vec<RewindTarget>>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.rewind_targets().await })
    }

    fn session_rewind(&self, prompt: Pos) -> Pending<'_, ResultOf<Rewound>> {
        let core = Arc::clone(&self.core);
        Box::pin(async move { core.rewind(prompt).await })
    }

    fn take_session_picker(&self) -> Option<String> {
        self.core.state.lock().unwrap().session_picker.take()
    }
}
