//! `/retry`: a turn on the saved history, for the headless client and the
//! terminal port.

use super::*;

impl HeadlessCore {
    /// Ask the model again for the unanswered end of history and drive the
    /// turn to completion. No user message is added, and no finished tool
    /// runs again.
    pub async fn retry(&self) -> ResultOf<()> {
        let op = self.try_op()?;
        let (session, pending) = self.start_retry().await?;
        self.drive_loop(op, session, pending).await
    }

    /// Port `retry_turn`: acknowledge once the turn is accepted and drive it
    /// in the background.
    pub(super) async fn retry_and_drive(&self) -> ResultOf<ControlReply> {
        self.refuse_during_shell()?;
        let op = match self.try_op() {
            Ok(guard) => guard,
            Err(Fault::Busy) if !self.is_busy() => Arc::clone(&self.op_lock).lock_owned().await,
            Err(fault) => return Err(fault),
        };
        let (session, pending) = self.start_retry().await?;
        let turn = pending.turn;
        let Some(core) = self.weak_self().and_then(|weak| weak.upgrade()) else {
            return Err(Fault::Invalid(
                "headless is shutting down; accepted turn cannot be driven".to_string(),
            ));
        };
        tokio::spawn(async move {
            let _ = core.drive_loop(op, session, pending).await;
        });
        Ok(ControlReply::Started(turn))
    }

    /// The caller holds the operation guard, so no turn is running.
    async fn start_retry(&self) -> ResultOf<(Arc<Session>, PendingTurn)> {
        let session = self.open_session_arc()?;
        self.require_model().await?;
        // A call the last turn never finished gets its outcome first.
        session.recover_tail().await?;
        let (turn, through, handle) = session.retry_turn().await?;
        let pending = PendingTurn {
            turn,
            through,
            handle,
        };
        Ok((session, pending))
    }
}
