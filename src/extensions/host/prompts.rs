//! `mote.history.prompts`: what the user wrote in the saved sessions.

use std::path::PathBuf;
use std::sync::Arc;

use mlua::{Lua, Table};
use serde_json::{Value as JsonValue, json};

use super::{PluginCtx, json_to_lua, runtime_err};
use crate::contracts::{Pending, ResultOf};
use crate::prompt_history::{PromptScope, SavedPrompt};
use crate::terminal::frontend::render::fault_label;

pub type ReadPrompts =
    Arc<dyn Fn(PromptScope) -> Pending<'static, ResultOf<Vec<SavedPrompt>>> + Send + Sync>;

fn failed(message: impl std::fmt::Display) -> mlua::Error {
    runtime_err(format!("mote.history.prompts: {message}"))
}

pub(super) fn install(lua: &Lua, history: &Table, ctx: &Arc<PluginCtx>) -> mlua::Result<()> {
    let c = ctx.clone();
    history.raw_set(
        "prompts",
        lua.create_async_function(move |lua: Lua, opts: Option<Table>| {
            let c = c.clone();
            async move {
                let (session, under) = match &opts {
                    Some(opts) => (
                        opts.get::<Option<bool>>("session")?.unwrap_or(false),
                        opts.get::<Option<String>>("under")?,
                    ),
                    None => (false, None),
                };
                let scope = match (session, under) {
                    (true, Some(_)) => return Err(failed("give `session` or `under`, not both")),
                    (true, None) => PromptScope::Session,
                    (false, Some(folder)) => PromptScope::Under(PathBuf::from(folder)),
                    (false, None) => PromptScope::All,
                };
                let link = c.shared.session_link.lock().unwrap().clone();
                let link = link.ok_or_else(|| failed("no session is open"))?;
                let read = (link.prompts)(scope).await;
                let prompts = read.map_err(|fault| failed(fault_label(&fault)))?;
                let rows: Vec<JsonValue> = prompts
                    .into_iter()
                    .map(|prompt| {
                        let mut row = json!({
                            "text": prompt.text,
                            "directory": prompt.directory,
                        });
                        if let Some(used_at) = prompt.session_used_at {
                            row["used_at"] = json!(used_at);
                        }
                        row
                    })
                    .collect();
                json_to_lua(&lua, &JsonValue::Array(rows))
            }
        })?,
    )
}
