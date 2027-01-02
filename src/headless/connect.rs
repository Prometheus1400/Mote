//! Whether a client has a model to send requests to, and connecting one.
//!
//! A route is installed only when its connection has the key or sign-in it
//! needs. Without one a prompt is refused before the session accepts it, so
//! nothing is saved and the caller still has the text. A chosen model that
//! cannot be connected is remembered and tried again, never swapped for
//! another one.

use std::sync::Arc;

use super::{HeadlessCore, ProviderActions};
use crate::contracts::{Fault, NoticeLevel, ResultOf};
use crate::effort::EffortChoice;
use crate::providers::catalog::management::ModelKey;
use crate::session::Session;
use crate::terminal::frontend::picker::{ProviderActionReply, model_label};
use crate::terminal::frontend::render::fault_label;

/// Why there is no route when no model has been chosen.
pub(super) const NO_MODEL: &str = "no model is connected";

/// A chosen model that has no route, and why.
pub(super) struct Unconnected {
    key: ModelKey,
    reason: String,
}

fn not_connected(key: &ModelKey) -> String {
    format!("{} is not connected", key.connection)
}

/// What a failed route preparation says to the user.
fn cause(fault: &Fault) -> String {
    match fault {
        Fault::Model(error) => error
            .message
            .clone()
            .or_else(|| error.code.clone())
            .unwrap_or_else(|| fault_label(fault)),
        Fault::Invalid(message) => message.clone(),
        other => fault_label(other),
    }
}

impl HeadlessCore {
    /// Why a prompt would be refused for lack of a model, once a session is
    /// open. Cheap: it never reads credentials.
    pub fn model_missing(&self) -> Option<String> {
        let state = self.state.lock().unwrap();
        if state.route.is_some() || state.session.is_none() {
            return None;
        }
        Some(
            state
                .unconnected
                .as_ref()
                .map(|unconnected| unconnected.reason.clone())
                .unwrap_or_else(|| NO_MODEL.to_string()),
        )
    }

    /// Tell the user that a message from the plugin `from` could not wake the
    /// agent of `session`: once per session until a model is connected again.
    pub(super) fn tell_waiting(
        &self,
        session: &Arc<Session>,
        epoch: u64,
        from: &str,
        fault: &Fault,
    ) {
        let loaded = {
            let mut state = self.state.lock().unwrap();
            // Another session has other plugins, and its user sent nothing.
            let current = state.session.as_ref();
            if state.shutting_down
                || !current.is_some_and(|current| Arc::ptr_eq(current, session))
                || state.told_waiting.replace(epoch) == Some(epoch)
            {
                return;
            }
            state.loaded.clone()
        };
        let mut text = format!(
            "a message from {from} waits for the next turn · {}",
            fault_label(fault)
        );
        // Some reasons already say what to type.
        if matches!(fault, Fault::NoModel(_)) && !text.contains("/login") {
            text.push_str(" · type /login to connect one");
        }
        if let Some(loaded) = loaded {
            loaded.notice(text, NoticeLevel::Error);
        }
    }

    fn disconnect(&self, key: ModelKey, reason: String) -> Fault {
        let mut state = self.state.lock().unwrap();
        state.route = None;
        state.unconnected = Some(Unconnected {
            key,
            reason: reason.clone(),
        });
        Fault::NoModel(reason)
    }

    /// Install the route of `key`, or remember why it cannot be used.
    pub(super) async fn connect(
        &self,
        actions: &Arc<dyn ProviderActions>,
        key: ModelKey,
    ) -> ResultOf<()> {
        // When the check itself fails, preparing the route says why.
        if !actions.connected(&key).await.unwrap_or(true) {
            let reason = not_connected(&key);
            return Err(self.disconnect(key, reason));
        }
        match actions.prepare_route(&key).await {
            Ok(prepared) => {
                self.install_route(prepared, key);
                Ok(())
            }
            Err(fault) => {
                let reason = format!("cannot use {}: {}", model_label(&key), cause(&fault));
                Err(self.disconnect(key, reason))
            }
        }
    }

