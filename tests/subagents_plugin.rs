//! `mote.subagents` in a real session. The agents are the real program, and
//! their model is a scripted server on loopback. No model is called (ADR 0080).

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mote::contracts::{Fault, InvokeOutcome, Status};
use mote::remote::client::Program;
use mote::terminal::{InputEvent, SessionPort};
use serde_json::{Value, json};

use crate::plugin_session;
use crate::plugin_terminal;
use plugin_session::Session;
use plugin_terminal::Terminal;

/// The model of every agent. It echoes the newest message. `HOLD` in a message
/// makes it wait for [`Endpoint::release`], and `CALL {json}` makes it call the
/// `agent` tool and then echo the result.
struct Endpoint {
    origin: String,
    seen: Arc<Mutex<Vec<Value>>>,
    held: Arc<AtomicBool>,
}

impl Endpoint {
    fn start() -> Endpoint {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let held = Arc::new(AtomicBool::new(true));
        let (log, hold) = (Arc::clone(&seen), Arc::clone(&held));
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let (log, hold) = (Arc::clone(&log), Arc::clone(&hold));
                std::thread::spawn(move || answer(stream.unwrap(), &log, &hold));
            }
        });
        Endpoint { origin, seen, held }
    }

    fn release(&self) {
        self.held.store(false, Ordering::SeqCst);
    }

    /// Requests whose newest message contains `text`.
    fn asked(&self, text: &str) -> Vec<Value> {
        let seen = self.seen.lock().unwrap();
        let newest = |body: &&Value| newest(body).1.contains(text);
        seen.iter().filter(newest).cloned().collect()
    }

    async fn until_asked(&self, text: &str) -> Value {
        for _ in 0..1000 {
            if let Some(body) = self.asked(text).pop() {
                return body;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("no agent asked {text:?}");
    }
}

/// Role and text of the last message.
fn newest(body: &Value) -> (String, String) {
    let message = body["messages"].as_array().unwrap().last().unwrap();
    let text = match &message["content"] {
        Value::String(text) => text.clone(),
        parts => parts[0]["text"].as_str().unwrap_or_default().to_string(),
    };
    (message["role"].as_str().unwrap().to_string(), text)
}

fn tools(body: &Value) -> Vec<&str> {
    let tools = body["tools"].as_array().into_iter().flatten();
    tools
        .map(|tool| tool["function"]["name"].as_str().unwrap())
        .collect()
}

fn answer(mut stream: TcpStream, log: &Mutex<Vec<Value>>, held: &AtomicBool) {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 8192];
    let body: Value = loop {
        let read = stream.read(&mut chunk).unwrap_or(0);
        if read == 0 {
            return;
        }
        bytes.extend_from_slice(&chunk[..read]);
        let Some(head) = bytes.windows(4).position(|part| part == b"\r\n\r\n") else {
            continue;
        };
        if let Ok(body) = serde_json::from_slice(&bytes[head + 4..]) {
            break body;
        }
    };
    log.lock().unwrap().push(body.clone());
    let (role, text) = newest(&body);
    while text.contains("HOLD") && held.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(5));
    }
    let delta = match text.split_once("CALL ").filter(|_| role == "user") {
        Some((_, args)) => json!({"tool_calls": [{"index": 0, "id": "c1", "type": "function",
            "function": {"name": "agent", "arguments": args}}]}),
        None if text == "and four?" => {
            json!({"content": format!("answer to {text}"), "reasoning": "child thinking is not its answer"})
        }
        None => json!({"content": format!("answer to {text}")}),
    };
    let reason = if delta.get("content").is_some() {
        "stop"
    } else {
        "tool_calls"
    };
    let events = [
        json!({"id": "a", "choices": [{"index": 0, "delta": delta}]}),
        json!({"id": "a", "choices": [{"index": 0, "delta": {}, "finish_reason": reason}],
            "usage": {"prompt_tokens": 1200, "completion_tokens": 34, "total_tokens": 1234}}),
    ];
    let mut reply = String::from(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n",
    );
    for event in events {
        reply.push_str(&format!("data: {event}\n\n"));
    }
    reply.push_str("data: [DONE]\n\n");
    let _ = stream.write_all(reply.as_bytes());
}

/// Agents run with nothing but these variables, so no test can find the
/// credentials or settings of whoever runs it.
fn mote(root: &Path, endpoint: &Endpoint) -> Program {
    let config = root.join("config/mote");
    std::fs::create_dir_all(&config).unwrap();
    let connections = json!({"box": {
        "api": "openai-chat", "base_url": format!("{}/v1", endpoint.origin), "auth": "none",
        "models": [{"id": "m", "context_window": 64000, "max_output_tokens": 4096},
            {"id": "small", "context_window": 64000, "max_output_tokens": 4096}],
    }});
    std::fs::write(config.join("connections.json"), connections.to_string()).unwrap();
    let clean = format!(
        "exec env -i HOME='{}' XDG_CONFIG_HOME='{}' NO_PROXY=127.0.0.1 PATH=\"$PATH\" \
         MOTE_SUBAGENT=\"$MOTE_SUBAGENT\" '{}' --init '{}' \"$@\"",
        root.join("home").display(),
        root.join("config").display(),
        env!("CARGO_BIN_EXE_mote"),
        root.join("user.lua").display(),
    );
    Program {
        path: "/bin/sh".into(),
        args: vec!["-c".into(), clean, "sh".into()],
    }
}

/// `opts` are fields of the plugin's options. `files` are agents of the project.
async fn open(endpoint: &Endpoint, opts: &str, files: &[(&str, &str)]) -> Session {
    open_with("", endpoint, opts, files).await
}

/// A command of the user's own, built on what the plugin exports.
const COMMAND: &str = "mote.commands.register('agents', function(ctx)
    mote.extensions.get('mote.subagents', ctx.arguments[1])(ctx.arguments[2])
end, { description = 'Show or stop an agent' })";

