//! Transcript separation: one rule decides the blank rows between blocks, and
//! live output, replay in the same process and a fresh resume must agree.
//!
//! Every ordered pair of block kinds runs through the real terminal loop with
//! scripted model replies (offline; no provider, no network). The session is
//! then replayed in the same process and resumed by a fresh headless instance.
//! Presets are listed in `PRESETS`, so more can be added without new code.

#[path = "support/jsonl.rs"]
mod jsonl;

use std::{
    future::Future,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use mote::contracts::{
    Call, CancelToken, Limits, Model, ModelAddress, ModelError, ModelResolver, Pending, Preview,
    Reply, Request, ResultOf,
};
use mote::headless::{PersistentConfig, PersistentHeadless};
use mote::terminal::frontend::composer::KeyStroke;
use mote::terminal::frontend::spacing::DEFAULT_GAP;
use mote::terminal::frontend::styled::StyledLine;
use mote::terminal::frontend::theme::ColorCapability;
use mote::terminal::{
    CaptureSink, Clock, InputEvent, LoopConfig, ManualClock, SharedQueueInput, TypedTraceEntry,
    WriteKind, run_terminal_with_theme,
};
use serde_json::json;
use tempfile::TempDir;

const DEADLOCK: Duration = Duration::from_secs(20);
const WIDTHS: [u16; 3] = [20, 40, 100];

/// A preset is a set of bundled plugins enabled through an init file. Add a
/// preset here to put it under the whole matrix.
struct Preset {
    name: &'static str,
    plugins: &'static [&'static str],
    /// Blank rows the composer takes above it when idle: the transcript gap,
    /// or the `gap_above` a plugin sets.
    composer_gap: usize,
}

const PRESETS: &[Preset] = &[
    Preset {
        name: "no plugin",
        plugins: &[],
        composer_gap: 1,
    },
    Preset {
        name: "mote.ui.quiet",
        plugins: &["mote.ui.quiet"],
        composer_gap: 1,
    },
    Preset {
        name: "mote.ui.codex",
        plugins: &["mote.ui.codex"],
        composer_gap: 1,
    },
    Preset {
        name: "mote.ui.claude-code",
        plugins: &["mote.ui.claude-code"],
        composer_gap: 0,
    },
];

/// Block kinds the scripted model can produce through the live loop. Notices,
/// extension rows and interrupted turns are not in the matrix yet; see the
/// report that accompanies this file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    User,
    Prose,
    ToolOk,
    ToolFail,
    ToolUnknown,
}

const KINDS: [Kind; 5] = [
    Kind::User,
    Kind::Prose,
    Kind::ToolOk,
    Kind::ToolFail,
    Kind::ToolUnknown,
];

/// Text that identifies a block's rows in the committed transcript. Indices
/// 1 and 2 keep the two blocks of one pair distinct.
fn marker(kind: Kind, index: usize) -> String {
    match kind {
        Kind::User => format!("USERMARK{index}"),
        Kind::Prose => format!("PROSEMARK{index}"),
        Kind::ToolOk => format!("README{index}"),
        Kind::ToolFail => format!("missing{index}"),
        Kind::ToolUnknown => format!("nosuch{index}"),
    }
}

fn scripted_call(id: &str, name: &str, args: serde_json::Value) -> Call {
    Call {
        id: id.to_string(),
        name: name.to_string(),
        args: args.to_string(),
    }
}

fn reply(text: &str, calls: Vec<Call>) -> Reply {
    Reply {
        effort: None,
        replay: None,
        usage: None,
        metadata: None,
        text: text.to_string(),
        calls,
    }
}

/// One scripted turn: the prompt that starts it, then its model replies.
struct Turn {
    prompt: String,
    replies: Vec<Reply>,
}

