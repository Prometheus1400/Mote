//! A session of Rex as the terminal, for `MOTE_TEST_TERMINAL=rex`.
//!
//! Each program gets a session of its own on the user's Rex server. Every call
//! names that session and its block, so no other one is touched, and the
//! session is ended with the program.

use std::ffi::OsStr;
use std::os::unix::process::ExitStatusExt;
use std::process::{Command, ExitStatus};
use std::sync::Mutex;

use serde_json::{Value, json};

use crate::program::{Terminal, View};

pub struct Rex {
    session: String,
    block: String,
    size: Mutex<(u16, u16)>,
    /// Mote's own number, for as long as it runs.
    pid: i32,
}

/// Run `rex`, which has to be there once it is asked for.
fn rex(args: &[&OsStr]) -> String {
    let output = Command::new("rex").args(args).output();
    let output = output.unwrap_or_else(|error| panic!("MOTE_TEST_TERMINAL=rex needs rex: {error}"));
    let problem = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "rex {args:?}: {problem}");
    String::from_utf8(output.stdout).unwrap()
}

impl Rex {
    pub fn spawn(command: &Command, width: u16, height: u16) -> Rex {
        // Mote starts once the terminal has its size, in the environment of
        // `command` and nothing else.
        let wait = format!(
            "while [ \"$(stty size)\" != '{height} {width}' ]; do sleep 0.02; done; exec \"$@\""
        );
        let mut args: Vec<&OsStr> = ["new", "mote-test", "--shell=none", "--keep-open", "--json"]
            .map(OsStr::new)
            .into();
        args.extend(["--", "/bin/sh", "-c", &wait, "sh", "/usr/bin/env", "-i"].map(OsStr::new));
        let variables: Vec<_> = command
            .get_envs()
            .map(|(name, value)| {
                let mut variable = name.to_os_string();
                variable.push("=");
                variable.push(value.unwrap());
                variable
            })
            .collect();
        args.extend(variables.iter().map(|variable| variable.as_os_str()));
        args.push(command.get_program());
        args.extend(command.get_args());

        let made: Value = serde_json::from_str(&rex(&args)).unwrap();
        let mut terminal = Rex {
            session: made["session_id"].as_str().unwrap().into(),
            block: made["initial_windows"][0]["block_ids"][0]
                .as_str()
                .unwrap()
                .into(),
            size: Mutex::new((width, height)),
            pid: 0,
        };
        // `exec` keeps the number.
        let process = terminal.call("process", None);
        terminal.pid = process["child"]["pid"].as_i64().unwrap() as i32;
        terminal.resize(width, height);
        terminal
    }

    /// A command for this block and no other.
    fn run(&self, command: &[&str], rest: &[&str]) -> String {
        let block = ["-s", &self.session, "-b", &self.block];
        let args = command.iter().chain(&block).chain(rest);
        rex(&args.map(OsStr::new).collect::<Vec<_>>())
    }

    fn call(&self, method: &str, with: Option<Value>) -> Value {
        let with = with.map(|with| with.to_string());
        let rest: Vec<&str> = [Some(method), with.as_deref()]
            .into_iter()
            .flatten()
            .collect();
        serde_json::from_str(&self.run(&["block", "call"], &rest)).unwrap()
    }
}

impl Terminal for Rex {
    fn press(&self, key: &str) {
        self.run(&["send-key"], &[key]);
    }

    fn write(&self, text: &str) {
        self.run(&["send"], &[text]);
    }

    fn resize(&self, width: u16, height: u16) {
        *self.size.lock().unwrap() = (width, height);
        self.call("resize", Some(json!({"columns": width, "rows": height})));
    }

    /// Only what the program hears of it. Rex would end the session, and with
    /// it all that the test reads afterwards.
    fn close(&mut self) {
        // SAFETY: Mote runs in the session that this owns.
        unsafe { libc::kill(self.pid, libc::SIGHUP) };
    }

    fn view(&self) -> View {
        let (width, height) = *self.size.lock().unwrap();
        let area = json!({
            "from": {"tag": "active", "x": 0, "y": 0},
            "to": {"tag": "active", "x": width - 1, "y": height - 1},
        });
        // Read before the text, so an update that begins in between is new.
        let modes = self.call("modes", None);
        let set = |mode: &Value, key: &str| mode[key].as_bool().unwrap_or(false);
        let modes = modes["modes"].as_array().unwrap().iter();
        let changed = modes.filter(|mode| set(mode, "set") != set(mode, "default"));
        let text = self.call(
            "format",
            Some(json!({"format": "text", "area": area, "trim": true})),
        );
        View {
            text: text["content"].as_str().unwrap_or("").trim_end().into(),
            left_on: changed.map(|mode| mode["number"].to_string()).collect(),
        }
    }

    fn all(&self) -> String {
        self.run(&["capture"], &["--trim"])
    }

    fn pid(&self) -> i32 {
        self.pid
    }

    fn exit(&mut self) -> Option<ExitStatus> {
        let process = self.call("process", None);
        let exit = process.get("last_exit").filter(|exit| !exit.is_null())?;
        // Ended by a signal when there is no code.
        let code = exit["exit_code"].as_i64().filter(|code| *code >= 0);
        Some(ExitStatus::from_raw(
            code.map_or(libc::SIGKILL, |code| (code as i32) << 8),
        ))
    }
}

impl Drop for Rex {
    fn drop(&mut self) {
        // Not `rex`, which would hide the failure of a test behind its own.
        let ended = Command::new("rex").args(["kill", &self.session]).status();
        if !ended.is_ok_and(|status| status.success()) {
            eprintln!("could not end the Rex session {}", self.session);
        }
    }
}
