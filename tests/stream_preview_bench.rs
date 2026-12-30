//! What one long reply costs on its way to the terminal: scripted deltas go
//! through the agent loop, the session and the terminal core of the real loop.
//! MOTE_STREAM_KIB sets the size of the reply, and MOTE_STREAM_MODE runs only
//! the cases with that text in their name. A provider sends the text so far with
//! each delta, and so does the model here.
//!
//! In one unbroken paragraph each delta costs more than the last, so above
//! 100 KiB it is sent whole but for its last hundred, which are the ones timed.

use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mote::contracts::{
    CancelToken, Event, Limits, Model, ModelError, ModelResolver, Pending, Preview, Reply, Request,
};
use mote::headless::{PersistentConfig, PersistentHeadless, PreparedRoute};
use mote::terminal::{
    InputEvent, LoopConfig, OutputSink, SharedQueueInput, SystemClock, run_terminal,
};
use tempfile::TempDir;
use tokio::sync::watch;

use crate::measure::{millis, ms};
use crate::scripted::Resolver;

/// Bytes of one delta, so a reply of 1,000 KiB has about 10,000.
const DELTA: usize = 100;
/// The time between deltas of a reply that does not wait for the terminal.
const PACE: Duration = Duration::from_millis(1);
/// What the slow filter spends on each call.
const FILTER_MS: u32 = 5;

#[derive(Clone, Copy, PartialEq)]
enum Shape {
    /// Paragraphs, which are printed for good as they are finished.
    Prose,
    /// One code block, which stays open to the end.
    Code,
    /// Lines without a blank one, none of which is final until the end.
    Paragraph,
}

#[derive(Clone, Copy, PartialEq)]
enum Pace {
    /// Send a delta once the one before it is on screen: the cost of each.
    InStep,
    /// Send one every [`PACE`], whether the screen keeps up or not.
    Steady,
}

/// Delta `number` from 1, which carries its number so the screen can be read.
fn delta(shape: Shape, number: usize) -> String {
    let fence = if shape == Shape::Code && number == 1 {
        "```rust\n"
    } else {
        ""
    };
    let mut text = match shape {
        Shape::Prose | Shape::Paragraph => format!("d{number:06}d "),
        Shape::Code => format!("{fence}let d{number:06}d = "),
    };
    while text.len() < DELTA - 2 {
        text.push_str(match shape {
            Shape::Prose | Shape::Paragraph => "plain words ",
            Shape::Code => "call(item); ",
        });
    }
    text.truncate(DELTA - 2);
    text.push_str(match shape {
        // Four deltas to a paragraph.
        Shape::Prose if number.is_multiple_of(4) => "\n\n",
        Shape::Prose => " .",
        Shape::Code => ";\n",
        Shape::Paragraph => " \n",
    });
    text
}

/// The highest delta number in `line`.
fn number_in(line: &str) -> usize {
    line.as_bytes()
        .windows(8)
        .filter(|word| word[0] == b'd' && word[7] == b'd')
        .filter_map(|word| std::str::from_utf8(&word[1..7]).ok()?.parse().ok())
        .max()
        .unwrap_or(0)
}

/// A terminal that keeps only how far into the reply it has drawn.
struct Screen(watch::Sender<usize>);

impl Screen {
    fn draw(&self, lines: &[String]) {
        let newest = lines.iter().map(|line| number_in(line)).max().unwrap_or(0);
        self.0.send_if_modified(|shown| {
            let further = newest > *shown;
            *shown = (*shown).max(newest);
            further
        });
    }
}

impl OutputSink for Screen {
    fn commit(&mut self, lines: &[String]) -> io::Result<()> {
        self.draw(lines);
        Ok(())
    }

    fn live(&mut self, lines: &[String]) -> io::Result<()> {
        self.draw(lines);
        Ok(())
    }

    fn resize(&mut self, _: u16, _: u16) -> io::Result<()> {
        Ok(())
    }
}

/// What the model sent and what has come out of the session.
#[derive(Default)]
struct Sent {
    /// The length of the text so far at each delta.
    lengths: Vec<usize>,
    /// How many of them the session has passed on, or replaced by a newer one.
    passed: usize,
    waiting_bytes: usize,
    most_waiting: (usize, usize),
    first: Option<Instant>,
    last: Option<Instant>,
}