/// Script an ordered pair of blocks. A user block becomes the prompt of a
/// turn; any other block joins the current turn. Every session starts with a
/// prompt, so a non-user first block is preceded by a user block.
fn script_pair(first: Kind, second: Kind) -> Vec<Turn> {
    let mut turns: Vec<Turn> = Vec::new();
    let mut open: Option<Turn> = None;
    let mut pending_text: Option<String> = None;
    for (kind, index) in [(first, 1usize), (second, 2usize)] {
        if kind == Kind::User {
            if let Some(mut turn) = open.take() {
                turn.replies
                    .push(reply(&pending_text.take().unwrap_or_default(), vec![]));
                turns.push(turn);
            }
            open = Some(Turn {
                prompt: marker(kind, index),
                replies: Vec::new(),
            });
            continue;
        }
        if kind == Kind::Prose && pending_text.is_some() {
            // Two prose blocks cannot share one reply: a text-only reply ends
            // the turn, so the second prose starts a new turn.
            if let Some(mut turn) = open.take() {
                turn.replies
                    .push(reply(&pending_text.take().unwrap_or_default(), vec![]));
                turns.push(turn);
            }
        }
        let turn = open.get_or_insert_with(|| Turn {
            prompt: "PROMPT".to_string(),
            replies: Vec::new(),
        });
        match kind {
            Kind::Prose => pending_text = Some(marker(kind, index)),
            Kind::ToolOk => turn.replies.push(reply(
                &pending_text.take().unwrap_or_default(),
                vec![scripted_call(
                    &format!("c{index}"),
                    "read",
                    json!({"path": format!("{}.md", marker(kind, index))}),
                )],
            )),
            Kind::ToolFail => turn.replies.push(reply(
                &pending_text.take().unwrap_or_default(),
                vec![scripted_call(
                    &format!("c{index}"),
                    "read",
                    json!({"path": format!("{}.txt", marker(kind, index))}),
                )],
            )),
            Kind::ToolUnknown => turn.replies.push(reply(
                &pending_text.take().unwrap_or_default(),
                vec![scripted_call(
                    &format!("c{index}"),
                    &marker(kind, index),
                    json!({}),
                )],
            )),
            Kind::User => unreachable!("user blocks are handled above"),
        }
    }
    if let Some(mut turn) = open.take() {
        turn.replies
            .push(reply(&pending_text.take().unwrap_or_default(), vec![]));
        turns.push(turn);
    }
    turns
}

/// Model double that serves scripted replies in order and fails on an
/// unexpected attempt instead of falling back to a provider.
struct QueueModel {
    queue: Mutex<std::collections::VecDeque<Reply>>,
    attempts: AtomicUsize,
}

impl QueueModel {
    fn new() -> Arc<QueueModel> {
        Arc::new(QueueModel {
            queue: Mutex::new(std::collections::VecDeque::new()),
            attempts: AtomicUsize::new(0),
        })
    }

    fn script(&self, turns: &[Turn]) {
        let mut queue = self.queue.lock().unwrap();
        for turn in turns {
            queue.extend(turn.replies.iter().cloned());
        }
    }
}

impl Model for QueueModel {
    fn attempt(
        &self,
        req: Arc<Request>,
        _cancel: CancelToken,
        _emit: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        self.attempts.fetch_add(1, Ordering::SeqCst);
        let reply = self
            .queue
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| panic!("unexpected model attempt: {:?}", req.input));
        Box::pin(async move { Ok(reply) })
    }
}

struct TestResolver;

impl ModelResolver for TestResolver {
    fn resolve(&self, _alias: Option<&str>) -> ResultOf<ModelAddress> {
        Ok(ModelAddress {
            model: "scripted".to_string(),
            connection: "scripted".to_string(),
        })
    }
}

struct Fixture {
    root: TempDir,
    work: PathBuf,
    store_root: PathBuf,
    home: PathBuf,
}

impl Fixture {
    fn new() -> Fixture {
        let root = TempDir::new().unwrap();
        let work = root.path().join("work");
        let store_root = root.path().join("store");
        let home = root.path().join("home");
        for dir in [&work, &store_root, &home] {
            std::fs::create_dir_all(dir).unwrap();
        }
        for index in [1, 2] {
            std::fs::write(
                work.join(format!("{}.md", marker(Kind::ToolOk, index))),
                "readme body\n",
            )
            .unwrap();
        }
        Fixture {
            root,
            work,
            store_root,
            home,
        }
    }

