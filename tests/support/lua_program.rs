//! `launch` for Lua tests: the built program in a terminal, with plugins of
//! this repository and a provider on loopback. The same driver as in Rust.

use std::sync::Mutex;

use mlua::{Error, Lua, LuaSerdeExt as _, Table, UserData, UserDataMethods, Value, Variadic};
use serde::Deserialize;
use tempfile::TempDir;

use crate::fixture_provider::{FixtureProvider, Hold};
use crate::lua_driver::{Texts, caught};
use crate::program::{Plugins, Program};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {
    /// Entries of this repository, as in the `plugins` of an `init.lua`.
    plugins: String,
    /// Entries of the user's own, before those, each with a comma.
    #[serde(default)]
    entries: String,
    #[serde(default = "width")]
    width: u16,
    #[serde(default = "height")]
    height: u16,
}

fn width() -> u16 {
    80
}

fn height() -> u16 {
    24
}

pub struct LuaProgram {
    /// Gone once the test has ended it.
    program: Mutex<Option<Program>>,
    provider: FixtureProvider,
    root: TempDir,
}

impl LuaProgram {
    fn launch(options: &Options) -> LuaProgram {
        let root = tempfile::tempdir().unwrap();
        let provider = FixtureProvider::start();
        let size = (options.width, options.height);
        let args = ["--new", "s1"];
        let plugins = Plugins {
            first_party: &options.plugins,
            own: &options.entries,
        };
        let program = Program::launch(root.path(), &provider, plugins, &args, size);
        LuaProgram {
            program: Mutex::new(Some(program)),
            provider,
            root,
        }
    }

    fn with<T>(&self, run: impl FnOnce(&Program) -> T) -> T {
        run(self
            .program
            .lock()
            .unwrap()
            .as_ref()
            .expect("the program has ended"))
    }

    /// What went wrong without the test's noticing.
    pub fn finish(&self) -> Option<String> {
        if self.program.lock().unwrap().take().is_some() {
            return Some("the test did not quit the program".into());
        }
        self.provider.exhausted().err()
    }
}

struct LuaHold(Hold);

impl UserData for LuaHold {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("release", |_, this, ()| {
            this.0.release();
            Ok(())
        });
    }
}

impl UserData for LuaProgram {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        // The model. Every request needs a reply queued before it comes.
        methods.add_method("reply", |_, this, text: String| {
            this.provider.reply(&text);
            Ok(())
        });
        // Sends `start`, and `rest` once the test releases what this returns.
        methods.add_method("reply_held", |_, this, (start, rest): (String, String)| {
            Ok(LuaHold(this.provider.reply_held(&start, &rest)))
        });
        // The newest message of each request.
        methods.add_method("asked", |_, this, ()| Ok(this.provider.asked()));

        // The terminal.
        methods.add_async_method("send", |_, this, text: String| async move {
            caught(async { this.with(|program| program.send(&text)) }).await
        });
        // Type text, without sending it.
        methods.add_async_method("write", |_, this, text: String| async move {
            caught(async { this.with(|program| program.write(&text)) }).await
        });
        methods.add_async_method("press", |_, this, keys: Variadic<String>| async move {
            for key in keys.iter() {
                caught(async { this.with(|program| program.press(key)) }).await?;
            }
            Ok(())
        });
        methods.add_async_method(
            "resize",
            |_, this, (width, height): (u16, u16)| async move {
                caught(async { this.with(|program| program.resize(width, height)) }).await
            },
        );
        // Wait until the screen has all of `wanted` and none of `gone`.
        methods.add_async_method(
            "shows",
            |_, this, (wanted, gone): (Texts, Texts)| async move {
                let what = format!("showed {:?} without {:?}", wanted.0, gone.0);
                let screen = caught(async {
                    this.with(|program| {
                        program.until(&what, |view| {
                            wanted.0.iter().all(|part| view.text.contains(part))
                                && !gone.0.iter().any(|part| view.text.contains(part))
                        })
                    })
                });
                screen.await
            },
        );
        // Files in the work folder.
        methods.add_method("write_file", |_, this, (name, text): (String, String)| {
            std::fs::write(this.root.path().join("work").join(name), text)?;
            Ok(())
        });
        methods.add_async_method("until_file", |_, this, name: String| async move {
            let path = this.root.path().join("work").join(&name);
            let what = format!("made {name}");
            caught(async { this.with(|program| program.until(&what, |_| path.exists())) }).await?;
            Ok(())
        });
        // Wait until no turn runs.
        methods.add_async_method("idle", |_, this, ()| async move {
            caught(async { this.with(|program| program.idle()) }).await?;
            Ok(())
        });
        // End the program as a user does, once no turn runs. Returns all rows it leaves, with
        // those that have scrolled away.
        methods.add_async_method("quit", |_, this, ()| async move {
            let program = this.program.lock().unwrap().take();
            let program = program.ok_or_else(|| Error::runtime("the program has ended"))?;
            caught(async { program.quit() }).await
        });
    }
}

/// Add the global `launch`, which keeps what it starts in `programs`.
pub fn add_launch(lua: &Lua, programs: &Table) -> mlua::Result<()> {
    let programs = programs.clone();
    let launch = lua.create_async_function(move |lua, options: Value| {
        let programs = programs.clone();
        async move {
            let options: Options = lua.from_value(options)?;
            let program = caught(async { LuaProgram::launch(&options) }).await?;
            let program = lua.create_userdata(program)?;
            programs.push(program.clone())?;
            Ok(program)
        }
    })?;
    lua.globals().set("launch", launch)
}