struct Streaming {
    shape: Shape,
    pace: Pace,
    deltas: usize,
    /// How many of them the first preview holds.
    at_once: usize,
    screen: watch::Receiver<usize>,
    sent: Arc<Mutex<Sent>>,
    /// The time of each delta, when the model waits for the screen.
    steps: Mutex<Vec<Duration>>,
}

impl Model for Streaming {
    fn attempt(
        &self,
        _: Arc<Request>,
        _: CancelToken,
        emit: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        Box::pin(async move {
            let mut text: String = (1..=self.at_once)
                .map(|number| delta(self.shape, number))
                .collect();
            let mut screen = self.screen.clone();
            if self.at_once > 0 {
                emit(Preview::Text(text.clone()));
                screen
                    .wait_for(|shown| *shown >= self.at_once)
                    .await
                    .unwrap();
            }
            for number in self.at_once + 1..=self.deltas {
                text.push_str(&delta(self.shape, number));
                let started = Instant::now();
                {
                    let mut sent = self.sent.lock().unwrap();
                    sent.first.get_or_insert(started);
                    sent.last = Some(started);
                    sent.lengths.push(text.len());
                    sent.waiting_bytes += text.len();
                    let waiting = (sent.lengths.len() - sent.passed, sent.waiting_bytes);
                    if waiting.1 > sent.most_waiting.1 {
                        sent.most_waiting = waiting;
                    }
                }
                emit(Preview::Text(text.clone()));
                match self.pace {
                    Pace::InStep => {
                        tokio::time::timeout(
                            Duration::from_secs(60),
                            screen.wait_for(|shown| *shown >= number),
                        )
                        .await
                        .unwrap_or_else(|_| panic!("delta {number} never reached the screen"))
                        .unwrap();
                        self.steps.lock().unwrap().push(started.elapsed());
                    }
                    Pace::Steady => tokio::time::sleep(PACE).await,
                }
            }
            Ok(Reply {
                thinking: String::new(),
                sources: Vec::new(),
                effort: None,
                replay: None,
                text,
                calls: Vec::new(),
                usage: None,
                metadata: None,
            })
        })
    }
}

/// A reply filter that changes nothing and keeps the processor for a while.
fn filter_source() -> String {
    format!(
        "return {{ setup = function()
    mote.agent.register_reply_filter(function()
        return {{
            push = function(text)
                local until_ = os.clock() + {FILTER_MS} / 1000
                while os.clock() < until_ do end
                return text
            end,
            flush = function() return '' end,
        }}
    end)
end }}
"
    )
}

struct Run {
    total: Duration,
    /// From the last delta sent to its arrival on screen.
    behind: Duration,
    steps: Vec<Duration>,
    most_waiting: (usize, usize),
}