    /// Init file that enables the preset's plugins, imported by the JSONL
    /// store init so the store selection is unchanged.
    fn preset_init(&self, preset: &Preset) -> Option<PathBuf> {
        if preset.plugins.is_empty() {
            return None;
        }
        let entries: Vec<String> = preset
            .plugins
            .iter()
            .map(|name| format!("{{ name = '{name}' }}"))
            .collect();
        let path = self.root.path().join(format!(
            "preset-{}.lua",
            preset.plugins[0].replace('.', "-")
        ));
        std::fs::write(&path, format!("return {{ {} }}", entries.join(", "))).unwrap();
        Some(path)
    }

    fn headless(&self, model: Arc<QueueModel>, init: Option<PathBuf>) -> Arc<PersistentHeadless> {
        let observe = Arc::new(|_turn: mote::contracts::TurnId, _event: mote::contracts::Event| {})
            as mote::contracts::Observe;
        Arc::new(PersistentHeadless::new(PersistentConfig {
            init: Some(jsonl::init(&self.store_root, init)),
            home: Some(self.home.clone()),
            store_root: self.store_root.clone(),
            directory: self.work.clone(),
            model: model as Arc<dyn Model>,
            resolver: Arc::new(TestResolver) as Arc<dyn ModelResolver>,
            model_alias: None,
            limits: Limits {
                window: 100_000,
                reserve: 1_000,
                framing: 100,
            },
            observe,
        }))
    }
}

async fn within<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(DEADLOCK, future)
        .await
        .expect("deadlock guard expired")
}

fn loop_config(width: u16) -> LoopConfig {
    LoopConfig {
        width,
        height: 24,
        tick_interval: Duration::from_millis(1),
    }
}

fn committed_rows(entries: &[TypedTraceEntry]) -> Vec<StyledLine> {
    let mut rows = Vec::new();
    for entry in entries {
        match entry.kind {
            WriteKind::Committed => rows.extend(entry.lines.iter().cloned()),
            WriteKind::Replaced => rows = entry.lines.clone(),
            _ => {}
        }
    }
    rows
}

/// Run the terminal loop over `hl`, optionally driving turns while it runs
/// (live), until every marker is committed. Returns the committed rows.
async fn drive_frames(
    hl: &Arc<PersistentHeadless>,
    width: u16,
    turns: Vec<Turn>,
    markers: &[String],
    expanded: bool,
) -> (Vec<StyledLine>, Vec<StyledLine>) {
    let manual = Arc::new(ManualClock::new());
    let clock: Arc<dyn Clock> = manual.clone();
    let sink = CaptureSink::new(clock.clone());
    let typed = sink.typed_trace_handle();
    let input = SharedQueueInput::new();
    if expanded {
        // Ctrl+O before anything else: the live and replayed rows all use
        // the expanded view.
        input.push(InputEvent::Key(KeyStroke::named("ctrl+o", None)));
    }
    let handle = tokio::spawn(run_terminal_with_theme(
        Arc::clone(hl),
        input.clone(),
        sink,
        clock,
        loop_config(width),
        None,
        ColorCapability::TrueColor,
    ));
    for turn in turns {
        within(hl.turn(turn.prompt.clone()))
            .await
            .unwrap_or_else(|fault| panic!("scripted turn failed: {fault:?}"));
    }
    // Wait until the committed transcript stops growing. Markers can be
    // collapsed inside a group, so they are not a reliable settle signal.
    let mut stable = 0usize;
    let mut last_len = usize::MAX;
    let mut spins = 0usize;
    while stable < 2_000 {
        let len = committed_rows(&typed.lock().unwrap()).len();
        if len == last_len && len > 0 {
            stable += 1;
        } else {
            stable = 0;
            last_len = len;
        }
        spins += 1;
        if spins > 2_000_000 {
            panic!("transcript never settled for markers {markers:?}");
        }
        tokio::task::yield_now().await;
    }
    input.push(InputEvent::InterruptKey);
    let mut presses = 0usize;
    while !handle.is_finished() {
        tokio::task::yield_now().await;
        presses += 1;
        if presses % 1_000 == 0 {
            input.push(InputEvent::InterruptKey);
        }
    }
    handle.await.expect("terminal task panicked").unwrap();
    let entries = typed.lock().unwrap().clone();
    let live = entries
        .iter()
        .rev()
        .find(|entry| entry.kind == WriteKind::Live)
        .map(|entry| entry.lines.clone())
        .unwrap_or_default();
    (committed_rows(&entries), live)
}

