use std::sync::Arc;

use crate::contracts::{Observe, ResultOf, Services};
use crate::{agent_loop, session};

pub async fn run_once(text: String, services: Services, observe: Observe) -> ResultOf<()> {
    let session = session::start(services.store.clone(), observe);
    let outcome = run_turn(&session, text, &services).await;
    let shutdown = session.shutdown().await;
    match shutdown {
        Err(fault) => Err(fault),
        Ok(()) => outcome,
    }
}

async fn run_turn(session: &session::Session, text: String, services: &Services) -> ResultOf<()> {
    let (_, through, turn) = session.submit(text).await?;
    let running = agent_loop::run(
        turn,
        through,
        Arc::clone(&services.model),
        Arc::clone(&services.tools),
        Arc::clone(&services.prepare),
    );
    tokio::pin!(running);
    tokio::select! {
        result = &mut running => result,
        fault = session.save_failure() => Err(fault),
    }
}
