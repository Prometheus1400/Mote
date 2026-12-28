//! `mote.model.list`: the models a request or another session can use.

use std::sync::Arc;

use mlua::{Lua, Table};
use serde_json::{Value as JsonValue, json};

use super::{PluginCtx, json_to_lua, runtime_err};
use crate::contracts::{Pending, ResultOf};
use crate::terminal::frontend::render::fault_label;

/// A model of a connected connection. Accounts never reach Lua.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsableModel {
    pub connection: String,
    pub model: String,
    /// The open session runs on it.
    pub current: bool,
}

pub type ListModels = Arc<dyn Fn() -> Pending<'static, ResultOf<Vec<UsableModel>>> + Send + Sync>;

fn failed(message: impl std::fmt::Display) -> mlua::Error {
    runtime_err(format!("mote.model.list: {message}"))
}

pub(super) fn install(lua: &Lua, model: &Table, ctx: &Arc<PluginCtx>) -> mlua::Result<()> {
    let c = ctx.clone();
    model.raw_set(
        "list",
        lua.create_async_function(move |lua: Lua, ()| {
            let c = c.clone();
            async move {
                let link = c.shared.session_link.lock().unwrap().clone();
                let link = link.ok_or_else(|| failed("no session is open"))?;
                let models = (link.models)().await;
                let models = models.map_err(|fault| failed(fault_label(&fault)))?;
                let rows = models.into_iter().map(|one| {
                    json!({
                        "connection": one.connection,
                        "model": one.model,
                        "current": one.current,
                    })
                });
                json_to_lua(&lua, &JsonValue::Array(rows.collect()))
            }
        })?,
    )
}