/// An unpainted blank row: no text and no background on any span.
fn is_unpainted_blank(line: &StyledLine) -> bool {
    line.plain_text().is_empty()
        && line.background.is_none()
        && line.spans.iter().all(|span| span.background.is_none())
}

fn texts(rows: &[StyledLine]) -> Vec<String> {
    rows.iter().map(StyledLine::plain_text).collect()
}

fn first_row_with_after(rows: &[StyledLine], needle: &str, after: usize) -> Option<usize> {
    rows.iter()
        .enumerate()
        .skip(after + 1)
        .find(|(_, row)| row.plain_text().contains(needle))
        .map(|(index, _)| index)
}

/// Unpainted blank rows between the first row of `first` and the first row
/// of `second`. Body rows of the first block sit in that span too, but they
/// are never unpainted blanks, so counting blanks is exact.
fn blanks_between(rows: &[StyledLine], first: &str, second: &str) -> Option<usize> {
    let start = rows
        .iter()
        .position(|row| row.plain_text().contains(first))?;
    let end = first_row_with_after(rows, second, start)?;
    Some(
        rows[start + 1..end]
            .iter()
            .filter(|row| is_unpainted_blank(row))
            .count(),
    )
}

/// Structural rules that hold for every transcript.
fn structural_violations(rows: &[StyledLine]) -> Vec<String> {
    let mut problems = Vec::new();
    if rows.first().is_some_and(is_unpainted_blank) {
        problems.push("leading blank row".to_string());
    }
    for (index, pair) in rows.windows(2).enumerate() {
        if is_unpainted_blank(&pair[0]) && is_unpainted_blank(&pair[1]) {
            problems.push(format!("adjacent blank rows at {index}"));
        }
    }
    problems
}

/// Blocks in the transcript a pair produces. Every turn starts with a user
/// block; two prose blocks never share a turn; adjacent tool calls form one
/// group.
fn expected_blocks(first: Kind, second: Kind) -> usize {
    let mut seq: Vec<Kind> = Vec::new();
    for kind in [first, second] {
        let needs_prompt = kind == Kind::User
            || seq.is_empty()
            || (kind == Kind::Prose && seq.last() == Some(&Kind::Prose));
        if needs_prompt && kind != Kind::User {
            seq.push(Kind::User);
        }
        seq.push(kind);
    }
    let mut blocks = 0;
    let mut in_group = false;
    for kind in seq {
        if is_tool(kind) {
            if !in_group {
                blocks += 1;
            }
            in_group = true;
        } else {
            blocks += 1;
            in_group = false;
        }
    }
    blocks
}

fn is_tool(kind: Kind) -> bool {
    matches!(kind, Kind::ToolOk | Kind::ToolFail | Kind::ToolUnknown)
}