/// `before` is Lua that the user's `init.lua` runs first.
async fn open_with(
    before: &str,
    endpoint: &Endpoint,
    opts: &str,
    files: &[(&str, &str)],
) -> Session {
    let plugins = format!(
        "{{ 'mote.subagents', opts = {{ {opts} models = {{ {{ name = 'm', connection = 'box', model = 'm' }}, \
         {{ name = 'fast', connection = 'box', model = 'small' }} }} }} }}, 'mote.processes', 'mote.dock', 'mote.activity'"
    );
    Session::open_with(
        &format!("{COMMAND}\n{before}"),
        &plugins,
        |root, headless| {
            for (name, text) in files {
                let path = root.join("work/.agents/agents").join(name);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, text).unwrap();
            }
            headless.with_program(mote(root, endpoint))
        },
    )
    .await
}

fn start(task: &str) -> Value {
    json!({ "action": "start", "task": task, "title": "Look around", "model": "m" })
}

fn waiting(task: &str) -> Value {
    let mut args = start(task);
    args["wait"] = json!(true);
    args
}

const REVIEWER: &str = "---
name: reviewer
description: Finds bugs
  in a diff
tools:
  - read
  - process
model: fast
---

Review only the diff.
";

#[tokio::test]
async fn an_agent_answers_with_a_message_and_goes_on_when_told_more() {
    let endpoint = Endpoint::start();
    let session = open(&endpoint, "", &[]).await;
    let (status, text) = session.call("agent", start("count to HOLD three")).await;
    assert_eq!(status, Status::Succeeded, "{text}");
    assert_eq!(
        text,
        "Agent general (a1) started on m: Look around\nYou get a message with its answer."
    );
    let (_, listed) = session.call("agent", json!({ "action": "list" })).await;
    assert!(listed.starts_with("a1  general  running, "), "{listed}");
    session.expect_answers(1);
    endpoint.release();
    let told = session.message("Agent general (a1) finished after").await;
    assert!(
        told.ends_with("s on m: Look around\n\nanswer to count to HOLD three"),
        "{told}"
    );

    // It is told who it is, and has neither `process` nor what hides it.
    let asked = &endpoint.asked("count to")[0];
    let prompt = asked["messages"][0]["content"].to_string();
    assert!(
        prompt.starts_with("\"You are `general`, a subagent in Mote. "),
        "{prompt}"
    );
    assert!(!prompt.contains("You are Mote"), "{prompt}");
    assert!(prompt.contains("Say what you did not check"), "{prompt}");
    let names = tools(asked);
    assert!(
        names.contains(&"read") && names.contains(&"agent"),
        "{names:?}"
    );
    assert!(!names.contains(&"process"), "{names:?}");

    let more = json!({ "action": "message", "id": "a1", "text": "and four?", "wait": true });
    let (status, text) = session.call("agent", more).await;
    assert_eq!(status, Status::Succeeded, "{text}");
    assert!(text.ends_with("answer to and four?"), "{text}");
    assert!(!text.contains("child thinking is not its answer"), "{text}");
    let asked = endpoint.asked("and four?")[0]["messages"].to_string();
    assert!(
        asked.contains("count to HOLD three"),
        "it remembers: {asked}"
    );
    let (_, text) = session
        .call("agent", json!({ "action": "output", "id": "a1" }))
        .await;
    assert!(
        text.contains(": finished, m, ")
            && text.contains(", 1.2k tokens, Look around\nAnswer:\nanswer to and four?"),
        "{text}"
    );
    assert_eq!(session.messages().len(), 1, "a waiting call reports itself");
}

#[tokio::test]
async fn agents_come_from_the_nearest_file_and_broken_ones_are_named() {
    let endpoint = Endpoint::start();
    let files = [
        ("reviewer.md", REVIEWER),
        (
            "secret.md",
            "---\ndescription: Not for you\nhidden: true\n---\nWhisper.",
        ),
        (
            "general.md",
            "---\ndescription: 'Mine: all # of it' # really\n---\nMy own words.",
        ),
        ("red.md", "---\ndescription: x\ncolor: red\n---\nHi"),
        ("odd.md", "---\ndescription: x\npermissionMode: plan\n---\n"),
        ("bare.md", "Just text"),
        ("none.md", "---\nname: none\n---\nHi"),
        (
            "lost.md",
            "---\ndescription: x\ntools: read, teleport\n---\nHi",
        ),
        ("notes.txt", "not an agent"),
    ];
    let session = open(&endpoint, "", &files).await;
    let (status, text) = session
        .call(
            "agent",
            json!({ "action": "start", "agent": "reviewer", "task": "check", "wait": true }),
        )
        .await;
    assert_eq!(status, Status::Succeeded, "{text}");
    let asked = &endpoint.asked("check")[0];
    assert_eq!(asked["model"], "small");
    assert_eq!(tools(asked), ["read"], "`hide` wins over the file");
    assert!(
        asked["messages"]
            .to_string()
            .contains("Review only the diff.")
    );

    let first = format!("{:?}", session.model.requests()[0].input);
    assert!(
        first.contains("- reviewer (fast): Finds bugs in a diff"),
        "{first}"
    );
    assert!(
        first.contains("- general (needs a `model`): Mine: all # of it"),
        "{first}"
    );
    assert!(!first.contains("Not for you"), "{first}");

    let (status, text) = session
        .call(
            "agent",
            json!({ "action": "start", "agent": "odd", "task": "x" }),
        )
        .await;
    assert_eq!(status, Status::Failed);
    assert!(
        text.contains("there is no agent odd; there is: general, lost, reviewer"),
        "{text}"
    );
    let (_, text) = session
        .call(
            "agent",
            json!({ "action": "start", "agent": "lost", "task": "x", "model": "m" }),
        )
        .await;
    assert!(
        text.contains("agent lost wants a tool that does not exist: teleport"),
        "{text}"
    );
    let mut hidden = waiting("psst");
    hidden["agent"] = json!("secret");
    assert_eq!(session.call("agent", hidden).await.0, Status::Succeeded);
}