    /// Give a session that opened without a route the effort default of the
    /// one connected since.
    async fn settle_effort(&self) -> ResultOf<()> {
        let Some(session) = self.session() else {
            return Ok(());
        };
        if session.effort_state().await?.selected == EffortChoice::ProviderDefault {
            self.restore_session_effort(&session, true, None).await?;
        }
        Ok(())
    }

    /// Check that a request has somewhere to go, connecting the chosen model
    /// if it can be connected by now.
    pub(super) async fn require_model(&self) -> ResultOf<()> {
        let (active, chosen) = {
            let state = self.state.lock().unwrap();
            (
                state.route.as_ref().map(|route| route.key.clone()),
                state.unconnected.as_ref().map(|chosen| chosen.key.clone()),
            )
        };
        let actions = self.provider_actions();
        match (active, chosen, actions) {
            // A route given at launch without a key needs no connection.
            (Some(None), ..) | (Some(_), _, None) => Ok(()),
            (Some(Some(key)), _, Some(actions)) => {
                if actions.connected(&key).await.unwrap_or(true) {
                    Ok(())
                } else {
                    let reason = not_connected(&key);
                    Err(self.disconnect(key, reason))
                }
            }
            (None, Some(key), Some(actions)) => {
                self.connect(&actions, key).await?;
                self.settle_effort().await
            }
            (None, ..) => Err(Fault::NoModel(NO_MODEL.to_string())),
        }
    }

    /// Connect what a sign-in made usable: the chosen model if it is on that
    /// connection, or the saved default when nothing was chosen.
    pub(super) async fn after_login(&self, reply: ProviderActionReply) -> ProviderActionReply {
        match reply {
            ProviderActionReply::Connected {
                connection,
                message,
                ..
            } => {
                let model = self.connect_signed_in(&connection).await;
                ProviderActionReply::Connected {
                    connection,
                    message,
                    model,
                }
            }
            other => other,
        }
    }

    /// The model in use once `connection` has signed in.
    async fn connect_signed_in(&self, connection: &str) -> Option<String> {
        // A running turn keeps its route.
        if let Ok(_op) = self.try_op()
            && let Some(actions) = self.provider_actions()
        {
            let (active, chosen) = {
                let state = self.state.lock().unwrap();
                (
                    state.route.as_ref().and_then(|route| route.key.clone()),
                    state.unconnected.as_ref().map(|chosen| chosen.key.clone()),
                )
            };
            let routed = self.state.lock().unwrap().route.is_some();
            // A route of this connection is prepared again: it may still
            // remember that the connection was signed out.
            let wanted = if routed {
                active.filter(|key| key.connection == connection)
            } else {
                chosen
                    .or_else(|| actions.default_model().ok().flatten())
                    .filter(|key| key.connection == connection)
            };
            if let Some(key) = wanted
                && self.connect(&actions, key).await.is_ok()
            {
                let _ = self.settle_effort().await;
            }
        }
        let state = self.state.lock().unwrap();
        state.route.as_ref().map(|route| match &route.key {
            Some(key) => model_label(key),
            None => format!("{}:{}", route.address.connection, route.address.model),
        })
    }

    /// After a logout, drop a route whose connection has nothing left.
    pub(super) async fn drop_disconnected_route(&self) {
        let Ok(_op) = self.try_op() else {
            // The next prompt checks again.
            return;
        };
        let key = self
            .state
            .lock()
            .unwrap()
            .route
            .as_ref()
            .and_then(|route| route.key.clone());
        if let Some(key) = key
            && let Some(actions) = self.provider_actions()
            && !actions.connected(&key).await.unwrap_or(true)
        {
            let reason = not_connected(&key);
            self.disconnect(key, reason);
        }
    }
}
