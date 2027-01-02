//! `mote.session`: sessions in other Mote processes, for plugins. The work is
//! in [`crate::clients::json::client`]; this turns it into Lua.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use mlua::{Lua, Table, Value};
use serde_json::{Value as JsonValue, json};

use super::{
    DELAY_MAX_MS, PluginCtx, call_back, exit_json, failure::fault_as, failure::fault_err,
    json_to_lua, runtime_err,
};
use crate::clients::json::client::{self, Client, Ending, Outcome, Program, Told, TurnEnd};
use crate::clients::tui::shown::{Shown, ShownAs};
use crate::clients::tui::styled::SemanticToken;
use crate::contracts::{ControlReply, Fault, LiveEvent, Pending, Pos, ResultOf};

/// What a plugin may choose for a new run. What it leaves out is the same as
/// in the open session.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionRun {
    pub directory: PathBuf,
    /// Folder of the session store.
    pub store: Option<PathBuf>,
    /// A saved session to continue, instead of a new one.
    pub session: Option<String>,
    pub connection: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// Who its agent is, in place of what Mote says.
    pub identity: Option<String>,
}

/// Works out the command line of a run.
pub type SessionPrograms =
    Arc<dyn Fn(SessionRun) -> Pending<'static, ResultOf<Program>> + Send + Sync>;

fn failed(message: impl std::fmt::Display) -> mlua::Error {
    runtime_err(format!("mote.session: {message:#}"))
}

fn refused(fault: &Fault) -> mlua::Error {
    let text = match fault {
        Fault::Busy => "a turn is already running".to_string(),
        Fault::StaleTurn => "no turn is running".to_string(),
        Fault::Invalid(message) => message.clone(),
        fault => fault.short_label(),
    };
    fault_as(fault, format!("mote.session: {text}"))
}

pub(super) fn install(lua: &Lua, mote: &Table, ctx: &Arc<PluginCtx>) -> mlua::Result<()> {
    let table = lua.create_table()?;
    let c = ctx.clone();
    table.raw_set(
        "start",
        lua.create_async_function(move |lua: Lua, spec: Table| {
            let c = c.clone();
            async move { start(&c, &lua, &spec).await }
        })?,
    )?;
    let c = ctx.clone();
    table.raw_set(
        "directory",
        lua.create_function(move |_, ()| {
            let link = c.shared.session_link.lock().unwrap();
            Ok(link
                .as_ref()
                .map(|link| link.directory.display().to_string()))
        })?,
    )?;
    let c = ctx.clone();
    table.raw_set(
        "show_main",
        lua.create_function(move |lua, ()| {
            let order = c.shared.next_show();
            c.shared.show(order, None, c.generation_for(lua));
            Ok(())
        })?,
    )?;
    let c = ctx.clone();
    table.raw_set(
        "shown",
        lua.create_function(move |_, ()| {
            let shown = c.shared.shown.lock().unwrap().1.clone();
            Ok(shown.and_then(|shown| shown.session.session_id()))
        })?,
    )?;
    mote.raw_set("session", table)
}

async fn start(ctx: &Arc<PluginCtx>, lua: &Lua, spec: &Table) -> mlua::Result<SessionHandle> {
    if !ctx.is_committed() {
        return Err(failed("start it from a callback, not during setup"));
    }
    let link = ctx.shared.session_link.lock().unwrap().clone();
    let link = link.ok_or_else(|| failed("no session is open"))?;
    let directory = match spec.get::<Option<String>>("cwd")? {
        Some(cwd) => link.directory.join(cwd),
        None => link.directory.clone(),
    };
    if !directory.is_dir() {
        return Err(failed(format!("no folder {}", directory.display())));
    }
    let on_event = match spec.get::<Value>("on_event")? {
        Value::Nil => None,
        value @ Value::Function(_) => Some(value),
        _ => return Err(failed("`on_event` must be a function")),
    };
    let env = spec.get::<Option<BTreeMap<String, String>>>("env")?;
    let run = SessionRun {
        store: spec
            .get::<Option<String>>("store")?
            .map(|store| link.directory.join(store)),
        session: spec.get("session")?,
        connection: spec.get("connection")?,
        model: spec.get("model")?,
        effort: spec.get("effort")?,
        identity: spec.get("identity")?,
        directory,
    };
    let generation = ctx.generation_for(lua);
    let program = (link.programs)(run)
        .await
        .map_err(|fault| refused(&fault))?;

    let (handle, host) = ctx.live_host().map_err(failed)?;
    let (current, retired) = host.generation_scope();
    if current != generation {
        return Err(fault_err(&Fault::Cancelled));
    }
    let key = (
        ctx.owner.clone(),
        format!("session-{}", ctx.shared.next_id()),
    );
    let shared = Arc::downgrade(&ctx.shared);
    let hears = on_event.is_some();
    let entry = key.clone();
    let listener: client::Listener = Arc::new(move |told| {
        let (handle, shared, key) = (handle.clone(), shared.clone(), entry.clone());
        Box::pin(async move {
            let last = matches!(told, Told::Exit(_));
            let heard = hears
                && call_back(
                    &handle,
                    &shared,
                    &key,
                    generation,
                    "on_event",
                    vec![told_json(told)],
                )
                .await;
            if last && let Some(shared) = shared.upgrade() {
                shared.processes.remove(&key);
            }
            heard
        })
    });
    let callbacks = on_event
        .into_iter()
        .map(|value| ("on_event", value))
        .collect();
    let client = ctx
        .shared
        .processes
        .start(
            key,
            callbacks,
            || client::start(program, env.unwrap_or_default(), retired, listener),
            Client::process,
        )
        .map_err(failed)?;
    Ok(SessionHandle {
        client,
        ctx: Arc::clone(ctx),
    })
}