#[tokio::test]
async fn an_agent_may_start_one_more_level_and_waits_for_it() {
    let endpoint = Endpoint::start();
    let session = open(&endpoint, "", &[]).await;
    let nested = json!({ "action": "start", "task": "deep down", "title": "Deep", "model": "m" });
    let (status, text) = session
        .call("agent", waiting(&format!("CALL {nested}")))
        .await;
    assert_eq!(status, Status::Succeeded, "{text}");
    assert!(
        text.contains("answer to Agent general (a1) finished after")
            && text.ends_with("answer to deep down"),
        "{text}"
    );
    let upper = &endpoint.asked("CALL ")[0];
    let deep = endpoint.asked("deep down");
    let lower = deep.iter().find(|body| newest(body).1 == "deep down");
    let lower = lower.unwrap();
    assert!(tools(upper).contains(&"agent"));
    assert!(!tools(lower).contains(&"agent"), "two levels, no more");
    assert!(
        upper["messages"]
            .to_string()
            .contains("Do the work yourself")
    );
    assert!(
        !lower["messages"]
            .to_string()
            .contains("Do the work yourself")
    );
}

#[tokio::test]
async fn limits_queue_a_waiting_call_and_refuse_the_others() {
    let endpoint = Endpoint::start();
    let session = open(&endpoint, "max_running = 1,", &[]).await;
    session.call("agent", start("HOLD one")).await;
    let (status, text) = session.call("agent", start("two")).await;
    assert_eq!(status, Status::Failed);
    assert!(
        text.contains("1 agents are running, which is the limit"),
        "{text}"
    );
    let release = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(endpoint.asked("three").is_empty(), "it waits for its place");
        endpoint.release();
    };
    let ((status, text), ()) = tokio::join!(session.call("agent", waiting("three")), release);
    assert_eq!(status, Status::Succeeded, "{text}");
    assert!(text.starts_with("Agent general (a2) finished"), "{text}");
    session.message("Agent general (a1) finished").await;
}

#[tokio::test]
async fn a_running_agent_is_corrected_and_stopped() {
    let endpoint = Endpoint::start();
    let session = open(&endpoint, "", &[]).await;
    session.call("agent", start("HOLD on")).await;
    endpoint.until_asked("HOLD on").await;
    let message = json!({ "action": "message", "id": "a1", "text": "be brief" });
    let (_, text) = session.call("agent", message).await;
    assert_eq!(text, "Agent general (a1) reads this at its next step.");
    let (_, text) = session
        .call("agent", json!({ "action": "stop", "id": "a1" }))
        .await;
    assert_eq!(text, "Agent general (a1): stopped.");

    // The agent knows what it stopped, but not what the user did.
    session.call("agent", start("HOLD again")).await;
    let args = vec!["stop".to_string(), "a2".into()];
    let outcome = session.headless.invoke_command("agents", args).await;
    assert_eq!(outcome, Ok(InvokeOutcome::Handled));
    tokio::time::sleep(Duration::from_millis(100)).await;
    session.turn("next").await;
    assert_eq!(
        session.messages(),
        ["The user stopped agent general (a2): Look around"]
    );
    let (status, text) = session
        .call("agent", json!({ "action": "output", "id": "a9" }))
        .await;
    assert_eq!(status, Status::Failed);
    assert!(text.contains("there is no agent run a9"), "{text}");
}

