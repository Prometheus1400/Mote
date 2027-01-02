//! A session driven by another program (`mote --headless --json`): what the
//! lines say, that nothing asked for is lost at the end, and that the program
//! stops when it should.

use crate::scripted::Resolver;
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mote::clients::json::protocol::Line;
use mote::clients::json::server::{ServeError, Work, serve};
use mote::clients::local::{LocalClient, LocalConfig, PreparedRoute};
use mote::clients::port::SessionPort;
use mote::contracts::{
    CancelToken, Fault, Limits, Model, ModelError, Pending, Preview, ProviderReplay, Reply,
    Request, Stop,
};
use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::fixture_provider;
use crate::jsonl;
use fixture_provider::FixtureProvider;

/// One scripted answer: held until its gate opens, or an error.
enum Answer {
    Now(&'static str),
    Held(Arc<Notify>, &'static str),
    Error,
}

struct Script(Mutex<VecDeque<Answer>>);

impl Model for Script {
    fn attempt(
        &self,
        _req: Arc<Request>,
        cancel: CancelToken,
        emit: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        let answer = self.0.lock().unwrap().pop_front();
        Box::pin(async move {
            let text = match answer.expect("a scripted answer") {
                Answer::Now(text) => text,
                Answer::Held(gate, text) => {
                    emit(Preview::Text("so far".into()));
                    tokio::select! {
                        _ = gate.notified() => text,
                        _ = cancel.cancelled() => return Err(Stop::Cancelled.into()),
                    }
                }
                Answer::Error => {
                    return Err(ModelError::with_code(
                        Stop::Limit,
                        "usage_limit",
                        "no more today",
                    ));
                }
            };
            Ok(Reply {
                thinking: String::new(),
                sources: Vec::new(),
                text: text.into(),
                effort: None,
                replay: Some(Box::new(ProviderReplay {
                    version: 1,
                    provider: "scripted".into(),
                    connection: "scripted".into(),
                    model: "scripted".into(),
                    payload: vec![json!("only for the provider")],
                })),
                calls: Vec::new(),
                usage: None,
                metadata: None,
            })
        })
    }
}

/// Hands each written line to the test.
struct Lines(mpsc::UnboundedSender<Value>);

impl Write for Lines {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let line = bytes.strip_suffix(b"\n").expect("a whole line at a time");
        let parsed: Line = serde_json::from_slice(line).expect("a known line");
        let value = serde_json::from_slice(line).unwrap();
        assert_eq!(
            serde_json::to_value(&parsed).unwrap(),
            value,
            "reads back the same"
        );
        let _ = self.0.send(value);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A headless session whose model gives `answers`, open if `session` names one.
async fn scripted_session(
    answers: Vec<Answer>,
    session: Option<&str>,
) -> (tempfile::TempDir, Arc<LocalClient>) {
    let root = tempfile::tempdir().unwrap();
    let path = |name: &str| -> PathBuf { root.path().join(name) };
    for dir in ["work", "store", "home"] {
        std::fs::create_dir_all(path(dir)).unwrap();
    }
    let headless = Arc::new(LocalClient::new(LocalConfig {
        init: Some(jsonl::init(&path("store"), None)),
        home: Some(path("home")),
        store_root: path("store"),
        directory: path("work"),
        route: Some(PreparedRoute {
            effort: Default::default(),
            model: Arc::new(Script(Mutex::new(answers.into()))),
            resolver: Arc::new(Resolver),
            limits: Limits {
                window: 100_000,
                reserve: 1_000,
                framing: 100,
            },
        }),
        model_alias: None,
        observe: Arc::new(|_, _| {}),
    }));
    if let Some(session) = session {
        headless.create(session).await.unwrap();
    }
    (root, headless)
}

struct Driven {
    _root: tempfile::TempDir,
    headless: Arc<LocalClient>,
    requests: Option<mpsc::Sender<String>>,
    lines: mpsc::UnboundedReceiver<Value>,
    stop: Option<oneshot::Sender<()>>,
    run: JoinHandle<Result<(), ServeError>>,
}

impl Driven {
    async fn open(answers: Vec<Answer>, prompt: Option<&str>) -> Driven {
        Driven::start(answers, prompt, Some("s1")).await
    }

    /// A run on a port with no session open refuses to attach.
    async fn without_a_session() -> Driven {
        Driven::start(Vec::new(), None, None).await
    }

    async fn start(answers: Vec<Answer>, prompt: Option<&str>, session: Option<&str>) -> Driven {
        let (root, headless) = scripted_session(answers, session).await;
        let (requests, received) = mpsc::channel(16);
        let (written, lines) = mpsc::unbounded_channel();
        let (stop, stopped) = oneshot::channel::<()>();
        let work = match prompt {
            Some(text) => Work::Prompt(text.into()),
            None => Work::Requests(received),
        };
        let port = Arc::clone(&headless) as Arc<dyn SessionPort>;
        let run = tokio::spawn(serve(port, work, Lines(written), async {
            if stopped.await.is_err() {
                std::future::pending::<()>().await;
            }
        }));
        let mut driven = Driven {
            _root: root,
            headless,
            requests: Some(requests),
            lines,
            stop: Some(stop),
            run,
        };
        let ready = driven.line().await;
        assert_eq!(ready["ready"]["session"].as_str(), session);
        assert!(ready["ready"]["directory"].is_string());
        driven
    }

    async fn line(&mut self) -> Value {
        tokio::time::timeout(Duration::from_secs(10), self.lines.recv())
            .await
            .expect("a line in time")
            .expect("the run still writes")
    }

    /// The writer thread drops the output when it ends, which ends the lines.
    async fn writer_ended(&mut self) {
        let line = tokio::time::timeout(Duration::from_secs(10), self.lines.recv())
            .await
            .expect("the writer thread ends");
        assert_eq!(line, None);
    }

    async fn send(&self, request: Value) {
        let requests = self.requests.as_ref().unwrap();
        requests.send(request.to_string()).await.unwrap();
    }

    /// Lines up to the first one `wanted` accepts, which comes last.
    async fn until(&mut self, wanted: impl Fn(&Value) -> bool) -> Vec<Value> {
        let mut seen = Vec::new();
        loop {
            let line = self.line().await;
            let found = wanted(&line);
            seen.push(line);
            if found {
                return seen;
            }
        }
    }

    async fn ask(&mut self, request: Value) -> Value {
        let id = request["id"].clone();
        self.send(request).await;
        self.until(|line| line.get("id") == Some(&id))
            .await
            .pop()
            .unwrap()
    }

    async fn event(&mut self, kind: &str) -> Value {
        let seen = self.until(|line| line["event"]["type"] == kind).await;
        seen.last().unwrap()["event"].clone()
    }

    /// Everything written until the run ended, and how it ended.
    async fn finish(mut self) -> (Vec<Value>, Result<(), ServeError>) {
        let mut rest = Vec::new();
        while let Ok(Some(line)) =
            tokio::time::timeout(Duration::from_secs(10), self.lines.recv()).await
        {
            rest.push(line);
        }
        let ended = self.run.await.unwrap();
        self.headless.shutdown().await;
        (rest, ended)
    }
}

fn accepted(lines: &[Value]) -> Vec<String> {
    lines
        .iter()
        .filter(|line| line["event"]["type"] == "accepted")
        .map(|line| {
            let entry = &line["event"]["record"]["entry"];
            let text = entry.get("text").unwrap_or(&entry["reply"]["text"]);
            text.as_str().unwrap().to_string()
        })
        .collect()
}

/// How the last turn ended. A change of effort may be written after it.
fn last_end(lines: &[Value]) -> &Value {
    let ends = ["completed", "failed", "interrupted"];
    let mut events = lines.iter().rev().map(|line| &line["event"]);
    events
        .find(|event| ends.iter().any(|end| event["type"] == *end))
        .expect("a turn ended")
}

#[tokio::test]
async fn a_program_can_prompt_steer_and_read_the_history() {
    let gate = Arc::new(Notify::new());
    let answers = vec![
        Answer::Held(Arc::clone(&gate), "draft"),
        Answer::Now("answer"),
    ];
    let mut run = Driven::open(answers, None).await;

    let state = run.ask(json!({ "id": 1, "do": "attach" })).await;
    assert_eq!(state["result"]["phase"], "idle");
    assert_eq!(state["result"]["turn"], Value::Null);
    run.send(json!({ "id": "p", "do": "prompt", "text": "question" }))
        .await;
    // What happened before an answer is written before it.
    let first = run.line().await;
    assert_eq!(
        first["event"],
        json!({ "type": "started", "turn": 1, "cause": "prompt" })
    );
    let second = run.line().await;
    assert_eq!(second["event"]["type"], "accepted", "{second}");
    let started = run.until(|line| line["id"] == "p").await.pop().unwrap();
    assert_eq!(started["result"], json!({ "state": "started", "turn": 1 }));

    let preview = run.event("preview").await;
    assert_eq!(preview["preview"], json!({ "text": "so far" }));
    // A second turn cannot start, but the running one takes a correction.
    let busy = run
        .ask(json!({ "id": 2, "do": "prompt", "text": "too soon" }))
        .await;
    assert_eq!(busy["error"], json!({ "code": "busy" }));
    let steered = run
        .ask(json!({ "id": 3, "do": "steer", "turn": 1, "text": "shorter" }))
        .await;
    assert_eq!(steered["result"], json!({ "state": "queued", "turn": 1 }));
    gate.notify_one();
    let ended = run.event("completed").await;

    let page = run
        .ask(json!({ "id": 4, "do": "page", "through": ended["through"] }))
        .await;
    let texts: Vec<&Value> = page["result"]["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|record| &record["entry"])
        .map(|entry| entry.get("text").unwrap_or(&entry["reply"]["text"]))
        .collect();
    assert_eq!(texts, ["question", "draft", "shorter", "answer"]);
    assert!(!page.to_string().contains("only for the provider"));

    run.requests = None;
    let (rest, outcome) = run.finish().await;
    assert!(outcome.is_ok(), "{outcome:?}");
    assert!(rest.is_empty(), "{rest:?}");
}

#[tokio::test]
async fn a_numbered_stream_comes_and_goes_beside_the_first() {
    let gate = Arc::new(Notify::new());
    let answers = vec![Answer::Held(Arc::clone(&gate), "held")];
    let mut run = Driven::open(answers, None).await;
    run.ask(json!({ "id": 1, "do": "attach" })).await;
    let second = run
        .ask(json!({ "id": 2, "do": "attach", "stream": 7 }))
        .await;
    assert_eq!(second["result"]["phase"], "idle");
    run.send(json!({ "id": 3, "do": "prompt", "text": "question" }))
        .await;
    let events = run
        .until(|line| line["event"]["type"] == "preview" && line["stream"] == 7)
        .await;
    let accepted = |stream: Value| {
        events
            .iter()
            .any(|line| line["event"]["type"] == "accepted" && line["stream"] == stream)
    };
    assert!(accepted(Value::Null) && accepted(json!(7)), "{events:?}");

    run.ask(json!({ "id": 4, "do": "follow_up", "text": "later" }))
        .await;
    let queue = run.ask(json!({ "id": 5, "do": "queue" })).await;
    let id = queue["result"][0]["id"].as_u64().unwrap();
    assert_eq!(
        queue["result"],
        json!([{ "id": id, "kind": "follow_up", "text": "later", "held": false }])
    );
    let take = |id: u64| json!({ "id": 6, "do": "change_queue", "change": { "kind": "take", "ids": [id] } });
    assert!(!run.ask(take(id + 1)).await["error"].is_null());
    assert_eq!(run.ask(take(id)).await["result"], json!(["later"]));

    let detached = run
        .ask(json!({ "id": 8, "do": "detach", "stream": 7 }))
        .await;
    assert_eq!(detached["result"], json!({}));
    gate.notify_one();
    run.requests = None;
    let (rest, outcome) = run.finish().await;
    assert!(outcome.is_ok(), "{outcome:?}");
    let ended = |line: &&Value| line["event"]["type"] == "completed";
    assert_eq!(rest.iter().filter(ended).count(), 1, "{rest:?}");
    assert!(rest.iter().all(|line| line["stream"].is_null()), "{rest:?}");
}

#[tokio::test]
async fn a_bad_request_gets_an_answer_and_the_next_one_still_works() {
    let mut run = Driven::open(vec![], None).await;
    let requests = run.requests.clone().unwrap();
    requests.send("  ".into()).await.unwrap();
    requests.send("{ not json".into()).await.unwrap();
    let line = run.line().await;
    assert_eq!(
        (&line["id"], &line["error"]["code"]),
        (&Value::Null, &json!("invalid"))
    );
    drop(requests);

    for (request, reason) in [
        (json!({ "id": 1, "do": "dance" }), "dance"),
        (json!({ "id": 2, "do": "prompt" }), "text"),
        (
            json!({ "id": 3, "do": "prompt", "text": "a", "txt": 1 }),
            "txt",
        ),
        (json!({ "id": 4, "text": "a" }), "do"),
        (json!({ "id": 5, "do": "interrupt", "turn": 9 }), ""),
    ] {
        let line = run.ask(request.clone()).await;
        assert!(
            line["error"].to_string().contains(reason),
            "{request}: {line}"
        );
        assert!(line.get("result").is_none(), "{request}: {line}");
    }
    let state = run.ask(json!({ "id": 6, "do": "attach" })).await;
    assert_eq!(state["result"]["through"], 0);
}

/// `printf ... | mote --headless --json` closes its input at once.
#[tokio::test]
async fn the_end_of_the_requests_waits_for_the_work_already_asked_for() {
    let gate = Arc::new(Notify::new());
    let answers = vec![Answer::Held(Arc::clone(&gate), "one"), Answer::Now("two")];
    let mut run = Driven::open(answers, None).await;
    run.send(json!({ "do": "attach" })).await;
    run.send(json!({ "do": "prompt", "text": "first" })).await;
    run.send(json!({ "do": "follow_up", "text": "second" }))
        .await;
    run.requests = None;
    let mut seen = run
        .until(|line| line["result"]["state"] == "queued_for_later")
        .await;
    gate.notify_one();
    let (rest, outcome) = run.finish().await;
    seen.extend(rest);
    assert_eq!(accepted(&seen), ["first", "one", "second", "two"]);
    assert_eq!(last_end(&seen)["type"], "completed");
    assert!(outcome.is_ok(), "{outcome:?}");
}

#[tokio::test]
async fn a_stop_interrupts_the_turn_and_still_writes_its_end() {
    let answers = vec![Answer::Held(Arc::new(Notify::new()), "never")];
    let mut run = Driven::open(answers, None).await;
    run.send(json!({ "do": "attach" })).await;
    run.send(json!({ "do": "prompt", "text": "long" })).await;
    run.event("preview").await;
    run.ask(json!({ "id": 1, "do": "follow_up", "text": "later" }))
        .await;
    run.stop.take().unwrap().send(()).unwrap();
    let (rest, outcome) = run.finish().await;
    let ended = rest
        .iter()
        .find(|line| line["event"]["type"] == "interrupted");
    assert!(ended.is_some(), "{rest:?}");
    // The follow-up is held, not started.
    assert_eq!(accepted(&rest), Vec::<String>::new());
    assert!(
        matches!(outcome, Err(ServeError::Session(Fault::Cancelled))),
        "{outcome:?}"
    );
}

#[tokio::test]
async fn a_single_prompt_needs_no_requests_and_fails_like_its_turn() {
    let run = Driven::open(vec![Answer::Now("fine")], Some("hello")).await;
    let (lines, outcome) = run.finish().await;
    assert_eq!(accepted(&lines), ["hello", "fine"]);
    assert!(
        lines.iter().all(|line| line.get("event").is_some()),
        "{lines:?}"
    );
    assert!(outcome.is_ok(), "{outcome:?}");

    let run = Driven::open(vec![Answer::Error], Some("hello")).await;
    let (lines, outcome) = run.finish().await;
    let failed = last_end(&lines);
    assert_eq!(failed["type"], "failed");
    assert_eq!(failed["fault"]["code"], "model");
    assert_eq!(failed["fault"]["detail"]["stop"], "limit");
    assert_eq!(failed["fault"]["detail"]["message"], "no more today");
    assert!(
        matches!(outcome, Err(ServeError::Session(Fault::Model(_)))),
        "{outcome:?}"
    );
}

// --- the real program, with a loopback model ------------------------------

/// Holds every turn while a file named `hold` exists in the directory, and
/// prints where it must not. Its other contributor fails.
const NOISY: &str = r#"return { setup = function()
    print("noise from setup")
    mote.prompt.register_contributor(function()
        print("noise from a turn")
        mote.process.spawn({ command = "echo noise; while [ -e hold ]; do sleep 0.05; done" }):wait()
        return nil
    end)
    mote.prompt.register_contributor(function() error("no guidance today") end)
end }"#;

struct Program {
    root: tempfile::TempDir,
    child: Child,
    /// Declared last: the child asks it, so it goes after the child.
    _provider: FixtureProvider,
}

impl Program {
    fn start(hold: bool, args: &[&str]) -> Program {
        let root = tempfile::tempdir().unwrap();
        let path = |name: &str| root.path().join(name);
        std::fs::create_dir_all(path("work")).unwrap();
        std::fs::write(path("noisy.lua"), NOISY).unwrap();
        std::fs::write(path("init.lua"), "return { './noisy.lua' }").unwrap();
        if hold {
            std::fs::write(path("work/hold"), "").unwrap();
        }
        let provider = FixtureProvider::echoing();
        provider.connect_default(&path("config"));
        let child = Command::new(env!("CARGO_BIN_EXE_mote"))
            .args(["--headless", "--json"])
            .args(args)
            .arg("--store")
            .arg(path("store"))
            .arg("--dir")
            .arg(path("work"))
            .arg("--init")
            .arg(path("init.lua"))
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", path("home"))
            .env("XDG_CONFIG_HOME", path("config"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        Program {
            root,
            child,
            _provider: provider,
        }
    }

    fn request(&mut self, request: &Value) {
        writeln!(self.child.stdin.as_mut().unwrap(), "{request}").unwrap();
    }

    fn ended_within(&mut self, limit: Duration) -> std::process::ExitStatus {
        let started = Instant::now();
        while started.elapsed() < limit {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        self.child.kill().unwrap();
        panic!("still running after {limit:?}");
    }
}

fn parsed(line: std::io::Result<String>) -> Value {
    let line = line.unwrap();
    serde_json::from_str(&line).unwrap_or_else(|error| panic!("{error}: {line}"))
}

#[test]
fn stdout_carries_only_json_whatever_plugins_print() {
    let output = {
        let mut program = Program::start(false, &["--prompt", "hello"]);
        drop(program.child.stdin.take());
        program.child.wait_with_output().unwrap()
    };
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    let printed = String::from_utf8_lossy(&output.stdout);
    // No program status (OSC 7501) where there is no terminal to show it.
    assert!(!printed.contains("]7501;") && !stderr.contains("]7501;"));
    let lines: Vec<Value> = output.stdout.lines().map(parsed).collect();
    assert!(lines[0]["ready"]["session"].is_string(), "{lines:?}");
    assert_eq!(accepted(&lines), ["hello", "echo: hello"]);
    assert_eq!(last_end(&lines)["type"], "completed");
    assert!(stderr.contains("noise from setup"), "{stderr}");
    assert!(stderr.contains("noise from a turn"), "{stderr}");
    let failure: Vec<&str> = stderr
        .lines()
        .filter(|line| line.contains("no guidance today"))
        .collect();
    assert_eq!(failure.len(), 1, "{stderr}");
    assert!(
        failure[0].starts_with("mote: diagnostic: ./noisy.lua: left out of the system prompt"),
        "{stderr}"
    );
    assert!(!stderr.contains("stack traceback"), "{stderr}");
}

#[test]
fn a_terminated_program_saves_and_reports_the_interrupted_turn() {
    let mut program = Program::start(true, &[]);
    program.request(&json!({ "do": "attach" }));
    program.request(&json!({ "do": "prompt", "text": "wait" }));
    let mut lines = BufReader::new(program.child.stdout.take().unwrap())
        .lines()
        .map(parsed);
    assert!(lines.any(|line| line["result"]["state"] == "started"));
    // SAFETY: signals the child this test started and has not waited for.
    unsafe { libc::kill(program.child.id() as i32, libc::SIGTERM) };
    assert!(lines.any(|line| line["event"]["type"] == "interrupted"));
    assert_eq!(
        program.ended_within(Duration::from_secs(10)).code(),
        Some(1)
    );
    let store = program.root.path().join("store");
    assert!(std::fs::read_dir(store).unwrap().next().is_some());
}

#[tokio::test]
async fn a_dropped_run_ends_its_writer() {
    let mut driven = Driven::open(Vec::new(), None).await;
    driven.run.abort();
    driven.writer_ended().await;
    driven.headless.shutdown().await;
}

#[tokio::test]
async fn a_stop_that_cannot_attach_still_ends_the_writer() {
    let mut driven = Driven::without_a_session().await;
    driven.stop.take().unwrap().send(()).unwrap();
    driven.writer_ended().await;
    let ended = (&mut driven.run).await.unwrap();
    assert!(
        matches!(ended, Err(ServeError::Session(ref fault)) if *fault != Fault::Cancelled),
        "{ended:?}"
    );
    driven.headless.shutdown().await;
}

/// Output nobody reads: a write returns only once the test lets go.
struct Stuck(std::sync::mpsc::Receiver<()>);

impl Write for Stuck {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let _ = self.0.recv();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn a_stopped_run_does_not_wait_for_output_nobody_reads() {
    let driven = Driven::open(Vec::new(), None).await;
    let port = Arc::clone(&driven.headless) as Arc<dyn SessionPort>;
    let (_requests, received) = mpsc::channel(1);
    let (release, stuck) = std::sync::mpsc::channel();
    let run = serve(port, Work::Requests(received), Stuck(stuck), async {});
    let ended = tokio::time::timeout(Duration::from_secs(10), run)
        .await
        .expect("the run stops");
    assert!(matches!(ended, Err(ServeError::Session(Fault::Cancelled))));
    drop(release);
    driven.headless.shutdown().await;
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Operation {
    Write,
    Flush,
}

/// Output whose `operation` fails on the first line that contains `marker`, as
/// a pipe does once nobody reads it.
struct Failing {
    operation: Operation,
    marker: &'static str,
    reached: bool,
    /// Set once an operation has failed.
    failed: Arc<AtomicBool>,
}

impl Failing {
    fn on(operation: Operation, marker: &'static str) -> Failing {
        Failing {
            operation,
            marker,
            reached: false,
            failed: Arc::default(),
        }
    }

    fn outcome<T>(&self, operation: Operation, done: T) -> std::io::Result<T> {
        if self.reached && self.operation == operation {
            self.failed.store(true, Ordering::SeqCst);
            return Err(std::io::ErrorKind::BrokenPipe.into());
        }
        Ok(done)
    }
}

impl Write for Failing {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.reached |= String::from_utf8_lossy(bytes).contains(self.marker);
        self.outcome(Operation::Write, bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.outcome(Operation::Flush, ())
    }
}

/// Run `work` to its end against `output`, without a stop.
async fn run_to_end(answers: Vec<Answer>, work: Work, output: Failing) -> Result<(), ServeError> {
    let (_root, headless) = scripted_session(answers, Some("s1")).await;
    let port = Arc::clone(&headless) as Arc<dyn SessionPort>;
    let failed = Arc::clone(&output.failed);
    let run = serve(port, work, output, std::future::pending());
    let ended = tokio::time::timeout(Duration::from_secs(10), run)
        .await
        .expect("the run ends");
    headless.shutdown().await;
    assert!(failed.load(Ordering::SeqCst), "no line was lost");
    ended
}

fn prompt() -> Work {
    Work::Prompt("hello".into())
}

#[tokio::test]
async fn a_line_that_cannot_be_written_fails_the_run() {
    // The first line, and the last one, on either operation.
    for (operation, marker) in [
        (Operation::Write, "\"ready\""),
        (Operation::Write, "\"completed\""),
        (Operation::Flush, "\"completed\""),
    ] {
        let output = Failing::on(operation, marker);
        let ended = run_to_end(vec![Answer::Now("hi")], prompt(), output).await;
        assert!(
            matches!(&ended, Err(ServeError::Output(error)) if error.kind() == std::io::ErrorKind::BrokenPipe),
            "{operation:?} on {marker}: {ended:?}"
        );
    }
}

#[tokio::test]
async fn a_lost_answer_fails_a_run_of_requests() {
    let (requests, received) = mpsc::channel(1);
    requests
        .send(json!({ "id": 1, "do": "queue" }).to_string())
        .await
        .unwrap();
    drop(requests);
    let output = Failing::on(Operation::Write, "\"result\"");
    let ended = run_to_end(Vec::new(), Work::Requests(received), output).await;
    assert!(matches!(ended, Err(ServeError::Output(_))), "{ended:?}");
}

#[tokio::test]
async fn a_failed_turn_is_reported_before_the_output_it_lost() {
    let output = Failing::on(Operation::Write, "\"failed\"");
    let ended = run_to_end(vec![Answer::Error], prompt(), output).await;
    assert!(
        matches!(ended, Err(ServeError::Session(Fault::Model(_)))),
        "{ended:?}"
    );
}

/// The program that started it crashed: nothing reads, nothing asks.
#[test]
fn a_program_nobody_listens_to_stops_in_the_middle_of_a_turn() {
    let mut program = Program::start(true, &[]);
    program.request(&json!({ "do": "attach" }));
    program.request(&json!({ "do": "prompt", "text": "wait" }));
    let mut lines = BufReader::new(program.child.stdout.take().unwrap())
        .lines()
        .map(parsed);
    assert!(lines.any(|line| line["result"]["state"] == "started"));
    drop(lines);
    drop(program.child.stdin.take());
    assert!(!program.ended_within(Duration::from_secs(10)).success());
}
