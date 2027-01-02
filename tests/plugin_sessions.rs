//! `mote.session`: a plugin runs sessions in other Mote processes. The
//! children are the real program with a loopback model, and small scripts
//! where a child has to misbehave.

use std::path::Path;
use std::sync::Arc;

use mote::clients::json::client::Program;
use mote::contracts::{CancelToken, Model, ModelError, Pending, Preview, Reply, Request};
use mote::providers::catalog::management::ModelKey;
use mote::providers::effort::{EffortChoice, EffortLevel};
use serde_json::{Value, json};

use crate::fixture_provider;
use crate::runner;
use fixture_provider::FixtureProvider;
use runner::{Runner, alive};

/// The session under test never asks a model.
struct NoModel;

impl Model for NoModel {
    fn attempt(
        &self,
        _req: Arc<Request>,
        _cancel: CancelToken,
        _emit: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        panic!("the parent session has no turns")
    }
}

/// In the child, a turn waits while a file named `hold` exists.
const HOLDS: &str = r#"return { setup = function()
    mote.prompt.register_contributor(function()
        mote.process.spawn({ command = "while [ -e hold ]; do sleep 0.02; done" }):wait()
        return nil
    end)
end }"#;

/// `start` keeps the types of the events a session sends, and the newest of
/// each.
const HEAR: &str = r#"
    out.types, out.last = out.types or mote.json.array(), out.last or {}
    local function start(spec)
        spec.on_event = function(event)
            if event.type ~= "preview" then out.types[#out.types + 1] = event.type end
            out.last[event.type] = event
        end
        return mote.session.start(spec)
    end
"#;

/// Children run with nothing but these variables, so no test can find the
/// credentials or settings of whoever runs it.
fn mote(root: &Path, provider: &FixtureProvider) -> Program {
    provider.connect_default(&root.join("child-config"));
    std::fs::write(root.join("holds.lua"), HOLDS).unwrap();
    std::fs::write(root.join("child.lua"), "return { './holds.lua' }").unwrap();
    Program {
        path: "/usr/bin/env".into(),
        args: vec![
            "-i".into(),
            format!("HOME={}", root.join("child-home").display()),
            format!("XDG_CONFIG_HOME={}", root.join("child-config").display()),
            format!("PATH={}", std::env::var("PATH").unwrap()),
            env!("CARGO_BIN_EXE_mote").into(),
            "--init".into(),
            root.join("child.lua").display().to_string(),
        ],
    }
}

fn script(text: &str) -> Program {
    Program {
        path: "/bin/sh".into(),
        args: vec!["-c".into(), text.into(), "sh".into()],
    }
}

/// A runner for `program`, and the model that its children ask. Bind the model
/// first, so that it is dropped after the runner.
async fn with_program(
    program: impl FnOnce(&Path, &FixtureProvider) -> Program,
) -> (FixtureProvider, Runner) {
    let provider = FixtureProvider::echoing();
    let runner = Runner::open(Arc::new(NoModel), |root, headless| {
        headless.with_program(program(root, &provider))
    })
    .await;
    (provider, runner)
}

async fn run(runner: &Runner, code: &str) {
    runner.run(&format!("{HEAR}\n{REFUSAL}\n{code}")).await;
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

/// What the user and the model said.
fn texts(records: &Value) -> Vec<&str> {
    let entries = records
        .as_array()
        .unwrap()
        .iter()
        .map(|record| &record["entry"]);
    entries
        .filter(|entry| entry["kind"] != "extension")
        .map(|entry| text(entry.get("text").unwrap_or(&entry["reply"]["text"])))
        .collect()
}

fn hold(runner: &Runner, on: bool) {
    let file = runner.root.path().join("work/hold");
    if on {
        std::fs::write(file, "").unwrap();
    } else {
        std::fs::remove_file(file).unwrap();
    }
}

/// The error a call raised, without the traceback.
const REFUSAL: &str = r#"
    local function refusal(...)
        local ok, err = pcall(...)
        return not ok and tostring(err):match("^[^\n]*") or "allowed"
    end
"#;

#[tokio::test]
async fn a_plugin_runs_a_session_reads_it_and_continues_it_later() {
    let (_model, runner) = with_program(mote).await;
    run(
        &runner,
        r#"
        local session = start({ store = "agents", cwd = "sub" })
        out.idle = session:wait()
        out.folder = mote.session.directory()
        out.id = session.id
        out.turn = session:prompt("one")
        out.first = session:wait()
        session:follow_up("two")
        out.second = session:wait()
        out.records = session:read(1, 1000)
        out.one = session:read(2, 2)
        out.runs = { session.connection, session.model }
        session:finish()
        out.late = refusal(session.prompt, session, "three")
        session:wait()
        while not session:exit() do session:wait(10) mote.process.spawn({ command = "sleep 0.05" }):wait() end
        out.exit = session:exit()
        out.gone = refusal(session.read, session, 1, 1)
        out.after = session:wait()
        "#,
    )
    .await;
    let out = runner.until(|out| !out["last"]["exit"].is_null()).await;
    assert_eq!(out["idle"], json!({ "state": "idle" }));
    assert!(text(&out["folder"]).ends_with("/work"), "{out}");
    assert_eq!(out["turn"], 1);
    let ended = |turn, text| json!({ "turn": turn, "state": "completed", "text": text });
    assert_eq!(out["first"], ended(1, "echo: one"));
    assert_eq!(out["second"], ended(2, "echo: two"));
    assert_eq!(out["after"], out["second"]);
    assert_eq!(
        texts(&out["records"]),
        ["one", "echo: one", "two", "echo: two"]
    );
    assert_eq!(texts(&out["one"]), ["echo: one"]);
    assert!(
        text(&out["late"]).contains("takes no more requests"),
        "{out}"
    );
    assert!(
        text(&out["gone"]).contains("the session has ended"),
        "{out}"
    );
    assert_eq!(out["exit"], json!({ "code": 0, "stopped": false }));

    let ready = &out["last"]["ready"];
    assert_eq!(ready["session"], out["id"]);
    assert_eq!(out["runs"], json!([ready["connection"], ready["model"]]));
    assert!(text(&ready["directory"]).ends_with("/work/sub"), "{ready}");
    let types = out["types"].as_array().unwrap();
    assert_eq!(
        (&types[0], types.last().unwrap()),
        (&json!("ready"), &json!("exit"))
    );
    assert_eq!(types.iter().filter(|kind| *kind == "completed").count(), 2);
    assert!(runner.root.path().join("work/agents").is_dir());

    // Its own store, found again by its id, with all it knew.
    let again = r#"
        out.types, out.last = nil, nil
        local session = start({ store = "agents", cwd = "sub", session = "ID" })
        session:prompt("three")
        out.third = session:wait()
        out.records = session:read(1, 1000)
        out.stopped = session:stop()
        "#;
    run(&runner, &again.replace("ID", text(&out["id"]))).await;
    let out = runner.out().await;
    assert_eq!(out["third"]["text"], "echo: three");
    assert_eq!(texts(&out["records"])[..3], ["one", "echo: one", "two"]);
    assert_eq!(out["stopped"]["stopped"], true);
    assert_eq!(out["stopped"]["error"], Value::Null);
}

#[tokio::test]
async fn a_shown_session_stays_until_something_else_is_shown() {
    let (_model, runner) = with_program(mote).await;
    run(
        &runner,
        r#"
        local function sleep() mote.process.spawn({ command = "sleep 0.05" }):wait() end
        local late = start({})
        late:show()
        mote.session.show_main()
        late:prompt("one")
        late:wait()
        out.overtaken = mote.session.shown() or "main"
        late:stop()

        local session = start({})
        out.color = refusal(session.show, session, { token = "red" })
        session:show({ title = "helper", detail = "small", token = "warning", placeholder = "Ask it" })
        session:finish()
        while not mote.session.shown() do sleep() end
        out.shown = mote.session.shown() == session.id
        session:prompt("two")
        out.answer = session:wait().text
        for _ = 1, 10 do sleep() end
        out.kept = session:exit() == nil
        mote.session.show_main()
        out.after = mote.session.shown() or "main"
        while not session:exit() do sleep() end
        out.exit = session:exit()
        "#,
    )
    .await;
    let out = runner.out().await;
    assert_eq!(out["overtaken"], "main", "{out}");
    assert_eq!(out["shown"], true, "{out}");
    assert!(text(&out["color"]).contains("no token 'red'"), "{out}");
    assert_eq!(out["answer"], "echo: two");
    assert_eq!(out["kept"], true, "{out}");
    assert_eq!(out["after"], "main");
    assert_eq!(out["exit"], json!({ "code": 0, "stopped": false }));
}

#[tokio::test]
async fn the_queue_is_that_of_the_session_on_screen() {
    let (_model, runner) = with_program(mote).await;
    hold(&runner, true);
    run(
        &runner,
        r#"
        local function queue()
            local rows = mote.json.array()
            for i, item in ipairs(mote.queue.list()) do rows[i] = item.kind .. " " .. item.text end
            return rows
        end
        local session = start({})
        session:prompt("long")
        for _, text in ipairs({ "a", "b", "c" }) do session:follow_up(text) end
        out.main = queue()
        session:show()
        while not mote.session.shown() do mote.process.spawn({ command = "sleep 0.05" }):wait() end
        local a, b, c = table.unpack(mote.queue.list())
        mote.queue.move(c.id, 1)
        out.moved = queue()
        out.taken = mote.queue.take({ a.id })
        out.again = refusal(mote.queue.take, { b.id, a.id })
        out.place = refusal(mote.queue.move, b.id, 0)
        mote.queue.steer({ b.id })
        out.steered = queue()
        os.remove("HOLD")
        mote.queue.send()
        while #session:read(1, 1000) < 3 do mote.process.spawn({ command = "sleep 0.05" }):wait() end
        out.rest = session:wait()
        out.records, out.empty = session:read(1, 1000), queue()
        session:stop()
        "#
        .replace(
            "HOLD",
            runner.root.path().join("work/hold").to_str().unwrap(),
        )
        .as_str(),
    )
    .await;
    let out = runner.out().await;
    assert_eq!(out["main"], json!([]), "{out}");
    assert_eq!(
        out["moved"],
        json!(["follow_up c", "follow_up a", "follow_up b"])
    );
    assert_eq!(out["taken"], json!(["a"]));
    // One unknown message refuses the whole change.
    assert!(text(&out["again"]).contains("the queue changed"), "{out}");
    assert!(text(&out["place"]).contains("counted from 1"), "{out}");
    assert_eq!(out["steered"], json!(["steering b", "follow_up c"]));
    assert_eq!(out["rest"]["text"], "echo: b\n\nc", "{out}");
    assert_eq!(out["empty"], json!([]));
}

#[tokio::test]
async fn a_running_turn_takes_corrections_and_can_be_interrupted() {
    let (_model, runner) = with_program(mote).await;
    hold(&runner, true);
    run(
        &runner,
        r#"
        local session = start({})
        out.steer_idle = refusal(session.steer, session, "x")
        out.interrupt_idle = session:interrupt()
        session:prompt("long")
        out.busy = refusal(session.prompt, session, "x")
        out.early = session:wait(100) or "still running"
        session:steer("shorter")
        out.interrupted = session:interrupt()
        out.rest = session:wait()
        _G.handle = session
        "#,
    )
    .await;
    let out = runner
        .until(|out| !out["last"]["interrupted"].is_null())
        .await;
    assert!(
        text(&out["steer_idle"]).contains("no turn is running"),
        "{out}"
    );
    assert_eq!(out["interrupt_idle"], false);
    assert!(text(&out["busy"]).contains("already running"), "{out}");
    assert_eq!(out["early"], "still running");
    assert_eq!(out["interrupted"], true);
    assert_eq!(
        out["rest"],
        json!({ "turn": 1, "state": "interrupted", "text": "" })
    );
    assert_eq!(
        out["last"]["interrupted"]["undelivered"]["texts"],
        json!(["shorter"])
    );

    // The session is still there, and a steer reaches the turn.
    run(
        &runner,
        r#"
        handle:prompt("again")
        handle:steer("shorter")
        os.remove("HOLD")
        out.rest = handle:wait()
        out.records = handle:read(1, 1000)
        handle:stop()
        "#
        .replace(
            "HOLD",
            runner.root.path().join("work/hold").to_str().unwrap(),
        )
        .as_str(),
    )
    .await;
    let out = runner.out().await;
    assert_eq!(out["rest"]["state"], "completed", "{out}");
    let texts = texts(&out["records"]);
    assert_eq!(texts[..2], ["long", "again"]);
    assert!(texts.contains(&"shorter"), "{texts:?}");
}

#[tokio::test]
async fn a_child_that_dies_says_why_to_everyone_who_waits() {
    let (_model, runner) = with_program(|_, _| {
        script("echo first >&2; echo 'cannot start: no such model' >&2; exit 7")
    })
    .await;
    run(
        &runner,
        r#"
        local session = start({})
        out.prompt = refusal(session.prompt, session, "hello")
        out.rest = session:wait()
        out.stop = session:stop()
        "#,
    )
    .await;
    let out = runner.until(|out| !out["last"]["exit"].is_null()).await;
    let why = "ended with code 7: first\ncannot start: no such model";
    assert!(
        text(&out["prompt"]).contains("the session is gone: ended with code 7"),
        "{out}"
    );
    assert_eq!(out["rest"], json!({ "state": "failed", "error": why }));
    let exit = json!({ "code": 7, "stopped": false, "error": why });
    assert_eq!(out["stop"], exit);
    assert_eq!(out["types"], json!(["exit"]));

    // Killed in the middle of a turn.
    let (_model, runner) = with_program(mote).await;
    hold(&runner, true);
    run(
        &runner,
        r#"
        local session = start({})
        session:prompt("long")
        mote.process.spawn({ command = "kill -9 " .. session.pid }):wait()
        out.rest = session:wait()
        "#,
    )
    .await;
    let out = runner.out().await;
    assert_eq!(out["rest"]["state"], "failed", "{out}");
    assert_eq!(out["rest"]["turn"], 1);
    assert!(
        text(&out["rest"]["error"]).starts_with("ended by signal 9"),
        "{out}"
    );
}

#[tokio::test]
async fn a_child_that_writes_something_else_is_stopped() {
    let ready = r#"{"ready":{"session":"x","directory":null,"connection":null,"model":null,"context_window":null}}"#;
    for (writes, shown) in [
        (
            "echo 'Welcome to my shell!'".to_string(),
            "Welcome to my shell!",
        ),
        (
            format!("echo '{ready}'; echo '{{\"id\":99,\"result\":{{}}}}'"),
            "99",
        ),
        (
            "echo '{\"id\":1,\"result\":{\"phase\":\"dancing\"}}'".to_string(),
            "dancing",
        ),
    ] {
        let (_model, runner) =
            with_program(|_, _| script(&format!("{writes}; exec sleep 60"))).await;
        run(
            &runner,
            r#"
            local session = start({})
            out.pid = session.pid
            out.prompt = refusal(session.prompt, session, "hello")
            out.rest = session:wait()
            "#,
        )
        .await;
        let out = runner.until(|out| !out["last"]["exit"].is_null()).await;
        let error = text(&out["rest"]["error"]);
        assert!(
            error.contains("cannot read") && error.contains(shown),
            "{out}"
        );
        assert_eq!(out["last"]["exit"]["stopped"], false, "nobody asked for it");
        assert!(
            text(&out["prompt"]).contains("the session is gone"),
            "{out}"
        );
        assert!(!alive(&out["pid"]));
    }
}

#[tokio::test]
async fn reload_saves_and_stops_sessions_before_it_returns() {
    let (_model, runner) = with_program(mote).await;
    hold(&runner, true);
    run(
        &runner,
        r#"
        local session = start({ store = "agents" })
        session:prompt("long")
        out.pid, out.id = session.pid, session.id
        "#,
    )
    .await;
    let before = runner.out().await;
    assert!(alive(&before["pid"]));
    runner.headless.reload().await.unwrap();
    assert!(!alive(&before["pid"]), "reload left the session running");

    hold(&runner, false);
    let again = r#"
        local session = start({ store = "agents", session = "ID" })
        session:wait()
        out.records = session:read(1, 1000)
        out.pid = session.pid
        "#;
    run(&runner, &again.replace("ID", text(&before["id"]))).await;
    let out = runner.out().await;
    assert_eq!(
        texts(&out["records"]),
        ["long"],
        "the interrupted turn was saved"
    );
    runner.headless.shutdown().await;
    assert!(!alive(&out["pid"]), "shutdown left the session running");
}

/// The command line, without `--dir` and `--store`. With `gpt-6-luna`, the open
/// session thinks hard.
async fn options(key: Option<ModelKey>, spec: &str) -> String {
    let level = EffortChoice::Level(EffortLevel::High);
    let runner = Runner::open(Arc::new(NoModel), |_, headless| {
        let headless = headless.with_program(script("echo \"$@\" COLOR=$COLOR >&2; exit 1"));
        match key {
            Some(key) => {
                if key.model == "gpt-6-luna" {
                    headless.set_launch_effort(level).unwrap();
                }
                headless.with_explicit_launch_model(key)
            }
            None => headless,
        }
    })
    .await;
    run(
        &runner,
        &format!("out.refused = refusal(function() start({spec}):wait() end)"),
    )
    .await;
    let out = runner
        .until(|out| !out["last"]["exit"].is_null() || out["refused"] != "allowed")
        .await;
    if out["refused"] != "allowed" {
        return text(&out["refused"]).to_string();
    }
    let error = text(&out["last"]["exit"]["error"]);
    let line = error
        .strip_prefix("ended with code 1: --dir ")
        .expect(error);
    let (directory, rest) = line.split_once(" --store ").expect(error);
    assert!(directory.ends_with("/work"), "{directory}");
    // The store path may hold spaces, so it ends at its own `/store`.
    let (store, rest) = rest.split_once("/store ").expect(error);
    let store = format!("{store}/store");
    assert!(store.ends_with("/store"), "{store}");
    rest.to_string()
}

#[tokio::test]
async fn a_session_runs_on_the_current_model_unless_told_otherwise() {
    let key = || Some(ModelKey::new("chatgpt", Some("acct".into()), "big"));
    let end = "--headless --json COLOR=";
    for (key, spec, expected) in [
        (None, "{}", end.to_string()),
        (
            None,
            "{ session = 's-1', env = { COLOR = 'red' } }",
            format!("--session s-1 {end}red"),
        ),
        (
            key(),
            "{}",
            format!("--connection chatgpt --model big --account acct --effort default {end}"),
        ),
        (
            Some(ModelKey::new("chatgpt", None, "gpt-6-luna")),
            "{}",
            format!("--connection chatgpt --model gpt-6-luna --effort high {end}"),
        ),
        (
            Some(ModelKey::new("chatgpt", None, "gpt-6-luna")),
            "{ model = 'small' }",
            format!("--connection chatgpt --model small {end}"),
        ),
        (
            key(),
            "{ model = 'small' }",
            format!("--connection chatgpt --model small --account acct {end}"),
        ),
        (
            key(),
            "{ connection = 'anthropic', model = 'other', effort = 'high' }",
            format!("--connection anthropic --model other --effort high {end}"),
        ),
    ] {
        assert_eq!(options(key, spec).await, expected, "{spec}");
    }
    for (key, spec, why) in [
        (None, "{ model = 'small' }", "`model` needs a `connection`"),
        (
            key(),
            "{ connection = 'anthropic' }",
            "`connection` needs a `model`",
        ),
        (None, "{ effort = 'huge' }", "`effort`"),
        (None, "{ cwd = 'nowhere' }", "no folder"),
    ] {
        let refused = options(key, spec).await;
        assert!(
            refused.contains("mote.session: ") && refused.contains(why),
            "{refused}"
        );
    }
}

#[tokio::test]
async fn sessions_need_a_callback_and_a_program() {
    let runner = Runner::open(Arc::new(NoModel), |_, headless| headless).await;
    run(
        &runner,
        r#"
        out.setup = tostring(setup_errors.session)
        out.program = refusal(start, {})
        out.listener = refusal(mote.session.start, { on_event = 1 })
        "#,
    )
    .await;
    let out = runner.out().await;
    assert!(text(&out["setup"]).contains("not during setup"), "{out}");
    assert!(
        text(&out["program"]).contains("cannot start another one"),
        "{out}"
    );
    assert!(
        text(&out["listener"]).contains("must be a function"),
        "{out}"
    );
}

/// Each level starts the next one, and the third holds its turn.
const NESTED: &str = r#"return { setup = function()
    local depth = tonumber(os.getenv("DEPTH") or "0")
    local function note(name, text)
        local file = assert(io.open(name .. depth, "w"))
        file:write(tostring(text)) file:close()
    end
    local function nest()
        local session = mote.session.start({ env = { DEPTH = tostring(depth + 1) } })
        session:prompt("from " .. depth)
        note("pid", session.pid)
        note("text", session:wait().text)
        return session
    end
    mote.commands.register("nest", function() nest():stop() note("done", "yes") end)
    mote.prompt.register_contributor(function()
        if depth == 1 then nest() end
        if depth == 2 then
            mote.process.spawn({ command = "while [ -e hold ]; do sleep 0.02; done" }):wait()
        end
        return nil
    end)
end }"#;

/// The whole way, from a real program down two more.
#[tokio::test]
async fn sessions_start_sessions_and_take_them_along_when_they_stop() {
    let root = tempfile::tempdir().unwrap();
    let path = |name: &str| root.path().join(name);
    let read = |name: &str| std::fs::read_to_string(path("work").join(name)).unwrap_or_default();
    std::fs::create_dir_all(path("work")).unwrap();
    let provider = FixtureProvider::echoing();
    provider.connect_default(&path("config"));
    std::fs::write(path("nested.lua"), NESTED).unwrap();
    std::fs::write(path("init.lua"), "return { './nested.lua' }").unwrap();
    let start = || {
        std::process::Command::new(env!("CARGO_BIN_EXE_mote"))
            .args(["--headless", "--invoke", "nest", "--store", "../store"])
            .args(["--init", "../init.lua"])
            .current_dir(path("work"))
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", path("home"))
            .env("XDG_CONFIG_HOME", path("config"))
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    };
    let output = start().wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(read("text1"), "echo: from 1");
    assert_eq!(read("text0"), "echo: from 0");
    assert_eq!(read("done0"), "yes");

    for signal in [libc::SIGTERM, libc::SIGKILL] {
        for name in ["pid0", "pid1", "text0", "text1"] {
            std::fs::remove_file(path("work").join(name)).unwrap();
        }
        std::fs::write(path("work/hold"), "").unwrap();
        let mut top = start();
        let wait = async |what: &str, ready: &dyn Fn() -> bool| {
            for _ in 0..800 {
                if ready() {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            panic!("never happened: {what}");
        };
        wait("the third level", &|| !read("pid1").is_empty()).await;
        let pids = [read("pid0"), read("pid1")].map(|pid| json!(pid.parse::<i64>().unwrap()));
        assert!(pids.iter().all(alive));
        // SAFETY: signals the program this test started and has not waited for.
        unsafe { libc::kill(top.id() as i32, signal) };
        top.wait().unwrap();
        // One that is killed cannot stop anything: the others notice.
        wait("the end of both", &|| !pids.iter().any(alive)).await;
        std::fs::remove_file(path("work/hold")).unwrap();
        for name in ["text0", "text1"] {
            std::fs::write(path("work").join(name), "").unwrap();
        }
    }
}
