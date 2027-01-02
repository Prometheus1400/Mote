//! The built program in a terminal, as Rust and Lua tests drive it.
//!
//! The terminal is a pseudo terminal with a screen of ours ([`Pty`]). With
//! `MOTE_TEST_TERMINAL=rex` it is a session of Rex ([`Rex`]), and the same
//! scenarios run in a terminal that people use.

use std::path::Path;
use std::process::{Command, ExitStatus};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::fixture_provider::{FixtureProvider, SELECT};
use crate::pty::Pty;
use crate::rex::Rex;

const LIMIT: Duration = Duration::from_secs(20);

/// The mode for an update that is not to be shown before it is complete.
const SYNCHRONIZED: &str = "2026";

/// What a terminal shows, and the modes that are not as they were at first.
pub struct View {
    pub text: String,
    pub left_on: Vec<String>,
}

pub trait Terminal: Send {
    fn press(&self, key: &str);
    /// Send text as it is, which is what typing it does.
    fn write(&self, text: &str);
    fn resize(&self, width: u16, height: u16);
    /// Close it while the program still runs, as closing a window does.
    fn close(&mut self);
    fn view(&self) -> View;
    /// Everything the user can scroll to, then the screen.
    fn all(&self) -> String;
    fn pid(&self) -> i32;
    /// The operating system commands the program sent. `None` where the
    /// terminal keeps no record of them.
    fn commands(&self) -> Option<Vec<String>> {
        None
    }
    /// How the program ended, once it has.
    fn exit(&mut self) -> Option<ExitStatus>;
}

/// A row that says whether a turn runs, which decides what Ctrl+C and Enter do.
/// An answer is on screen a little before its turn is over.
const TURNS: &str = r#"{ name = "test.turns", setup = function()
    mote.ui.register_view({ id = "turns", data = { "turn" }, render = function(ctx)
        return { text = ctx.data.turn.active and "[a turn runs]" or "[idle]" }
    end })
end }"#;

/// What a user's `init.lua` returns, in Lua source.
#[derive(Clone, Copy, Default)]
pub struct Plugins<'a> {
    /// Entries of this repository.
    pub first_party: &'a str,
    /// The user's own, before those, each with a comma.
    pub own: &'a str,
}

