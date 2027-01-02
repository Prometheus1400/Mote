//! `mote.ui.blocked`: what plugins say they wait for the user about. Each wait
//! is a value that Lua closes, and the newest one of the current generation is
//! what the frontend shows.

use std::sync::{Arc, Mutex, Weak};

use mlua::{Lua, MetaMethod, MultiValue, Table, UserData, UserDataMethods, Value};
use tokio::sync::Notify;

use super::{Loaded, PluginCtx, Shared, runtime_err};
use crate::contracts::{Generation, WaitKind};

#[derive(Default)]
pub(super) struct Waits {
    state: Mutex<State>,
    /// A wait opened or closed.
    changed: Notify,
}

#[derive(Default)]
struct State {
    /// Every plugin's setup has run.
    loaded: bool,
    last_id: u64,
    /// The open ones, oldest first.
    open: Vec<Wait>,
    /// What the frontend last took.
    seen: Option<WaitKind>,
}

struct Wait {
    id: u64,
    generation: Generation,
    kind: WaitKind,
}

impl State {
    fn newest(&self, generation: Generation) -> Option<WaitKind> {
        (self.open.iter().rev())
            .find(|wait| wait.generation == generation)
            .map(|wait| wait.kind)
    }
}

impl Waits {
    /// From now on a plugin can wait.
    pub(super) fn loaded(&self) {
        self.state.lock().unwrap().loaded = true;
    }

    fn open(&self, generation: Generation, kind: WaitKind) -> u64 {
        let mut state = self.state.lock().unwrap();
        state.last_id += 1;
        let id = state.last_id;
        state.open.push(Wait {
            id,
            generation,
            kind,
        });
        drop(state);
        self.changed.notify_waiters();
        id
    }

    fn close(&self, id: u64) {
        self.state.lock().unwrap().open.retain(|wait| wait.id != id);
        self.changed.notify_waiters();
    }
}

impl Loaded {
    /// The kind of the newest open wait, which a frontend reports. From now on
    /// [`Loaded::wait_changed`] waits for another.
    pub(crate) fn take_wait(&self) -> Option<WaitKind> {
        let mut state = self.shared.waits.state.lock().unwrap();
        state.seen = state.newest(self.host.generation());
        state.seen
    }

    /// Return `true` when [`Loaded::take_wait`] would give something else
    /// than it gave, and `false` when the generation retires first. Its waits
    /// have ended with it, so there is nothing more to wait for.
    pub(crate) async fn wait_changed(&self) -> bool {
        let (generation, retired) = self.host.generation_scope();
        let mut retirement = std::pin::pin!(retired.cancelled());
        loop {
            // Listen before looking, so a change in between is heard.
            let mut changed = std::pin::pin!(self.shared.waits.changed.notified());
            changed.as_mut().enable();
            if self.host.generation() != generation {
                return false;
            }
            {
                let state = self.shared.waits.state.lock().unwrap();
                if state.newest(generation) != state.seen {
                    return true;
                }
            }
            tokio::select! {
                () = &mut retirement => return false,
                () = changed => {}
            }
        }
    }
}

/// The value that `mote.ui.blocked` returns.
struct Handle {
    shared: Weak<Shared>,
    id: u64,
}

impl Handle {
    fn close(&self) {
        if let Some(shared) = self.shared.upgrade() {
            shared.waits.close(self.id);
        }
    }
}

/// Only for one that no `<close>` holds, which ends when Lua collects it.
impl Drop for Handle {
    fn drop(&mut self) {
        self.close();
    }
}

impl UserData for Handle {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_meta_method(MetaMethod::Close, |_, this, _: MultiValue| {
            this.close();
            Ok(())
        });
    }
}

pub(super) fn install(lua: &Lua, table: &Table, ctx: &Arc<PluginCtx>) -> mlua::Result<()> {
    let ctx = Arc::clone(ctx);
    table.raw_set(
        "blocked",
        lua.create_function(move |lua, kind: Value| {
            let kind = match &kind {
                Value::Nil => WaitKind::Other,
                Value::String(name) if name.as_bytes() == b"question" => WaitKind::Question,
                Value::String(name) if name.as_bytes() == b"permission" => WaitKind::Permission,
                Value::String(name) if name.as_bytes() == b"auth" => WaitKind::Auth,
                _ => {
                    return Err(runtime_err(
                        "mote.ui.blocked: the kind is \"question\", \"permission\", \"auth\" or nil",
                    ));
                }
            };
            // A setup that fails leaves nothing behind, so it cannot wait,
            // also not through what an earlier plugin exports.
            if !ctx.is_committed() || !ctx.shared.waits.state.lock().unwrap().loaded {
                return Err(runtime_err(
                    "mote.ui.blocked: call it in a callback, not during setup",
                ));
            }
            let id = ctx.shared.waits.open(ctx.generation_for(lua), kind);
            Ok(Handle {
                shared: Arc::downgrade(&ctx.shared),
                id,
            })
        })?,
    )
}