/// Checks the separation between two blocks. Adjacent tool calls form one
/// tool group by design, so a tool pair must stay unbroken. Tool rows can
/// collapse or truncate their names (quiet at 20 columns), so a tool block
/// is located only when its marker is visible; the total blank-row count
/// in `matrix` still applies then. Prose and user markers are always shown,
/// so those pairs must be located.
/// Blank rows inside the tool group that a tool pair forms, from the first
/// call's row to the second's. Zero when the pair is not two tool calls or
/// when a marker is collapsed out of view.
fn group_blank_rows(
    rows: &[StyledLine],
    first: Kind,
    second: Kind,
    markers: &[String; 2],
) -> usize {
    if !(is_tool(first) && is_tool(second)) {
        return 0;
    }
    // A first marker that is truncated out of view starts the group at the
    // first row after the prompt's block.
    let start = rows
        .iter()
        .position(|row| row.plain_text().contains(&markers[0]))
        .or_else(|| {
            let prompt = rows
                .iter()
                .position(|row| row.plain_text().contains("PROMPT"))?;
            let gap = rows[prompt + 1..]
                .iter()
                .take_while(|row| is_unpainted_blank(row))
                .count();
            Some(prompt + 1 + gap)
        });
    // The pair is the last block of its transcript, so a second marker that a
    // preset truncated out of view still bounds the group at the last row.
    let end = rows
        .iter()
        .rposition(|row| row.plain_text().contains(&markers[1]))
        .or(rows.len().checked_sub(1));
    let (Some(start), Some(end)) = (start, end) else {
        return 0;
    };
    rows[start..=end]
        .iter()
        .filter(|row| is_unpainted_blank(row))
        .count()
}

fn gap_problem(
    rows: &[StyledLine],
    first: Kind,
    second: Kind,
    markers: &[String; 2],
) -> Option<String> {
    let tool_pair = is_tool(first) || is_tool(second);
    if is_tool(first) && is_tool(second) {
        // Adjacent calls are one group. A native group may separate a call
        // with a body from its neighbours by the configured gap, which is a
        // blank row inside the group, not a block boundary.
        let inside = group_blank_rows(rows, first, second, markers);
        return (inside > DEFAULT_GAP)
            .then(|| format!("tool group has {inside} blank rows inside, more than the gap"));
    }
    match blanks_between(rows, &markers[0], &markers[1]) {
        Some(1) => None,
        Some(count) => Some(format!(
            "{count} blank rows between blocks: {:?}",
            texts(rows)
        )),
        None if tool_pair => None,
        None => Some(format!("markers not found: {:?}", texts(rows))),
    }
}

#[derive(Debug)]
struct Failure {
    case: String,
    detail: String,
}

fn case_label(preset: &str, width: u16, first: Kind, second: Kind) -> String {
    format!("[{preset}] width {width} {first:?} -> {second:?}")
}

/// Full matrix: every ordered pair x presets x widths, checked on live,
/// replay and fresh resume. All failures are collected and reported together.
async fn separation_matrix_failures(expanded: bool) -> Vec<Failure> {
    let mut failures: Vec<Failure> = Vec::new();
    for preset in PRESETS {
        for width in WIDTHS {
            for first in KINDS {
                for second in KINDS {
                    let case = format!(
                        "{} expanded={expanded}",
                        case_label(preset.name, width, first, second)
                    );
                    let fx = Fixture::new();
                    let init = fx.preset_init(preset);
                    let turns = script_pair(first, second);
                    let model = QueueModel::new();
                    // A second prose block starts a new turn, so the block that
                    // follows the first prose is that turn's prompt.
                    let second_marker = if first == Kind::Prose && second == Kind::Prose {
                        "PROMPT".to_string()
                    } else {
                        marker(second, 2)
                    };
                    let markers = [marker(first, 1), second_marker];
                    let hl = fx.headless(Arc::clone(&model), init.clone());
                    within(hl.create("s1")).await.unwrap();
                    model.script(&turns);
                    let (live, live_frame) =
                        drive_frames(&hl, width, turns, &markers, expanded).await;
                    let (replay, replay_frame) =
                        drive_frames(&hl, width, Vec::new(), &markers, expanded).await;
                    let resumed_host = fx.headless(QueueModel::new(), init);
                    within(resumed_host.resume("s1")).await.unwrap();
                    let (resume, resume_frame) =
                        drive_frames(&resumed_host, width, Vec::new(), &markers, expanded).await;

                    // Idle live area: the composer sits `composer_gap` unpainted
                    // rows below the transcript, on every path.
                    for (path, frame) in [
                        ("live", &live_frame),
                        ("replay", &replay_frame),
                        ("resume", &resume_frame),
                    ] {
                        let leading = frame
                            .iter()
                            .take_while(|row| is_unpainted_blank(row))
                            .count();
                        if leading != preset.composer_gap {
                            failures.push(Failure {
                                case: format!("{case} ({path}) composer gap"),
                                detail: format!(
                                    "{leading} blank rows above the composer, expected {}: {:?}",
                                    preset.composer_gap,
                                    texts(frame)
                                ),
                            });
                        }
                    }
                    let (live_text, replay_text, resume_text) =
                        (texts(&live), texts(&replay), texts(&resume));
                    if live_text != replay_text || live_text != resume_text {
                        failures.push(Failure {
                            case: case.clone(),
                            detail: format!(
                                "paths differ\nlive:   {live_text:?}\nreplay: {replay_text:?}\nresume: {resume_text:?}"
                            ),
                        });
                    }
                    for (path, rows) in [("live", &live), ("replay", &replay), ("resume", &resume)]
                    {
                        let problems = structural_violations(rows);
                        if !problems.is_empty() {
                            failures.push(Failure {
                                case: format!("{case} ({path})"),
                                detail: problems.join("; "),
                            });
                        }
                        // Blank rows between blocks: every blank row except
                        // those inside a tool group.
                        let total = rows.iter().filter(|row| is_unpainted_blank(row)).count();
                        let blanks = total - group_blank_rows(rows, first, second, &markers);
                        let expected = expected_blocks(first, second) - 1;
                        if blanks != expected {
                            failures.push(Failure {
                                case: format!("{case} ({path})"),
                                detail: format!(
                                    "{blanks} blank rows, expected {expected}: {:?}",
                                    texts(rows)
                                ),
                            });
                        }
                        if let Some(problem) = gap_problem(rows, first, second, &markers) {
                            failures.push(Failure {
                                case: format!("{case} ({path})"),
                                detail: problem,
                            });
                        }
                    }
                }
            }
        }
    }
    failures
}

