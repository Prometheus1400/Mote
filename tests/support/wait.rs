//! Bounded waiting for the offline UI tests. Barriers are polled with
//! `yield_now`, never with real sleeps, and the deadlock guard turns a stuck
//! test into a failure instead of a hang.

use std::{future::Future, time::Duration};

pub const DEADLOCK: Duration = Duration::from_secs(60);

pub async fn within<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(DEADLOCK, future)
        .await
        .expect("deadlock guard expired")
}

/// Poll an observable barrier without sleeping.
pub async fn wait_for<F: Fn() -> bool>(condition: F) {
    within(async move {
        while !condition() {
            tokio::task::yield_now().await;
        }
    })
    .await;
}