#[tokio::test]
async fn stopping_the_turn_stops_the_agent_it_waits_for() {
    let endpoint = Endpoint::start();
    let session = open(&endpoint, "", &[]).await;
    session.expect_call("agent", waiting("HOLD here"));
    let stop = async {
        endpoint.until_asked("HOLD here").await;
        SessionPort::interrupt(&*session.headless, 1).await.unwrap();
    };
    let (turn, ()) = tokio::join!(session.headless.turn("go".into()), stop);
    assert_eq!(turn, Err(Fault::Cancelled));
    for _ in 0..200 {
        let (_, listed) = session.call("agent", json!({ "action": "list" })).await;
        if listed.starts_with("a1  general  stopped") {
            assert!(session.messages().is_empty(), "{:?}", session.messages());
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the agent still runs");
}

#[tokio::test]
async fn hidden_tools_are_gone_also_for_the_agents_an_agent_starts_and_after_a_reload() {
    let endpoint = Endpoint::start();
    let files = [
        (
            "careful.md",
            "---\ndescription: x\nhide: write, ed*, teleport\n---\nHi",
        ),
        (
            "both.md",
            "---\ndescription: x\ntools: read, edit\nhide: edit\n---\nHi",
        ),
    ];
    let session = open(&endpoint, "", &files).await;
    let nested = json!({ "action": "start", "task": "deep down", "title": "Deep", "model": "m" });
    let mut careful = waiting(&format!("CALL {nested}"));
    careful["agent"] = json!("careful");
    let (status, text) = session.call("agent", careful).await;
    assert_eq!(status, Status::Succeeded, "{text}");
    let deep = endpoint.asked("deep down");
    let deep = deep.iter().find(|body| newest(body).1 == "deep down");
    let upper = &endpoint.asked("CALL ")[0];
    for asked in [upper, deep.unwrap()] {
        let names = tools(asked);
        assert!(
            names.contains(&"read") && names.contains(&"shell"),
            "{names:?}"
        );
        for hidden in ["write", "edit", "process"] {
            assert!(!names.contains(&hidden), "{hidden} in {names:?}");
        }
    }

    session.headless.reload().await.unwrap();
    let more = json!({ "action": "message", "id": "a1", "text": "go on", "wait": true });
    let (status, text) = session.call("agent", more).await;
    assert_eq!(status, Status::Succeeded, "{text}");
    let names = &endpoint.asked("go on")[0];
    assert!(!tools(names).contains(&"write"), "{:?}", tools(names));

    let mut both = waiting("check");
    both["agent"] = json!("both");
    assert_eq!(session.call("agent", both).await.0, Status::Succeeded);
    assert_eq!(
        tools(&endpoint.asked("check")[0]),
        ["read"],
        "`hide` wins over `tools`"
    );
    // Only an agent that has the tool hears about starting agents.
    let about = ["# Agents", "Start another agent"];
    for (task, told) in [("CALL ", true), ("check", false)] {
        let prompt = endpoint.asked(task)[0]["messages"][0]["content"].to_string();
        for text in about {
            assert_eq!(prompt.contains(text), told, "{task}: {text:?} in {prompt}");
        }
    }
    // What one agent may not use, the main one still can.
    let main = session.call("write", json!({ "path": "a", "content": "b" }));
    assert_eq!(main.await.0, Status::Succeeded);
}

#[tokio::test]
async fn the_readme_leaves_a_plugin_out_of_agents() {
    let readme = include_str!("../plugins/subagents/README.md");
    let part = |from: &str, to: &str| {
        let start = readme.find(from).unwrap();
        &readme[start..start + readme[start..].find(to).unwrap()]
    };
    let top = part("local text = os.getenv", "```");
    let every = part("{ \"mote.infinite-context\", enabled = os.getenv", "\n");
    let named = part("{ \"mote.infinite-context\", enabled = agent", "\n");
    let reviewer = "---\ndescription: x\n---\nHi";
    for (entry, general_has_it) in [(every, false), (named, true)] {
        let endpoint = Endpoint::start();
        let plugins = format!(
            "{entry} {{ 'mote.subagents', opts = {{ models = {{ \
             {{ name = 'm', connection = 'box', model = 'm' }} }} }} }}"
        );
        let session = Session::open_with(top, &plugins, |root, headless| {
            let folder = root.join("work/.agents/agents");
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("reviewer.md"), reviewer).unwrap();
            headless.with_program(mote(root, &endpoint))
        })
        .await;
        for (agent, has_it) in [("general", general_has_it), ("reviewer", false)] {
            let mut args = waiting(&format!("ask {agent}"));
            args["agent"] = json!(agent);
            let (status, text) = session.call("agent", args).await;
            assert_eq!(status, Status::Succeeded, "{text}");
            let asked = &endpoint.asked(&format!("ask {agent}"))[0];
            let names = tools(asked);
            assert!(names.contains(&"read"), "{names:?}");
            assert_eq!(
                names.contains(&"infinite_context_search"),
                has_it,
                "{agent}: {names:?}"
            );
        }
        let main = format!("{:?}", session.model.requests()[0].tools);
        assert!(main.contains("\"infinite_context_search\""), "{main}");
    }
}

#[tokio::test]
async fn an_agent_from_before_a_reload_still_answers_and_goes_on() {
    let endpoint = Endpoint::start();
    let session = open(&endpoint, "", &[]).await;
    session
        .call("agent", waiting("remember the number 7"))
        .await;
    session.headless.reload().await.unwrap();
    let (_, listed) = session.call("agent", json!({ "action": "list" })).await;
    assert_eq!(listed, "a1  general  saved, m  Look around");
    let (_, text) = session
        .call("agent", json!({ "action": "output", "id": "a1" }))
        .await;
    assert_eq!(
        text,
        "Agent general (a1): saved, m, Look around\nAnswer:\nanswer to remember the number 7"
    );
    let more = json!({ "action": "message", "id": "a1", "text": "which number?", "wait": true });
    let (status, text) = session.call("agent", more).await;
    assert_eq!(status, Status::Succeeded, "{text}");
    let asked = endpoint.asked("which number?")[0]["messages"].to_string();
    assert!(asked.contains("remember the number 7"), "{asked}");
    let (_, text) = session.call("agent", waiting("new")).await;
    assert!(text.starts_with("Agent general (a2) finished"), "{text}");
}

#[tokio::test]
async fn launch_prompt_and_notify_change_or_refuse_a_run() {
    let endpoint = Endpoint::start();
    let opts = r#"
        launch = function(run)
            if run.task:find("forbidden") then return nil, "not today" end
            run.model, run.tools = "small", { "re*" }
            return run
        end,
        prompt = function(default, run) return "You are " .. run.agent .. "." end,
        notify = function(run, event) return { text = run.id .. " " .. event.kind .. " " .. run.answer } end,
    "#;
    let session = open(&endpoint, opts, &[]).await;
    let (status, text) = session.call("agent", start("forbidden fruit")).await;
    assert_eq!(status, Status::Failed);
    assert!(text.contains("not today"), "{text}");
    session.call("agent", start("HOLD it")).await;
    session.expect_answers(1);
    endpoint.release();
    let told = session.message("a1").await;
    assert_eq!(told, "a1 finished answer to HOLD it");
    let asked = &endpoint.asked("HOLD it")[0];
    assert_eq!(asked["model"], "small");
    assert_eq!(tools(asked), ["read"]);
    let prompt = asked["messages"].to_string();
    assert!(
        prompt.contains("You are general.") && !prompt.contains("a subagent in Mote"),
        "{prompt}"
    );
}

#[tokio::test]
async fn an_agent_that_cannot_start_says_why() {
    let endpoint = Endpoint::start();
    let opts = "launch = function(run) run.connection = 'nowhere' return run end,";
    let session = open(&endpoint, opts, &[]).await;
    let (status, text) = session.call("agent", start("anything")).await;
    assert_eq!(status, Status::Failed);
    assert!(
        text.contains("agent general (a1) could not start: ") && text.contains("nowhere"),
        "{text}"
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(session.messages().is_empty(), "{:?}", session.messages());
}

/// Another plugin starts an agent, follows it and shows its rows.
const FRIEND: &str = r#"{ name = "friend", setup = function()
    local seen = {}
    mote.on("subagents.changed", function(event) seen[#seen + 1] = event.what end)
    local function agents(name) return mote.extensions.get("mote.subagents", name) end
    mote.commands.register("ask", function(ctx)
        local run = agents("start")({ task = ctx.arguments[1], agent = "secret", connection = "box", model = "m" })
        assert(run.running and run.pid and run.title == "HOLD the line")
    end)
    mote.commands.register("tell", function(ctx) agents("message")("a1", ctx.arguments[1]) end)
    mote.ui.register_view({ id = "seen", area = "above-composer", render = function()
        local rows = agents("dock_rows")()
        local row = rows[1]
        local run = agents("list")()[1]
        return { text = mote.json.encode({ seen = seen, status = row and row.status, detail = row and row.detail,
            rows = #rows, answer = run and run.answer, can_stop = row and row.stop ~= nil, problems = #mote.extensions.owners() }) }
    end })
end }"#;

#[tokio::test]
async fn another_plugin_starts_an_agent_and_silence_is_reported() {
    let endpoint = Endpoint::start();
    let secret = "---\ndescription: Not for the model\nhidden: true\n---\nWhisper.";
    let plugins = "{ 'mote.subagents', opts = { quiet_after = 60 } }";
    let session = Session::open(plugins, |root, headless| {
        let agents = root.join("home/.agents/agents");
        std::fs::create_dir_all(&agents).unwrap();
        std::fs::write(agents.join("secret.md"), secret).unwrap();
        let init = std::fs::read_to_string(root.join("user.lua")).unwrap();
        let friend = format!("return {{ {FRIEND}, ");
        std::fs::write(
            root.join("user.lua"),
            init.replacen("return { ", &friend, 1),
        )
        .unwrap();
        headless.with_program(mote(root, &endpoint))
    })
    .await;
    let host = session.headless.ui_host().unwrap();
    let shown = async || -> Value {
        let view = host.refresh_view("friend", "seen", vec![json!({})], None);
        let view = view.await.unwrap();
        serde_json::from_str(view.tree["text"].as_str().unwrap()).unwrap()
    };
    let command = async |name: &str, text: &str| {
        let outcome = session
            .headless
            .invoke_command(name, vec![text.to_string()])
            .await;
        assert_eq!(outcome, Ok(InvokeOutcome::Handled));
    };
    command("ask", "HOLD the line").await;
    let row = shown().await;
    assert!(
        row["status"].as_str().unwrap().starts_with("running, "),
        "{row}"
    );
    assert_eq!(
        (&row["detail"], &row["can_stop"]),
        (&json!("HOLD the line"), &json!(true))
    );

    // No terminal is attached: the runtime's clock alone gets here.
    let pass = async |time: u64| {
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(time)).await;
        tokio::time::resume();
    };
    let warnings = || {
        let messages = session.messages();
        let quiet = messages.iter().filter(|m| m.contains("no progress"));
        quiet.count()
    };
    endpoint.until_asked("HOLD the line").await;
    pass(50).await;
    session.turn("not yet").await;
    assert_eq!(warnings(), 0);
    // The report wakes the main agent. The last sign of life can have come a
    // little late, and the wait starts there.
    session.expect_answers(1);
    for _ in 0..70 {
        if warnings() == 1 {
            break;
        }
        pass(1).await;
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let told = session.message("has shown no progress").await;
    assert!(
        told.ends_with("s: HOLD the line\nLast: nothing yet"),
        "{told}"
    );
    // Once is enough while nothing changes.
    pass(300).await;
    session.turn("still nothing").await;
    assert_eq!(warnings(), 1);

    session.expect_answers(1);
    endpoint.release();
    let told = session.message("Agent secret (a1) finished").await;
    // It answered, so its last sign of life starts no wait that ends.
    pass(300).await;
    session.turn("after the end").await;
    assert_eq!(warnings(), 1);
    assert!(told.ends_with("answer to HOLD the line"), "{told}");
    let row = shown().await;
    assert_eq!(
        (&row["answer"], &row["rows"]),
        (&json!("answer to HOLD the line"), &json!(0)),
        "a finished agent has no row"
    );
    let seen = row["seen"].as_array().unwrap();
    assert_eq!(
        (&seen[0], seen.last().unwrap()),
        (&json!("started"), &json!("ended"))
    );

    session.expect_answers(1);
    command("tell", "thanks").await;
    session.message("answer to thanks").await;
    assert!(
        host.live_diagnostics().is_empty(),
        "{:?}",
        host.live_diagnostics()
    );
}

/// The recipe in the README, as it is written there.
#[tokio::test]
async fn the_readme_gives_each_run_its_own_worktree() {
    let readme = include_str!("../plugins/subagents/README.md");
    let start = readme.find("launch = function(run)\n").unwrap();
    let end = start + readme[start..].find("\nend\n").unwrap() + "\nend".len();
    let endpoint = Endpoint::start();
    let session = open(&endpoint, &format!("{},", &readme[start..end]), &[]).await;
    let setup = "git init -q && git -c user.name=t -c user.email=t@example.com commit -q --allow-empty -m one";
    let (status, text) = session.call("shell", json!({ "command": setup })).await;
    assert_eq!(status, Status::Succeeded, "{text}");
    for task in ["one", "two"] {
        let (status, text) = session.call("agent", waiting(task)).await;
        assert_eq!(status, Status::Succeeded, "{text}");
    }
    let work = session.work().canonicalize().unwrap();
    let saved = session
        .headless
        .byte_store()
        .unwrap()
        .root()
        .join("agent-sessions/sessions.sqlite3");
    assert!(saved.is_file());
    let db = rusqlite::Connection::open(saved).unwrap();
    let mut statement = db.prepare("SELECT directory FROM sessions").unwrap();
    let folders = statement
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(folders.len(), 2);
    assert_ne!(folders[0], folders[1]);
    for folder in &folders {
        assert!(
            Path::new(folder).starts_with(work.join(".worktrees")),
            "{folder}"
        );
        assert!(!Path::new(folder).join(".mote").exists());
    }
    assert!(!work.join(".mote").exists());
    // Both sessions can be reopened from the main session's store.
    let (_, text) = session
        .call(
            "agent",
            json!({ "action": "message", "id": "a1", "text": "more", "wait": true }),
        )
        .await;
    assert!(text.ends_with("answer to more"), "{text}");
}

#[tokio::test]
async fn a_store_override_accepts_session_relative_and_home_paths() {
    let endpoint = Endpoint::start();
    for (option, expected) in [
        ("custom agents", "work/custom agents"),
        ("~/custom agents", "home/custom agents"),
    ] {
        let session = open(&endpoint, &format!("store = {option:?},"), &[]).await;
        let (status, text) = session.call("agent", waiting("where is this saved?")).await;
        assert_eq!(status, Status::Succeeded, "{text}");
        let work = session.work();
        let root = work.parent().unwrap();
        assert!(root.join(expected).join("sessions.sqlite3").is_file());
        assert!(!root.join("store/agent-sessions").exists());
    }
}

const BACK: &str = "esc to go back";

#[tokio::test]
async fn an_agents_conversation_replaces_the_transcript_and_takes_what_is_typed() {
    let endpoint = Endpoint::start();
    let session = open(&endpoint, "", &[]).await;
    let (status, text) = session.call("agent", start("count to HOLD three")).await;
    assert_eq!(status, Status::Succeeded, "{text}");
    endpoint.until_asked("count to HOLD three").await;

    let terminal = Terminal::open(&session);
    let main = |transcript: &str, live: &str| transcript.contains("go") && !live.contains(BACK);
    terminal.until("showed the main conversation", main).await;
    terminal.write("for main");
    terminal
        .until("took the draft", |_, live| live.contains("for main"))
        .await;
    session
        .headless
        .invoke("agents", vec!["show".into(), "a1".into()])
        .await
        .unwrap();
    let (transcript, live) = terminal
        .until("showed the agent", |transcript, live| {
            transcript.contains("count to HOLD three") && live.contains(BACK)
        })
        .await;
    assert!(live.contains(" Agent general · m · Look around "), "{live}");
    assert!(live.contains("Message general…"), "{live}");
    assert!(transcript.starts_with("── Agent general · m · Look around ──"));
    // The list of agents is about the main conversation.
    assert!(
        !live.contains("Agents\n") && !live.contains("1 agent"),
        "{live}"
    );
    assert!(live.contains("working"), "{live}");
    assert!(!transcript.contains("started general"), "{transcript}");
    assert!(!live.contains("for main"), "{live}");

    // A correction from the user, while the main agent works on something else.
    terminal.send("also four");
    let (status, _) = session.call("agent", json!({ "action": "list" })).await;
    assert_eq!(status, Status::Succeeded);
    session.expect_answers(1);
    endpoint.release();
    let (transcript, _) = terminal
        .until("showed the answer", |transcript, _| {
            transcript.contains("answer to also four")
        })
        .await;
    assert!(!transcript.contains("general  running"), "{transcript}");
    let message = session.message("Agent general (a1) finished").await;
    assert!(message.ends_with("answer to also four"), "{message}");

    // What belongs to the main conversation is refused, and the text stays.
    terminal.send("/compact");
    terminal
        .until("refused /compact", |transcript, live| {
            transcript.contains("/compact belongs to the main conversation")
                && live.contains("/compact")
        })
        .await;

    // The finished agent goes on. The main agent hears of it, but does not
    // start working for it.
    for _ in 0.."/compact".len() {
        terminal.input.push(InputEvent::Backspace);
    }
    let asked = session.model.attempts();
    terminal.send("and five");
    terminal
        .until("went on", |transcript, _| {
            transcript.contains("answer to and five")
        })
        .await;
    terminal.write("for the agent");
    terminal
        .until("took the draft", |_, live| live.contains("for the agent"))
        .await;
    assert_eq!(session.model.attempts(), asked);

    terminal.input.push(InputEvent::Escape);
    let (_, live) = terminal
        .until("went back", |transcript, live| {
            transcript.contains("started general") && !live.contains(BACK)
        })
        .await;
    assert!(
        live.contains("for main") && !live.contains("for the agent"),
        "{live}"
    );
    // It hears of it a moment later, and reads it whenever it works next.
    let mut told = None;
    for _ in 0..20 {
        session.call("agent", json!({ "action": "list" })).await;
        let messages = session.messages();
        told = messages
            .into_iter()
            .find(|m| m.contains("The user wrote to this agent"));
        if told.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let told = told.expect("the main agent hears of it");
    assert!(told.ends_with("answer to and five"), "{told}");
    terminal
        .until("listed the finished agent nowhere", |_, live| {
            !live.contains("Agents\n") && !live.contains("1 agent")
        })
        .await;

    // Its process is gone, and it opens again with all it said and the draft.
    session
        .headless
        .invoke("agents", vec!["show".into(), "a1".into()])
        .await
        .unwrap();
    terminal
        .until("opened again", |transcript, live| {
            transcript.contains("answer to and five") && live.contains("for the agent")
        })
        .await;
}

#[tokio::test]
async fn enter_in_the_dock_opens_an_agent_and_the_main_row_goes_back() {
    let endpoint = Endpoint::start();
    let session = open(&endpoint, "", &[]).await;
    session.call("agent", start("count to HOLD three")).await;
    endpoint.until_asked("count to HOLD three").await;
    let terminal = Terminal::open(&session);
    terminal
        .until("showed the agents", |_, live| live.contains("1 agent"))
        .await;
    // The list is the plugin's own, and the dock has the agent too.
    terminal
        .until("listed the agent", |_, live| {
            live.contains("Agents\n╰ ") && live.contains(" Look around · ")
        })
        .await;
    terminal.input.push(InputEvent::Down);
    terminal
        .until("listed them", |_, live| {
            live.contains("› • general · running") && live.contains("enter open")
        })
        .await;
    terminal.input.push(InputEvent::Enter);
    terminal
        .until("showed the agent", |_, live| live.contains(BACK))
        .await;

    terminal.input.push(InputEvent::Down);
    let (_, live) = terminal
        .until("listed them", |_, live| live.contains("enter open"))
        .await;
    assert!(live.contains("main") && live.contains("· open"), "{live}");
    terminal.input.push(InputEvent::Up);
    terminal
        .until("chose main", |_, live| live.contains("›   main"))
        .await;
    terminal.input.push(InputEvent::Enter);
    terminal
        .until("went back", |_, live| !live.contains(BACK))
        .await;

    // An agent that is stopped while it is on screen leaves the main one there.
    session
        .headless
        .invoke("agents", vec!["show".into(), "a1".into()])
        .await
        .unwrap();
    terminal
        .until("showed the agent", |_, live| live.contains(BACK))
        .await;
    session
        .headless
        .invoke("agents", vec!["stop".into(), "a1".into()])
        .await
        .unwrap();
    terminal
        .until("went back", |transcript, live| {
            // It ends while it is shown, or while the terminal asks it again.
            transcript.contains("Agent general has ended") && !live.contains(BACK)
        })
        .await;
    assert!(!terminal.running.is_finished());
}

#[tokio::test]
async fn the_list_of_agents_fits_its_width_and_can_be_changed() {
    let endpoint = Endpoint::start();
    let files = [(
        "reviewer.md",
        "---\ndescription: x\ncolor: warning\n---\nHi",
    )];
    let session = open(
        &endpoint,
        "widget = { max_rows = 2, frames = { '*' } },",
        &files,
    )
    .await;
    let host = session.headless.ui_host().unwrap();
    let drawn_in = async |width: usize, height: usize| -> Value {
        let ctx = json!({ "width": width, "height": height, "now_ms": 0 });
        let view = host.refresh_view("mote.subagents", "agents", vec![ctx], None);
        view.await.unwrap().tree
    };
    let drawn = async |width: usize| drawn_in(width, 0).await;
    let rows = |tree: &Value| -> Vec<String> {
        let lines = tree["lines"].as_array().cloned().unwrap_or_default();
        let row = |line: &Value| {
            let spans = line["spans"].as_array().unwrap();
            spans
                .iter()
                .map(|span| span["text"].as_str().unwrap())
                .collect()
        };
        lines.iter().map(row).collect()
    };
    assert!(rows(&drawn(80).await).is_empty(), "nothing runs");

    let mut review = start("HOLD one");
    review["agent"] = json!("reviewer");
    review["title"] = json!("Check the whole session diff");
    session.call("agent", review).await;
    let tree = drawn(80).await;
    let wide = rows(&tree);
    assert_eq!(wide[0], "Agents");
    assert!(wide[1].starts_with("╰ * reviewer · m · Check the whole session diff · "));
    assert!(wide[1].ends_with(" · thinking"), "{wide:?}");
    let name = &tree["lines"][1]["spans"][3];
    assert_eq!(
        (&name["text"], &name["token"]),
        (&json!("reviewer"), &json!("warning"))
    );

    // The name goes first, then the end of the title. The time stays.
    for width in [44, 36] {
        let narrow = rows(&drawn(width).await);
        assert!(!narrow[1].contains("reviewer"), "{narrow:?}");
        assert!(
            narrow[1].contains("Check") && narrow[1].contains("s · "),
            "{narrow:?}"
        );
        assert!(narrow[1].chars().count() <= width, "{narrow:?}");
    }

    for task in ["HOLD two", "HOLD three"] {
        session.call("agent", start(task)).await;
    }
    let many = rows(&drawn(80).await);
    assert_eq!(many.len(), 4, "{many:?}");
    assert!(many[2].starts_with("│ * m · Look around · "), "{many:?}");
    assert_eq!(many[3], "╰ +1 more");

    // With less room, the last row still says how many there are.
    for (height, more) in [(3, "╰ +2 more"), (2, "╰ +3 more"), (1, "╰ +3 more")] {
        let few = rows(&drawn_in(80, height).await);
        assert_eq!(
            (few.len(), few[height - 1].as_str()),
            (height, more),
            "{few:?}"
        );
    }
}

#[tokio::test]
async fn the_list_of_agents_takes_other_parts_words_and_a_drawing_of_its_own() {
    let endpoint = Endpoint::start();
    let parts = "widget = { heading = '', frames = {}, separator = ' / ', rail = { last = '> ' },
        parts = { 'id', 'title', 'activity', 'model' }, words = { thinking = 'busy' } },";
    let own = "widget = { render = function(runs, ctx, default)
        return { text = #runs .. ' of ' .. ctx.width .. ' ' .. runs[1].title .. ' ' .. #default.lines }
    end },";
    let mut drawn = Vec::new();
    for opts in [parts, own, "widget = false,"] {
        let session = open(&endpoint, opts, &[]).await;
        session.call("agent", start("HOLD one")).await;
        let host = session.headless.ui_host().unwrap();
        let ctx = json!({ "width": 60, "height": 0, "now_ms": 0 });
        let view = host.refresh_view("mote.subagents", "agents", vec![ctx], None);
        drawn.push(view.await.map(|view| view.tree).ok());
    }
    let lines = drawn[0].as_ref().unwrap()["lines"].as_array().unwrap();
    assert_eq!(lines.len(), 1, "no heading: {lines:?}");
    let row: String = lines[0]["spans"]
        .as_array()
        .unwrap()
        .iter()
        .map(|span| span["text"].as_str().unwrap())
        .collect();
    assert_eq!(row, "> a1 / Look around / busy / m");
    assert_eq!(drawn[1].as_ref().unwrap()["text"], "1 of 60 Look around 2");
    assert_eq!(drawn[2], None, "`false` registers no view");
}

#[tokio::test]
async fn a_look_can_draw_the_row_that_names_another_session() {
    let own = "return { text = '<< ' .. ctx.title .. ' ' .. ctx.detail .. ' ' .. ctx.token .. (ctx.active and ' at work ' or ' ') .. ('x'):rep(200) }";
    let cases = [
        (
            own,
            "<< Agent general m · Look around accent at work xx",
            false,
        ),
        ("return nil", " Agent general · m · Look around ", true),
        ("return false", "Message general…", false),
        ("error('no')", " Agent general · m · Look around ", true),
    ];
    for (body, wanted, native) in cases {
        let endpoint = Endpoint::start();
        let hook = format!("mote.ui.register_shown(function(ctx) {body} end)");
        let session = open_with(&hook, &endpoint, "widget = false,", &[]).await;
        session.call("agent", start("count to HOLD three")).await;
        endpoint.until_asked("count to HOLD three").await;
        let terminal = Terminal::open(&session);
        let open = vec!["show".into(), "a1".into()];
        session.headless.invoke("agents", open).await.unwrap();
        let (_, live) = terminal
            .until("showed the agent", |transcript, live| {
                transcript.contains("count to HOLD three") && live.contains(wanted)
            })
            .await;
        assert_eq!(live.contains(BACK), native, "{body}: {live}");
        assert!(!live.contains(&"x".repeat(100)), "{body}: cut off: {live}");
        terminal.input.push(InputEvent::Escape);
        terminal
            .until("went back", |transcript, live| {
                transcript.contains("started general") && !live.contains("<<")
            })
            .await;
    }
}

/// The model and effort of the requests that `task` made.
fn models(endpoint: &Endpoint, task: &str) -> Vec<Value> {
    let asked = endpoint.asked(task);
    asked.iter().map(|body| body["model"].clone()).collect()
}

/// `opts` are all the options, so `/model` says which models there are.
async fn open_general(
    endpoint: &Endpoint,
    opts: &str,
    model: Option<&str>,
    files: &[(&str, &str)],
) -> Session {
    let plugins = format!("{{ 'mote.subagents', opts = {{ {opts} }} }}");
    Session::open_with(COMMAND, &plugins, |root, headless| {
        for (name, text) in files {
            let path = root.join("work/.agents/agents").join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let mut program = mote(root, endpoint);
        // The scripted model of the main session is none that an agent has.
        if let Some(model) = model {
            program.args[1] = program.args[1].replace(
                "\"$@\"",
                &format!("\"$@\" --connection box --model {model}"),
            );
        }
        headless.with_program(program)
    })
    .await
}

#[tokio::test]
async fn the_general_agent_needs_a_model_unless_an_option_gives_one() {
    let endpoint = Endpoint::start();
    let task = |model: Option<&str>| {
        let mut args = json!({ "action": "start", "task": "count", "wait": true });
        if let Some(model) = model {
            args["model"] = json!(model);
        }
        args
    };

    let session = open(&endpoint, "", &[]).await;
    let (status, text) = session.call("agent", task(None)).await;
    assert_eq!(status, Status::Failed);
    assert!(
        text.contains("agent general has no model of its own, so name a `model`: m, fast"),
        "{text}"
    );
    // With `models`, a call can name no other.
    let (status, _) = session.call("agent", task(Some("huge"))).await;
    assert_eq!(status, Status::Rejected);
    assert!(endpoint.asked("count").is_empty());

    let session = open(&endpoint, "general = { model = 'fast' },", &[]).await;
    let (status, text) = session.call("agent", task(None)).await;
    assert_eq!(status, Status::Succeeded, "{text}");
    assert_eq!(models(&endpoint, "count"), ["small"]);
    let first = format!("{:?}", session.model.requests()[0].input);
    assert!(first.contains("- general (fast): "), "{first}");
    // A call still has the last word.
    let (status, text) = session.call("agent", task(Some("m"))).await;
    assert_eq!(status, Status::Succeeded, "{text}");
    assert_eq!(models(&endpoint, "count"), ["small", "m"]);

    // The option is for the agent that comes with the plugin.
    let own = [("general.md", "---\ndescription: Mine\n---\nHi")];
    let session = open(&endpoint, "general = { model = 'fast' },", &own).await;
    let (status, text) = session.call("agent", task(None)).await;
    assert_eq!(status, Status::Failed);
    assert!(text.contains("agent general has no model"), "{text}");
}

#[tokio::test]
async fn an_agent_can_inherit_the_model_and_says_which_one_it_got() {
    let endpoint = Endpoint::start();
    let session = open_general(
        &endpoint,
        "general = { model = 'inherit' }",
        Some("small"),
        &[],
    )
    .await;
    let mut args = json!({ "action": "start", "task": "count to HOLD three", "title": "Count", "model": "huge" });
    let (status, text) = session.call("agent", args.clone()).await;
    assert_eq!(status, Status::Failed);
    assert!(
        text.contains("an agent cannot have the model huge; there is: "),
        "{text}"
    );
    args.as_object_mut().unwrap().remove("model");
    let (status, text) = session.call("agent", args).await;
    assert_eq!(status, Status::Succeeded, "{text}");
    assert!(
        text.starts_with("Agent general (a1) started on small: Count"),
        "{text}"
    );
    let body = endpoint.until_asked("count to HOLD three").await;
    assert_eq!(body["model"], "small");
    let (_, listed) = session.call("agent", json!({ "action": "list" })).await;
    assert!(
        listed.starts_with("a1  general  running, small, "),
        "{listed}"
    );
    let first = format!("{:?}", session.model.requests()[0].input);
    assert!(first.contains("- general (your model): "), "{first}");
    // Without `models`, there is what the open session can use.
    assert!(first.contains("Models an agent can have: "), "{first}");
    assert!(first.contains(" (yours)"), "{first}");
}

#[tokio::test]
async fn the_general_agent_can_be_left_out() {
    let endpoint = Endpoint::start();
    let session = open(&endpoint, "general = false,", &[("reviewer.md", REVIEWER)]).await;
    let (status, text) = session.call("agent", start("count")).await;
    assert_eq!(status, Status::Failed);
    assert!(
        text.contains("start needs an `agent`; there is: reviewer"),
        "{text}"
    );
    let first = format!("{:?}", session.model.requests()[0].input);
    assert!(!first.contains("- general"), "{first}");
    assert!(first.contains("- reviewer (fast): "), "{first}");
}

#[tokio::test]
async fn a_call_goes_before_the_file_and_the_file_before_the_model() {
    let endpoint = Endpoint::start();
    let opts = "general = { effort = 'high' }, models = {
        { name = 'quick', connection = 'box', model = 'small', effort = 'low' }, { connection = 'box', model = 'm' },
    }, launch = function(run)
        return nil, table.concat({ run.connection or '-', run.model or '-', run.effort or '-' }, ' ')
    end";
    let files = [
        (
            "own.md",
            "---\ndescription: x\nmodel: quick\neffort: max\n---\nHi",
        ),
        ("same.md", "---\ndescription: x\nmodel: inherit\n---\nHi"),
        ("other.md", "---\ndescription: x\nmodel: anything\n---\nHi"),
        ("plain.md", "---\ndescription: x\nmodel: quick\n---\nHi"),
    ];
    let session = open_general(&endpoint, opts, None, &files).await;
    for (agent, model, effort, wanted) in [
        ("general", "m", "", "box m high"),
        ("general", "quick", "", "box small low"),
        ("general", "quick", "off", "box small off"),
        ("own", "", "", "box small max"),
        ("own", "m", "", "box m max"),
        ("plain", "", "", "box small low"),
        ("same", "", "", "- - -"),
        ("same", "", "medium", "- - medium"),
        ("other", "", "", "- anything -"),
    ] {
        let mut args = json!({ "action": "start", "agent": agent, "task": "x" });
        for (name, value) in [("model", model), ("effort", effort)] {
            if !value.is_empty() {
                args[name] = json!(value);
            }
        }
        let (status, text) = session.call("agent", args).await;
        assert_eq!(status, Status::Failed);
        assert!(
            text.contains(&format!("runtime error: {wanted}")),
            "{agent} {model} {effort}: {text}"
        );
    }
}