fn assert_no_failures(failures: Vec<Failure>) {
    assert!(
        failures.is_empty(),
        "{} failing cases:\n{}",
        failures.len(),
        failures
            .iter()
            .map(|failure| format!("- {}: {}", failure.case, failure.detail))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[tokio::test]
async fn transcript_separation_matrix_is_one_blank_row_on_every_path() {
    assert_no_failures(separation_matrix_failures(false).await);
}

/// The same matrix with Ctrl+O applied: live, replayed and resumed rows must
/// still agree, with one blank row between blocks, in the expanded view.
#[tokio::test]
async fn transcript_separation_matrix_is_one_blank_row_when_expanded() {
    assert_no_failures(separation_matrix_failures(true).await);
}

impl Fixture {
    /// Init file with one extra plugin source. The file is passed as the
    /// init, which the JSONL store init imports.
    fn custom_init(&self, name: &str, source: &str) -> PathBuf {
        let path = self.root.path().join(name);
        std::fs::write(&path, source).unwrap();
        path
    }
}

/// Run one scripted pair live, then replay and resume it. Returns the three
/// row sets, live first.
async fn three_paths(
    fx: &Fixture,
    init: Option<PathBuf>,
    width: u16,
    first: Kind,
    second: Kind,
) -> [Vec<StyledLine>; 3] {
    let turns = script_pair(first, second);
    let model = QueueModel::new();
    model.script(&turns);
    let markers = [marker(first, 1), marker(second, 2)];
    let hl = fx.headless(Arc::clone(&model), init.clone());
    within(hl.create("s1")).await.unwrap();
    let (live, _) = drive_frames(&hl, width, turns, &markers, false).await;
    let (replay, _) = drive_frames(&hl, width, Vec::new(), &markers, false).await;
    let resumed = fx.headless(QueueModel::new(), init);
    within(resumed.resume("s1")).await.unwrap();
    let (resume, _) = drive_frames(&resumed, width, Vec::new(), &markers, false).await;
    [live, replay, resume]
}

fn assert_paths_agree(paths: &[Vec<StyledLine>; 3], context: &str) {
    let [live, replay, resume] = paths;
    assert_eq!(
        texts(live),
        texts(replay),
        "{context}: replay differs from live"
    );
    assert_eq!(
        texts(live),
        texts(resume),
        "{context}: resume differs from live"
    );
}

/// `gap` sets the blank rows between blocks on live, replay and resume.
#[tokio::test]
async fn gap_hook_sets_blank_rows_between_blocks_on_every_path() {
    for gap in [0usize, 2] {
        let init_source = format!(
            "return {{ {{ name = 'test.transcript-gap', setup = function() \
             mote.register_ui_transcript({{ gap = {gap}, gutter = 1 }}) end }} }}"
        );
        for (first, second) in [(Kind::User, Kind::Prose), (Kind::Prose, Kind::ToolOk)] {
            let fx = Fixture::new();
            let init = fx.custom_init("gap-init.lua", &init_source);
            let paths = three_paths(&fx, Some(init), 40, first, second).await;
            let context = format!("gap {gap} {first:?} -> {second:?}");
            assert_paths_agree(&paths, &context);
            let rows = &paths[0];
            let blanks = rows.iter().filter(|row| is_unpainted_blank(row)).count();
            let expected = (expected_blocks(first, second) - 1) * gap;
            assert_eq!(blanks, expected, "{context}: {:?}", texts(rows));
            // Adjacent blank rows are the gap itself when gap > 1; only a
            // leading blank row is always wrong.
            assert!(
                rows.first().is_none_or(|row| !is_unpainted_blank(row)),
                "{context}"
            );
            if gap <= 1 {
                assert!(structural_violations(rows).is_empty(), "{context}");
            }
        }
    }
}

/// `gutter` indents Rust-drawn prose; the default preset has no assistant
/// prefix, so the indent is the gutter alone.
#[tokio::test]
async fn transcript_hook_gutter_indents_rust_drawn_prose() {
    for gutter in [0usize, 2] {
        let fx = Fixture::new();
        let init = fx.custom_init(
            "gutter-init.lua",
            &format!(
                "return {{ {{ name = 'test.transcript-gutter', setup = function() \
                 mote.register_ui_transcript({{ gap = 1, gutter = {gutter} }}) end }} }}"
            ),
        );
        let paths = three_paths(&fx, Some(init), 40, Kind::Prose, Kind::Prose).await;
        let prose = paths[0]
            .iter()
            .map(StyledLine::plain_text)
            .find(|text| text.contains("PROSEMARK1"))
            .expect("prose row");
        let indent = prose.len() - prose.trim_start().len();
        assert_eq!(indent, gutter, "gutter {gutter}: {prose:?}");
    }
}

/// A hook's leading and trailing unpainted blanks are trimmed; its tinted
/// rows are content and stay.
#[tokio::test]
async fn transcript_hook_trims_extra_blank_rows_and_keeps_tinted_rows() {
    let fx = Fixture::new();
    let init = fx.custom_init(
        "trim-init.lua",
        r#"return { { name = 'test.transcript-trim', setup = function()
            mote.register_ui_tools(function(ctx)
                return {
                    { type = "blank" },
                    { type = "blank" },
                    { spans = { { text = "", token = "message.userBackground" } },
                      background = "message.userBackground" },
                    { spans = { { text = "TRIMROW " .. (ctx.name or ""), token = "tool.name" } } },
                    { type = "blank" },
                    { type = "blank" },
                }
            end)
        end } }"#,
    );
    let paths = three_paths(&fx, Some(init), 40, Kind::Prose, Kind::ToolOk).await;
    assert_paths_agree(&paths, "trim hook");
    let rows = &paths[0];
    let hook = rows
        .iter()
        .position(|row| row.plain_text().contains("TRIMROW"))
        .expect("hook row");
    let text = texts(rows);
    assert!(is_unpainted_blank(&rows[hook - 2]), "{text:?}");
    assert!(
        !is_unpainted_blank(&rows[hook - 1]),
        "tinted row stays: {text:?}"
    );
    // Blank rows after the hook's header belong to the tool's own detail
    // that follows, so they are interior to the block and stay.
    assert_eq!(
        rows[hook + 1..]
            .iter()
            .take_while(|row| is_unpainted_blank(row))
            .count(),
        2,
        "interior rows stay: {text:?}"
    );
}