fn told_json(told: Told) -> JsonValue {
    match told {
        Told::Ready(ready) => {
            let mut value = json!(ready);
            value["type"] = json!("ready");
            value
        }
        Told::Event(event) => {
            let mut value = json!(event);
            if let LiveEvent::Failed { fault, .. } = &event {
                value["error"] = json!(fault.short_label());
            }
            value
        }
        Told::Exit(ending) => {
            let mut value = ending_json(&ending);
            value["type"] = json!("exit");
            value
        }
    }
}

fn ending_json(ending: &Ending) -> JsonValue {
    let mut value = exit_json(ending.exit);
    if let Some(error) = &ending.error {
        value["error"] = json!(error);
    }
    value
}

fn rest_json(last: Option<TurnEnd>, ending: Option<Ending>) -> JsonValue {
    let Some(TurnEnd {
        turn,
        outcome,
        text,
    }) = last
    else {
        return match ending.and_then(|ending| ending.error) {
            Some(error) => json!({ "state": "failed", "error": error }),
            None => json!({ "state": "idle" }),
        };
    };
    let mut value = json!({ "turn": turn, "text": text });
    value["state"] = json!(match outcome {
        Outcome::Completed => "completed",
        Outcome::Interrupted => "interrupted",
        Outcome::Failed(error) => {
            value["error"] = json!(error);
            "failed"
        }
    });
    value
}

/// What `mote.session.start` returns.
struct SessionHandle {
    client: Client,
    ctx: Arc<PluginCtx>,
}

impl mlua::UserData for SessionHandle {
    fn add_fields<F: mlua::UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("pid", |_, this| Ok(this.client.process().pid));
        fields.add_field_method_get("id", |_, this| {
            Ok(this.client.ready().and_then(|ready| ready.session))
        });
        fields.add_field_method_get("connection", |_, this| {
            Ok(this.client.ready().and_then(|ready| ready.connection))
        });
        fields.add_field_method_get("model", |_, this| {
            Ok(this.client.ready().and_then(|ready| ready.model))
        });
    }

    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        // The borrow must not outlast the call, or two waiting callbacks could
        // not share a handle.
        methods.add_async_method("prompt", |_, this, text: String| async move {
            let client = this.client.clone();
            drop(this);
            match client
                .prompt(text.into())
                .await
                .map_err(|fault| refused(&fault))?
            {
                ControlReply::Started(turn) => Ok(Some(turn)),
                _ => Ok(None),
            }
        });
        methods.add_async_method("follow_up", |_, this, text: String| async move {
            let client = this.client.clone();
            drop(this);
            client
                .follow_up(text.into())
                .await
                .map_err(|fault| refused(&fault))?;
            Ok(())
        });
        methods.add_async_method("steer", |_, this, text: String| async move {
            let client = this.client.clone();
            drop(this);
            client
                .steer(text.into())
                .await
                .map_err(|fault| refused(&fault))?;
            Ok(())
        });
        methods.add_async_method("interrupt", |_, this, ()| async move {
            let client = this.client.clone();
            drop(this);
            client.interrupt().await.map_err(|fault| refused(&fault))
        });
        methods.add_async_method("read", |lua, this, (first, last): (Pos, Pos)| async move {
            let client = this.client.clone();
            drop(this);
            let records = client
                .read(first, last)
                .await
                .map_err(|fault| refused(&fault))?;
            json_to_lua(&lua, &json!(records))
        });
        methods.add_async_method("wait", |lua, this, timeout: Option<f64>| async move {
            let client = this.client.clone();
            drop(this);
            let last = match timeout {
                None => client.wait().await,
                Some(ms) => {
                    let limit = Duration::from_millis(ms.max(0.0).min(DELAY_MAX_MS as f64) as u64);
                    match tokio::time::timeout(limit, client.wait()).await {
                        Ok(last) => last,
                        Err(_) => return Ok(Value::Nil),
                    }
                }
            };
            json_to_lua(&lua, &rest_json(last, client.ending()))
        });
        methods.add_method("show", |lua, this, opts: Option<Table>| {
            let field = |name: &str| match &opts {
                Some(opts) => opts.get::<Option<String>>(name),
                None => Ok(None),
            };
            let title = field("title")?;
            let token = match field("token")? {
                Some(token) => Some(
                    SemanticToken::from_name(&token)
                        .ok_or_else(|| runtime_err(format!("show: there is no token '{token}'")))?,
                ),
                None => None,
            };
            let (detail, placeholder) = (field("detail")?, field("placeholder")?);
            let generation = this.ctx.generation_for(lua);
            let shared = Arc::clone(&this.ctx.shared);
            let client = this.client.clone();
            let session = Arc::new(client.viewer());
            let order = shared.next_show();
            // The terminal waits while it attaches, so it hears of the session
            // when there is something to attach to.
            tokio::spawn(async move {
                if let Ok(ready) = client.opened().await {
                    let label = ShownAs {
                        title: title.or(ready.session).unwrap_or_default(),
                        detail,
                        token,
                        placeholder,
                    };
                    shared.show(order, Some(Arc::new(Shown { session, label })), generation);
                }
            });
            Ok(())
        });
        methods.add_method("finish", |_, this, ()| {
            this.client.finish();
            Ok(())
        });
        methods.add_method("exit", |lua, this, ()| match this.client.ending() {
            Some(ending) => json_to_lua(lua, &ending_json(&ending)),
            None => Ok(Value::Nil),
        });
        methods.add_async_method("stop", |lua, this, ()| async move {
            let client = this.client.clone();
            drop(this);
            match client.stop().await {
                Some(ending) => json_to_lua(&lua, &ending_json(&ending)),
                None => Ok(Value::Nil),
            }
        });
    }
}
