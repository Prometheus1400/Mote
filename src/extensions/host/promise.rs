//! `mote.promise`: a value that one callback waits for and another gives, such
//! as a tool that waits for a key press.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use mlua::{Lua, Table, UserData, UserDataMethods, Value};
use tokio::sync::Notify;

use super::{DELAY_MAX_MS, PluginCtx, runtime_err};

struct Promise {
    ctx: Arc<PluginCtx>,
    state: Arc<State>,
}

#[derive(Default)]
struct State {
    value: Mutex<Option<Value>>,
    resolved: Notify,
}

impl State {
    fn value(&self) -> Option<Value> {
        self.value.lock().unwrap().clone()
    }

    async fn wait(&self) -> Value {
        loop {
            // Listen before looking, so a value that comes between is heard.
            let mut resolved = std::pin::pin!(self.resolved.notified());
            resolved.as_mut().enable();
            if let Some(value) = self.value() {
                return value;
            }
            resolved.await;
        }
    }
}

impl UserData for Promise {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("resolve", |_, this, value: Value| {
            let mut slot = this.state.value.lock().unwrap();
            if slot.is_some() {
                return Ok(false);
            }
            *slot = Some(match value {
                Value::Nil => Value::Boolean(true),
                value => value,
            });
            drop(slot);
            this.state.resolved.notify_waiters();
            Ok(true)
        });
        methods.add_method("value", |_, this, ()| {
            Ok(this.state.value().unwrap_or(Value::Nil))
        });
        methods.add_async_method("wait", |_, this, timeout: Option<f64>| async move {
            if !this.ctx.is_committed() {
                return Err(runtime_err(
                    "mote.promise: wait in a callback, not during setup",
                ));
            }
            let state = Arc::clone(&this.state);
            drop(this);
            let Some(ms) = timeout else {
                return Ok(state.wait().await);
            };
            let limit = Duration::from_millis(ms.max(0.0).min(DELAY_MAX_MS as f64) as u64);
            let value = tokio::time::timeout(limit, state.wait()).await;
            Ok(value.unwrap_or(Value::Nil))
        });
    }
}

pub(super) fn install(lua: &Lua, mote: &Table, ctx: &Arc<PluginCtx>) -> mlua::Result<()> {
    let ctx = Arc::clone(ctx);
    mote.raw_set(
        "promise",
        lua.create_function(move |_, ()| {
            Ok(Promise {
                ctx: Arc::clone(&ctx),
                state: Arc::default(),
            })
        })?,
    )
}
