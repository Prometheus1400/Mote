//! `mote.queue`: the messages that wait to be sent, for plugins. They belong
//! to the session on screen, which another one can stand in for
//! ([`crate::terminal::frontend::shown`]).

use std::sync::Arc;

use mlua::{Lua, Table};
use serde_json::json;

use super::{PluginCtx, json_to_lua, runtime_err};
use crate::contracts::{Fault, Pending, PendingInput, QueueChange, QueueId, ResultOf};
use crate::terminal::frontend::render::fault_label;

pub type ChangeQueue =
    Arc<dyn Fn(QueueChange) -> Pending<'static, ResultOf<Vec<String>>> + Send + Sync>;

fn failed(message: impl std::fmt::Display) -> mlua::Error {
    runtime_err(format!("mote.queue: {message}"))
}

fn waiting(ctx: &PluginCtx) -> Vec<PendingInput> {
    let shown = ctx.shared.shown.lock().unwrap().1.clone();
    if let Some(shown) = shown {
        return shown.session.queue();
    }
    let link = ctx.shared.session_link.lock().unwrap().clone();
    link.map(|link| (link.queue)()).unwrap_or_default()
}

async fn change(ctx: &PluginCtx, change: QueueChange) -> mlua::Result<Vec<String>> {
    let shown = ctx.shared.shown.lock().unwrap().1.clone();
    let changed = match shown {
        Some(shown) => shown.session.change_queue(change).await,
        None => {
            let link = ctx.shared.session_link.lock().unwrap().clone();
            let link = link.ok_or_else(|| failed("no session is open"))?;
            (link.change_queue)(change).await
        }
    };
    changed.map_err(|fault| match fault {
        Fault::Invalid(message) => failed(message),
        fault => failed(fault_label(&fault)),
    })
}

pub(super) fn install(lua: &Lua, mote: &Table, ctx: &Arc<PluginCtx>) -> mlua::Result<()> {
    let table = lua.create_table()?;
    let c = ctx.clone();
    table.raw_set(
        "list",
        lua.create_function(move |lua, ()| json_to_lua(lua, &json!(waiting(&c))))?,
    )?;
    type Named = (&'static str, fn(Vec<QueueId>) -> QueueChange);
    let named: [Named; 3] = [
        ("take", |ids| QueueChange::Take { ids }),
        ("steer", |ids| QueueChange::Steer { ids }),
        ("send", |ids| QueueChange::Send { ids }),
    ];
    for (name, make) in named {
        let c = ctx.clone();
        table.raw_set(
            name,
            lua.create_async_function(move |_, ids: Option<Vec<QueueId>>| {
                let c = c.clone();
                async move {
                    let all = || waiting(&c).iter().map(|item| item.id).collect();
                    let texts = change(&c, make(ids.unwrap_or_else(all))).await?;
                    Ok((name == "take").then_some(texts))
                }
            })?,
        )?;
    }
    let c = ctx.clone();
    table.raw_set(
        "move",
        lua.create_async_function(move |_, (id, to): (QueueId, usize)| {
            let c = c.clone();
            async move {
                let to = to.checked_sub(1);
                let to = to.ok_or_else(|| failed("places are counted from 1"))?;
                change(&c, QueueChange::Move { id, to }).await.map(|_| ())
            }
        })?,
    )?;
    mote.raw_set("queue", table)
}