async fn run(
    root: &TempDir,
    deltas: usize,
    at_once: usize,
    (shape, pace, slow): (Shape, Pace, bool),
) -> Run {
    let (work, home, store) = (
        root.path().join("work"),
        root.path().join("home"),
        TempDir::new_in(root.path()).unwrap(),
    );
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let init: PathBuf = work.join("init.lua");
    if slow {
        std::fs::write(work.join("slow.lua"), filter_source()).unwrap();
        std::fs::write(&init, "return { './slow.lua' }\n").unwrap();
    } else {
        std::fs::write(&init, "return {}\n").unwrap();
    }

    let (draws, screen) = watch::channel(0);
    let (ends, mut ended) = watch::channel(false);
    let sent = Arc::new(Mutex::new(Sent::default()));
    let model = Arc::new(Streaming {
        shape,
        pace,
        deltas,
        at_once,
        screen: screen.clone(),
        sent: Arc::clone(&sent),
        steps: Mutex::new(Vec::new()),
    });
    let seen = Arc::clone(&sent);
    let observe: mote::contracts::Observe = Arc::new(move |_, event| match event {
        Event::Preview(Preview::Text(text)) => {
            let mut sent = seen.lock().unwrap();
            while sent.passed < sent.lengths.len() && sent.lengths[sent.passed] <= text.len() {
                sent.waiting_bytes -= sent.lengths[sent.passed];
                sent.passed += 1;
            }
        }
        Event::Completed(_) => {
            ends.send_replace(true);
        }
        Event::Failed(fault) => panic!("the turn failed: {fault:?}"),
        _ => {}
    });
    let client = Arc::new(PersistentHeadless::new(PersistentConfig {
        init: Some(init),
        home: Some(home),
        store_root: store.path().to_path_buf(),
        directory: work,
        route: Some(PreparedRoute {
            effort: Default::default(),
            model: Arc::clone(&model) as Arc<dyn Model>,
            resolver: Arc::new(Resolver) as Arc<dyn ModelResolver>,
            limits: Limits {
                window: 2_000_000,
                reserve: 1_000,
                framing: 100,
            },
        }),
        model_alias: None,
        observe,
    }));
    client.start().await.expect("open a session");
    let input = SharedQueueInput::new();
    let terminal = tokio::spawn(run_terminal(
        Arc::clone(&client),
        input.clone(),
        Screen(draws),
        Arc::new(SystemClock),
        LoopConfig {
            width: 120,
            height: 40,
            ..LoopConfig::default()
        },
    ));
    for ch in "go".chars() {
        input.push(InputEvent::Char(ch));
    }
    input.push(InputEvent::Enter);

    let mut shown = screen.clone();
    tokio::time::timeout(
        Duration::from_secs(600),
        shown.wait_for(|shown| *shown >= deltas),
    )
    .await
    .expect("the whole reply reaches the screen")
    .unwrap();
    let drawn = Instant::now();
    ended.wait_for(|ended| *ended).await.unwrap();
    terminal.abort();
    client.shutdown().await;

    let sent = sent.lock().unwrap();
    Run {
        total: drawn - sent.first.unwrap(),
        behind: drawn - sent.last.unwrap(),
        steps: model.steps.lock().unwrap().clone(),
        most_waiting: sent.most_waiting,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measurement, not a check"]
async fn stream_preview_cost() {
    let number = |name: &str, or: usize| {
        std::env::var(name).map_or(or, |value| value.parse().expect("a number"))
    };
    let kib = number("MOTE_STREAM_KIB", 10);
    let repeat = number("MOTE_STREAM_REPEAT", 3);
    let only = std::env::var("MOTE_STREAM_MODE").unwrap_or_default();
    let root = TempDir::new().unwrap();
    let deltas = kib * 1024 / DELTA;
    let (paragraph, at_once) = if kib <= 100 {
        ("one paragraph, in step", 0)
    } else {
        ("one paragraph, last 100 deltas", deltas - 100)
    };
    for (label, at_once, mode) in [
        ("prose, in step", 0, (Shape::Prose, Pace::InStep, false)),
        ("code block, in step", 0, (Shape::Code, Pace::InStep, false)),
        (paragraph, at_once, (Shape::Paragraph, Pace::InStep, false)),
        ("prose, steady", 0, (Shape::Prose, Pace::Steady, false)),
        (
            "prose, steady, slow filter",
            0,
            (Shape::Prose, Pace::Steady, true),
        ),
    ] {
        if !label.contains(&only) {
            continue;
        }
        let mut runs = Vec::new();
        for _ in 0..repeat {
            runs.push(run(&root, deltas, at_once, mode).await);
        }
        let name = format!("stream {kib} KiB, {label}");
        let of = |one: &dyn Fn(&Run) -> f64| runs.iter().map(one).collect::<Vec<_>>();
        if at_once == 0 {
            millis(&format!("{name}: total"), &of(&|run| ms(run.total)));
            millis(
                &format!("{name}: total per delta"),
                &of(&|run| ms(run.total) / deltas as f64),
            );
        }
        if mode.1 == Pace::InStep {
            // The last tenth shows what a delta costs once the reply is long.
            let end = of(&|run| {
                let from = if at_once == 0 {
                    run.steps.len() * 9 / 10
                } else {
                    0
                };
                let mut steps = run.steps[from..].to_vec();
                steps.sort();
                ms(steps[steps.len() / 2])
            });
            millis(&format!("{name}: a delta at the end"), &end);
        } else {
            millis(
                &format!("{name}: behind at the end"),
                &of(&|run| ms(run.behind)),
            );
            let (count, bytes) = runs
                .iter()
                .map(|run| run.most_waiting)
                .max_by_key(|most| most.1)
                .unwrap();
            println!("{name}: most previews waiting {count}, holding {bytes} bytes");
        }
    }
}
