//! `launch` for Lua tests: the built program in a terminal, with plugins of
//! this repository and a provider on loopback. The same driver as in Rust.

use std::sync::Mutex;

use mlua::{Error, Lua, LuaSerdeExt as _, Table, UserData, UserDataMethods, Value, Variadic};
use serde::Deserialize;
use tempfile::TempDir;

use crate::fixture_provider::{FixtureProvider, Hold};
use crate::lua_driver::{Texts, caught};
use crate::pty::{Pty, program};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {
    /// Entries of this repository, as in the `plugins` of an `init.lua`.
    plugins: String,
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
    pty: Mutex<Option<Pty>>,
    provider: FixtureProvider,
    _root: TempDir,
}

impl LuaProgram {
    fn launch(options: &Options) -> LuaProgram {
        let root = tempfile::tempdir().unwrap();
        let provider = FixtureProvider::start();
        let command = program(root.path(), &provider, &options.plugins, &["--new", "s1"]);
        let pty = Pty::spawn(command, options.width, options.height);
        pty.shows("Write a message");
        LuaProgram {
            pty: Mutex::new(Some(pty)),
            provider,
            _root: root,
        }
    }

    fn with<T>(&self, run: impl FnOnce(&Pty) -> T) -> T {
        run(self
            .pty
            .lock()
            .unwrap()
            .as_ref()
            .expect("the program has ended"))
    }

    /// What went wrong without the test's noticing.
    pub fn finish(&self) -> Option<String> {
        if self.pty.lock().unwrap().take().is_some() {
            return Some("the test did not quit the program".into());
        }
        self.provider.exhausted().err()
    }
}

/// The bytes a terminal sends for a key.
fn bytes(key: &str) -> mlua::Result<String> {
    Ok(match key {
        "enter" => "\r".into(),
        "escape" => "\x1b".into(),
        "backspace" => "\x7f".into(),
        "tab" => "\t".into(),
        "up" => "\x1b[A".into(),
        "down" => "\x1b[B".into(),
        "right" => "\x1b[C".into(),
        "left" => "\x1b[D".into(),
        _ => match key.strip_prefix("ctrl+").map(str::as_bytes) {
            Some([letter @ b'a'..=b'z']) => char::from(letter - b'a' + 1).into(),
            _ => return Err(Error::runtime(format!("no key {key:?}"))),
        },
    })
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
            caught(async { this.with(|pty| pty.send(&text)) }).await
        });
        methods.add_async_method("press", |_, this, keys: Variadic<String>| async move {
            for key in keys.iter() {
                let bytes = bytes(key)?;
                caught(async { this.with(|pty| pty.write(&bytes)) }).await?;
            }
            Ok(())
        });
        methods.add_async_method(
            "resize",
            |_, this, (width, height): (u16, u16)| async move {
                caught(async { this.with(|pty| pty.resize(width, height)) }).await
            },
        );
        // Wait until the screen has all of `wanted` and none of `gone`.
        methods.add_async_method(
            "shows",
            |_, this, (wanted, gone): (Texts, Texts)| async move {
                let what = format!("showed {:?} without {:?}", wanted.0, gone.0);
                let screen = caught(async {
                    this.with(|pty| {
                        pty.until(&what, |screen| {
                            let text = screen.text();
                            wanted.0.iter().all(|part| text.contains(part))
                                && !gone.0.iter().any(|part| text.contains(part))
                        })
                    })
                });
                Ok(screen.await?.text())
            },
        );
        // Wait until no turn runs.
        methods.add_async_method("idle", |_, this, ()| async move {
            caught(async { this.with(|pty| pty.idle()) }).await?;
            Ok(())
        });
        // End the program as a user does, once no turn runs. Returns all rows it leaves, with
        // those that have scrolled away.
        methods.add_async_method("quit", |_, this, ()| async move {
            let pty = this.pty.lock().unwrap().take();
            let pty = pty.ok_or_else(|| Error::runtime("the program has ended"))?;
            caught(async { pty.quit() }).await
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