/// Mote with the model of `provider`, these plugins and nothing of the user: no
/// credentials or sessions. All it writes is in `root`.
fn command(root: &Path, provider: &FixtureProvider, plugins: Plugins, args: &[&str]) -> Command {
    let home = root.join("home");
    let work = root.join("work");
    std::fs::create_dir_all(&work).unwrap();
    provider.connect(&home.join("cfg"));
    let folder = env!("CARGO_MANIFEST_DIR");
    let Plugins { first_party, own } = plugins;
    let init = format!(
        "return {{ {own} {TURNS}, {{ dir = {folder:?}, plugins = {{ {first_party} }} }} }}"
    );
    std::fs::write(home.join("cfg/mote/init.lua"), init).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_mote"));
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("TERM", "xterm-256color")
        .env("LANG", "en_US.UTF-8")
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join("cfg"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .arg("--dir")
        .arg(work)
        .arg("--store")
        .arg(root.join("store"))
        .args(args)
        .args(SELECT);
    command
}

/// The program, its terminal and what a test did to them.
pub struct Program {
    terminal: Box<dyn Terminal>,
    /// Keys and sizes so far, for the message of a failure.
    input: Mutex<Vec<String>>,
}

impl Program {
    /// Start Mote and wait until it takes input. See [`command`].
    pub fn launch(
        root: &Path,
        provider: &FixtureProvider,
        plugins: Plugins,
        args: &[&str],
        size: (u16, u16),
    ) -> Program {
        // Built for release, Mote would ask GitHub.
        let offline = ("MOTE_UPDATE_CHECK", "off");
        Program::launch_with(root, provider, plugins, args, size, &[offline])
    }

    /// [`Program::launch`] with these variables in its environment instead of
    /// the one that keeps a release build offline.
    pub fn launch_with(
        root: &Path,
        provider: &FixtureProvider,
        plugins: Plugins,
        args: &[&str],
        (width, height): (u16, u16),
        vars: &[(&str, &str)],
    ) -> Program {
        let mut command = command(root, provider, plugins, args);
        command.envs(vars.iter().copied());
        let terminal: Box<dyn Terminal> = match std::env::var("MOTE_TEST_TERMINAL").as_deref() {
            Err(_) | Ok("pty") => Box::new(Pty::spawn(command, width, height)),
            Ok("rex") => Box::new(Rex::spawn(&command, width, height)),
            Ok(other) => panic!("MOTE_TEST_TERMINAL is {other:?}, not \"pty\" or \"rex\""),
        };
        let program = Program {
            terminal,
            input: Mutex::new(vec![format!("{width}×{height}")]),
        };
        program.shows("Write a message");
        program
    }

    fn fail(&self, what: &str) -> ! {
        let input = self.input.lock().unwrap().join(" ");
        panic!("{what}\nInput: {input}\nThe terminal:\n{}", self.all());
    }

    fn did(&self, what: String) {
        self.input.lock().unwrap().push(what);
    }

    pub fn press(&self, key: &str) {
        self.did(key.into());
        self.terminal.press(key);
    }

    pub fn write(&self, text: &str) {
        self.did(format!("{text:?}"));
        self.terminal.write(text);
    }

    /// Paste text and send it.
    pub fn send(&self, text: &str) {
        self.write(&format!("\x1b[200~{text}\x1b[201~"));
        self.shows(text);
        self.press("enter");
    }

    pub fn resize(&self, width: u16, height: u16) {
        self.did(format!("{width}×{height}"));
        self.terminal.resize(width, height);
    }

    pub fn view(&self) -> View {
        self.terminal.view()
    }

    /// Everything the user can scroll to, then the screen.
    pub fn all(&self) -> String {
        self.terminal.all()
    }

    /// The program status reports (OSC 7501) so far, without their number.
    pub fn statuses(&self) -> Option<Vec<String>> {
        let commands = self.terminal.commands()?;
        let statuses = commands.iter().filter_map(|one| one.strip_prefix("7501;"));
        Some(statuses.map(str::to_string).collect())
    }

    /// Wait for something, and return what the screen shows then.
    pub fn until(&self, what: &str, found: impl Fn(&View) -> bool) -> String {
        let start = Instant::now();
        loop {
            let view = self.view();
            // A terminal shows nothing of an update that is not complete.
            if !view.left_on.iter().any(|mode| mode == SYNCHRONIZED) && found(&view) {
                return view.text;
            }
            if start.elapsed() > LIMIT {
                self.fail(&format!("never {what}"));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    pub fn shows(&self, text: &str) -> String {
        self.until(&format!("showed {text:?}"), |view| view.text.contains(text))
    }

    /// Wait until no turn runs. Wait for something of the turn first, or this
    /// can still see the time before it.
    pub fn idle(&self) {
        self.shows("[idle]");
    }

    pub fn signal(&self, signal: i32) {
        self.did(format!("signal {signal}"));
        // SAFETY: the program has not been waited for.
        assert_eq!(unsafe { libc::kill(self.terminal.pid(), signal) }, 0);
    }

    pub fn close_terminal(&mut self) {
        self.did("closed".into());
        self.terminal.close();
    }

    /// Wait until the program has ended.
    pub fn exit(&mut self) -> ExitStatus {
        let start = Instant::now();
        loop {
            if let Some(status) = self.terminal.exit() {
                return status;
            }
            if start.elapsed() > LIMIT {
                self.fail("the program still runs");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Ctrl+C twice ends an idle Mote, with success and the terminal as it was.
    /// Returns all rows it leaves.
    pub fn quit(mut self) -> String {
        self.idle();
        self.press("ctrl+c");
        self.press("ctrl+c");
        let status = self.exit();
        self.until("reset the terminal", |view| view.left_on.is_empty());
        if !status.success() {
            self.fail(&format!("ended with {status}"));
        }
        self.all()
    }
}

/// A test that fails leaves no process behind. Mote runs commands in groups of
/// their own, so they have to be found before their parent is gone.
impl Drop for Program {
    fn drop(&mut self) {
        if self.terminal.exit().is_some() {
            return;
        }
        let mut tree = vec![self.terminal.pid()];
        let processes = processes();
        let mut next = 0;
        while let Some(parent) = tree.get(next).copied() {
            let children = processes.iter().filter(|(_, of)| *of == parent);
            tree.extend(children.map(|(pid, _)| *pid));
            next += 1;
        }
        // SAFETY: Mote has not been waited for, and the others were listed a
        // moment ago.
        let kill = |pid: i32| unsafe { libc::kill(pid, libc::SIGKILL) };
        // First Mote, or it goes on when it sees its command end.
        kill(tree[0]);
        let start = Instant::now();
        while self.terminal.exit().is_none() && start.elapsed() < LIMIT {
            std::thread::sleep(Duration::from_millis(5));
        }
        for pid in &tree[1..] {
            kill(*pid);
        }
    }
}

/// Every process with its parent.
fn processes() -> Vec<(i32, i32)> {
    let listed = Command::new("ps").args(["-Ao", "pid=,ppid="]).output();
    let listed = listed.map_or(Vec::new(), |output| output.stdout);
    let numbers = |line: &str| {
        let mut numbers = line.split_whitespace().map(str::parse);
        Some((numbers.next()?.ok()?, numbers.next()?.ok()?))
    };
    let listed = String::from_utf8_lossy(&listed);
    listed.lines().filter_map(numbers).collect()
}
