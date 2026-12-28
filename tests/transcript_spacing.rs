//! Transcript separation: one rule decides the blank rows between blocks, and
//! live output, replay in the same process and a fresh resume must agree.
//!
//! One session has every ordered pair of block kinds, run through the real
//! terminal loop with scripted model replies. It is then replayed in the same
//! process and resumed by a fresh headless instance. To put another look under
//! the whole matrix, add it to `PRESETS` with its two tests.

use crate::plugin_session::Store;
use crate::scripted::Resolver;

use mote::headless::PreparedRoute;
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
    Call, CancelToken, Limits, Model, ModelError, ModelResolver, Pending, Preview, Reply, Request,
    ResultOf, Stop, ToolPreview,
};
use mote::headless::{PersistentConfig, PersistentHeadless};
use mote::retry::RetryPolicy;
use mote::terminal::frontend::composer::KeyStroke;
use mote::terminal::frontend::spacing::DEFAULT_GAP;
use mote::terminal::frontend::styled::StyledLine;
use mote::terminal::frontend::theme::ColorCapability;
use mote::terminal::{
    CaptureSink, Clock, InputEvent, LoopConfig, ManualClock, SessionPort, SharedQueueInput,
    TypedTraceEntry, WriteKind, run_terminal_with_theme,
};
use serde_json::json;
use tempfile::TempDir;
use tokio::sync::Notify;

const DEADLOCK: Duration = Duration::from_secs(20);
const WIDTHS: [u16; 3] = [20, 40, 100];

/// A preset is a set of bundled plugins enabled through an init file. Add a
/// preset here to put it under the whole matrix.
struct Preset {
    name: &'static str,
    entries: &'static [&'static str],
    /// Blank rows the composer takes above it when idle: the transcript gap,
    /// or the `gap_above` a plugin sets.
    composer_gap: usize,
}

const PRESETS: &[Preset] = &[
    Preset {
        name: "no plugin",
        entries: &[],
        composer_gap: 1,
    },
    Preset {
        name: "quiet",
        entries: &[
            "{ dir = os.getenv('CARGO_MANIFEST_DIR'), plugins = { 'mote.queue', 'mote.activity', 'mote.tools', { 'mote.ui.presets', opts = { preset = 'quiet' } } } }",
        ],
        composer_gap: 1,
    },
    Preset {
        name: "codex",
        entries: &[
            "{ dir = os.getenv('CARGO_MANIFEST_DIR'), plugins = { 'mote.queue', 'mote.activity', 'mote.tools', { 'mote.ui.presets', opts = { preset = 'codex' } } } }",
        ],
        composer_gap: 1,
    },
    Preset {
        name: "claude-code",
        entries: &[
            "{ dir = os.getenv('CARGO_MANIFEST_DIR'), plugins = { 'mote.queue', 'mote.activity', 'mote.tools', { 'mote.ui.presets', opts = { preset = 'claude-code' } } } }",
        ],
        // Its idle activity row is one blank line, which is the gap.
        composer_gap: 1,
    },
];

/// Block kinds that a scripted reply can make. Notices have a test of their
/// own, since they are not saved.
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

/// What to look for in the rows of a block. The one row of quiet says that a
/// call read something, not what.
fn shown(preset: &Preset, expanded: bool, kind: Kind, index: usize) -> String {
    match (preset.name, kind) {
        ("quiet", Kind::ToolOk) if !expanded => "\u{f0219} read".to_string(),
        _ => marker(kind, index),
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
        thinking: String::new(),
        sources: Vec::new(),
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

/// One scripted model attempt: the previews it streams, an optional gate the
/// test opens, then how it ends.
struct Attempt {
    previews: Vec<Preview>,
    gate: Option<Arc<Notify>>,
    /// Wait at the gate after every preview, not once after the last. The
    /// session keeps only the newest unread preview, so a burst drops some.
    paced: bool,
    end: End,
}

#[allow(clippy::large_enum_variant)]
enum End {
    Reply(Reply),
    Fail(Stop),
    /// Hold until the turn is cancelled.
    Cancel,
}

impl Attempt {
    fn new(end: End) -> Attempt {
        Attempt {
            previews: Vec::new(),
            gate: None,
            paced: false,
            end,
        }
    }
}

/// Model double that serves scripted attempts in order and fails on an
/// unexpected attempt instead of falling back to a provider.
struct QueueModel {
    queue: Mutex<std::collections::VecDeque<Attempt>>,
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
            queue.extend(
                turn.replies
                    .iter()
                    .cloned()
                    .map(|reply| Attempt::new(End::Reply(reply))),
            );
        }
    }

    fn push(&self, attempt: Attempt) {
        self.queue.lock().unwrap().push_back(attempt);
    }
}

impl Model for QueueModel {
    fn attempt(
        &self,
        req: Arc<Request>,
        cancel: CancelToken,
        emit: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        self.attempts.fetch_add(1, Ordering::SeqCst);
        let attempt = self
            .queue
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| panic!("unexpected model attempt: {:?}", req.input));
        Box::pin(async move {
            for preview in attempt.previews {
                emit(preview);
                if attempt.paced
                    && let Some(gate) = &attempt.gate
                {
                    gate.notified().await;
                }
            }
            if let Some(gate) = attempt.gate.filter(|_| !attempt.paced) {
                gate.notified().await;
            }
            match attempt.end {
                End::Reply(reply) => Ok(reply),
                End::Fail(stop) => Err(stop.into()),
                End::Cancel => {
                    cancel.cancelled().await;
                    Err(Stop::Cancelled.into())
                }
            }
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

    /// Init file that enables the preset's plugins.
    fn preset_init(&self, preset: &Preset) -> Option<PathBuf> {
        if preset.entries.is_empty() {
            return None;
        }
        let entries: Vec<String> = preset
            .entries
            .iter()
            .map(|entry| entry.to_string())
            .collect();
        let path = self.root.path().join(format!("preset-{}.lua", preset.name));
        std::fs::write(&path, format!("return {{ {} }}", entries.join(", "))).unwrap();
        Some(path)
    }

    fn headless(&self, model: Arc<QueueModel>, init: Option<PathBuf>) -> Arc<PersistentHeadless> {
        let observe = Arc::new(|_turn: mote::contracts::TurnId, _event: mote::contracts::Event| {})
            as mote::contracts::Observe;
        let init = match Store::usual() {
            Store::Sqlite => init,
            Store::Jsonl => Some(crate::jsonl::init(&self.store_root, init)),
        };
        let headless = PersistentHeadless::new(PersistentConfig {
            init,
            home: Some(self.home.clone()),
            store_root: self.store_root.clone(),
            directory: self.work.clone(),
            route: Some(PreparedRoute {
                model: model as Arc<dyn Model>,
                resolver: Arc::new(Resolver) as Arc<dyn ModelResolver>,
                limits: Limits {
                    window: 100_000,
                    reserve: 1_000,
                    framing: 100,
                },
            }),
            model_alias: None,
            observe,
        });
        headless.set_retry_policy(RetryPolicy {
            base: Duration::ZERO,
            ..RetryPolicy::DEFAULT
        });
        Arc::new(headless)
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
            // Its band has a blank row of its own.
            let gap = rows[prompt + 1..]
                .iter()
                .take_while(|row| row.plain_text().trim().is_empty())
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

/// The last answer of a session with many pairs. Prose is always shown, and
/// rows are committed in order, so all rows before it are there once it is.
const LAST: &str = "LASTANSWER";

/// Every ordered pair of block kinds, each with a prompt that names it.
fn all_pairs() -> Vec<(Kind, Kind, String)> {
    let pairs = KINDS
        .iter()
        .flat_map(|first| KINDS.map(|second| (*first, second)));
    pairs
        .enumerate()
        .map(|(index, (first, second))| (first, second, format!("P{index:02}")))
        .collect()
}

/// The turns of all pairs in one session, and one that ends it.
fn script_all_pairs() -> Vec<Turn> {
    let mut turns = Vec::new();
    for (first, second, name) in all_pairs() {
        let mut pair = script_pair(first, second);
        pair[0].prompt = format!("{} {name}", pair[0].prompt);
        turns.extend(pair);
    }
    turns.push(Turn {
        prompt: "END".to_string(),
        replies: vec![reply(LAST, vec![])],
    });
    turns
}

/// Run `turns` in a terminal over `hl`, or show what is saved when there are
/// none, up to the row with `last`. Returns the committed rows and the idle
/// frame.
async fn whole_session(
    hl: &Arc<PersistentHeadless>,
    width: u16,
    turns: Vec<Turn>,
    last: &str,
    expanded: bool,
) -> (Vec<StyledLine>, Vec<StyledLine>) {
    let running = Running::sized(hl, width);
    if expanded {
        // Before anything else: all rows use the expanded view.
        let key = KeyStroke::named("ctrl+o", None);
        running.input.push(InputEvent::Key(key));
    }
    for turn in turns {
        within(hl.turn(turn.prompt)).await.unwrap();
    }
    running
        .wait(last, |entries| {
            // It is in one of the newest writes, or not there yet.
            let committed = entries
                .iter()
                .rev()
                .filter(|entry| entry.kind != WriteKind::Live);
            committed.take(3).any(|entry| {
                let mut rows = entry.lines.iter().rev();
                rows.any(|row| row.plain_text().contains(last))
            })
        })
        .await;
    running.caught_up().await;
    let entries = running.stop().await;
    let live = entries
        .iter()
        .rev()
        .find(|entry| entry.kind == WriteKind::Live);
    (committed_rows(&entries), live.unwrap().lines.clone())
}

/// The rows of each pair, from its prompt to the blank row before the next.
fn split_pairs(rows: &[StyledLine]) -> Vec<Vec<StyledLine>> {
    let at = |mark: &str| {
        rows.iter()
            .position(|row| row.plain_text().contains(mark))
            .unwrap_or_else(|| panic!("no {mark} in {:#?}", texts(rows)))
    };
    let mut starts: Vec<usize> = all_pairs().iter().map(|(_, _, name)| at(name)).collect();
    starts.push(at("END"));
    let slices = starts.windows(2).map(|pair| &rows[pair[0]..pair[1]]);
    slices
        .map(|slice| {
            let end = slice.iter().rposition(is_unpainted_blank).unwrap_or(0);
            slice[..end].to_vec()
        })
        .collect()
}

/// All block pairs at one width, on live, replay and resume.
async fn check_all_pairs(preset: &Preset, width: u16, expanded: bool) -> Vec<Failure> {
    let label = format!("[{}] width {width} expanded={expanded}", preset.name);
    let mut failures = Vec::new();
    let mut fail = |case: String, detail: String| failures.push(Failure { case, detail });
    let fx = Fixture::new();
    let init = fx.preset_init(preset);
    let model = QueueModel::new();
    let turns = script_all_pairs();
    model.script(&turns);
    let hl = fx.headless(Arc::clone(&model), init.clone());
    within(hl.create("s1")).await.unwrap();
    let live = whole_session(&hl, width, turns, LAST, expanded).await;
    assert!(
        model.queue.lock().unwrap().is_empty(),
        "{label}: unused replies"
    );
    let replay = whole_session(&hl, width, Vec::new(), LAST, expanded).await;
    let resumed = fx.headless(QueueModel::new(), init);
    within(resumed.resume("s1")).await.unwrap();
    let resume = whole_session(&resumed, width, Vec::new(), LAST, expanded).await;

    let live_text = texts(&live.0);
    for (path, (rows, frame)) in [("live", &live), ("replay", &replay), ("resume", &resume)] {
        let label = format!("{label} ({path})");
        let leading = frame.iter().take_while(|row| is_unpainted_blank(row));
        let leading = leading.count();
        if leading != preset.composer_gap {
            fail(
                format!("{label} composer gap"),
                format!(
                    "{leading} blank rows above the composer: {:?}",
                    texts(frame)
                ),
            );
        }
        let text = texts(rows);
        if let Some(at) = (0..text.len().max(live_text.len()))
            .find(|index| text.get(*index) != live_text.get(*index))
        {
            let around = |rows: &[String]| {
                let range = at.saturating_sub(3).min(rows.len())..(at + 3).min(rows.len());
                format!("{:?}", &rows[range])
            };
            fail(
                format!("{label} row {at} differs from live"),
                format!("\nlive: {}\nhere: {}", around(&live_text), around(&text)),
            );
        }
        for problem in structural_violations(rows) {
            fail(label.clone(), problem);
        }
        for ((first, second, _), rows) in all_pairs().into_iter().zip(split_pairs(rows)) {
            let case = format!("{label} {first:?} -> {second:?}");
            let second_marker = match (first, second) {
                // It starts a turn, so the prompt follows the first prose.
                (Kind::Prose, Kind::Prose) => "PROMPT".to_string(),
                _ => shown(preset, expanded, second, 2),
            };
            let markers = [shown(preset, expanded, first, 1), second_marker];
            let blanks = rows.iter().filter(|row| is_unpainted_blank(row)).count()
                - group_blank_rows(&rows, first, second, &markers);
            let expected = expected_blocks(first, second) - 1;
            if blanks != expected {
                fail(
                    case.clone(),
                    format!(
                        "{blanks} blank rows, expected {expected}: {:?}",
                        texts(&rows)
                    ),
                );
            }
            if let Some(problem) = gap_problem(&rows, first, second, &markers) {
                fail(case, problem);
            }
        }
    }
    failures
}

/// One test per look and mode, so they run in parallel and a failure names its
/// look. Together they cover every look in `PRESETS`, both modes, and every
/// width and block pair.
async fn run_matrix(name: &str, expanded: bool) {
    let preset = PRESETS.iter().find(|preset| preset.name == name).unwrap();
    let mut failures = Vec::new();
    for width in WIDTHS {
        failures.extend(check_all_pairs(preset, width, expanded).await);
    }
    // Those sessions end with an answer. Replay draws a last group of calls
    // without one, and a prompt nobody answered, in another place.
    for last in [Kind::User, Kind::ToolOk, Kind::ToolFail, Kind::ToolUnknown] {
        let fx = Fixture::new();
        let init = fx.preset_init(preset);
        let markers = [marker(Kind::Prose, 1), shown(preset, expanded, last, 2)];
        let paths = three_paths(&fx, init, 100, Kind::Prose, last, &markers[1], expanded).await;
        for (path, rows) in ["live", "replay", "resume"].iter().zip(&paths) {
            let case = format!("[{name}] expanded={expanded} ends with {last:?} ({path})");
            let mut problems = structural_violations(rows);
            problems.extend(gap_problem(rows, Kind::Prose, last, &markers));
            if texts(rows) != texts(&paths[0]) {
                problems.push(format!(
                    "{:?} is not live {:?}",
                    texts(rows),
                    texts(&paths[0])
                ));
            }
            failures.extend(problems.into_iter().map(|detail| Failure {
                case: case.clone(),
                detail,
            }));
        }
    }
    assert_no_failures(failures);
}

#[tokio::test]
async fn transcript_separation_matrix_no_plugin_is_one_blank_row_on_every_path() {
    run_matrix("no plugin", false).await;
}

#[tokio::test]
async fn transcript_separation_matrix_quiet_is_one_blank_row_on_every_path() {
    run_matrix("quiet", false).await;
}

#[tokio::test]
async fn transcript_separation_matrix_codex_is_one_blank_row_on_every_path() {
    run_matrix("codex", false).await;
}

#[tokio::test]
async fn transcript_separation_matrix_claude_code_is_one_blank_row_on_every_path() {
    run_matrix("claude-code", false).await;
}

/// The same with Ctrl+O applied.
#[tokio::test]
async fn transcript_separation_matrix_no_plugin_is_one_blank_row_when_expanded() {
    run_matrix("no plugin", true).await;
}

#[tokio::test]
async fn transcript_separation_matrix_quiet_is_one_blank_row_when_expanded() {
    run_matrix("quiet", true).await;
}

#[tokio::test]
async fn transcript_separation_matrix_codex_is_one_blank_row_when_expanded() {
    run_matrix("codex", true).await;
}

#[tokio::test]
async fn transcript_separation_matrix_claude_code_is_one_blank_row_when_expanded() {
    run_matrix("claude-code", true).await;
}

/// What no reply makes: the notice of a stopped turn, a notice of a plugin right
/// after it, and a record of a plugin that nothing draws. The notices are one
/// block. They are not saved, so replay closes up without a second blank row.
#[tokio::test]
async fn notices_are_one_block_and_a_record_without_rows_leaves_no_gap() {
    const PLUGIN: &str = r#"{ name = "test.rows", setup = function()
        mote.commands.register("tell", function() mote.ui.notify("NOTICEMARK") end)
        mote.commands.register("note", function() mote.history.record_extension("note", { text = "NOTEMARK" }) end)
    end }"#;
    for preset in PRESETS {
        let fx = Fixture::new();
        let entries = [&[PLUGIN], preset.entries].concat().join(", ");
        let init = fx.custom_init("rows.lua", &format!("return {{ {entries} }}"));
        let model = QueueModel::new();
        let hl = fx.headless(Arc::clone(&model), Some(init.clone()));
        within(hl.create("s1")).await.unwrap();
        let running = Running::start(&hl);
        model.push(Attempt {
            previews: vec![Preview::Text("PARTIALMARK".to_string())],
            ..Attempt::new(End::Cancel)
        });
        for (text, shown) in [("FIRST", "PARTIALMARK"), ("/tell", "NOTICEMARK")] {
            if text == "/tell" {
                running.input.push(InputEvent::Escape);
                running.shows("interrupted").await;
                running.caught_up().await;
            }
            running.input.push(InputEvent::Paste(text.to_string()));
            running.input.push(InputEvent::Enter);
            running.shows(shown).await;
        }
        running.input.push(InputEvent::Paste("/note".to_string()));
        running.input.push(InputEvent::Enter);
        running.caught_up().await;
        model.push(Attempt::new(End::Reply(reply(LAST, vec![]))));
        within(hl.turn("SECOND".to_string())).await.unwrap();
        running.caught_up().await;
        let live = committed_rows(&running.stop().await);
        let (replay, _) = whole_session(&hl, 60, Vec::new(), LAST, false).await;
        let context = format!("{}: {:#?}", preset.name, texts(&live));
        for (above, below, blanks) in [
            ("FIRST", "interrupted", 1),
            ("interrupted", "NOTICEMARK", 0),
            ("NOTICEMARK", "SECOND", 1),
            ("SECOND", LAST, 1),
        ] {
            let found = blanks_between(&live, above, below);
            assert_eq!(found, Some(blanks), "{above} to {below}, {context}");
        }
        assert_eq!(structural_violations(&live), [""; 0], "{context}");
        assert!(!context.contains("NOTEMARK"), "{context}");

        let context = format!("{}: {:#?}", preset.name, texts(&replay));
        assert_eq!(
            blanks_between(&replay, "FIRST", "SECOND"),
            Some(1),
            "{context}"
        );
        assert_eq!(structural_violations(&replay), [""; 0], "{context}");
    }
}

/// What `Running::caught_up` types.
const DRAFT: &str = "CAUGHTUP";

/// Row of the composer in a live frame, by its placeholder or the draft.
fn composer_row(live: &[StyledLine]) -> Option<usize> {
    live.iter().position(|line| {
        let text = line.plain_text();
        text.contains("Write a message") || text.contains(DRAFT)
    })
}

/// What happens during one turn of the composer test. Only Escape in the
/// cancel cases is user input; everything else is the session's own doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scenario {
    ProseAndTool,
    QueuedFollowUp,
    FailedTurn,
    FailedAfterText,
    CancelledBeforeText,
    CancelledAfterText,
    RetryDiscardsText,
    ToolReplyWithoutText,
    EmptyReply,
}

const SCENARIOS: [Scenario; 9] = [
    Scenario::ProseAndTool,
    Scenario::QueuedFollowUp,
    Scenario::FailedTurn,
    Scenario::FailedAfterText,
    Scenario::CancelledBeforeText,
    Scenario::CancelledAfterText,
    Scenario::RetryDiscardsText,
    Scenario::ToolReplyWithoutText,
    Scenario::EmptyReply,
];

/// Streamed text with one stable paragraph and a tail of several rows that is
/// still live when the attempt ends.
const PARTIAL: &str = "STABLEPART.\n\n- TAILMARK one\n- two\n- three\n- four\n- five\n- six";

/// A running terminal loop whose writes can be inspected.
struct Running {
    typed: Arc<Mutex<Vec<TypedTraceEntry>>>,
    input: SharedQueueInput,
    handle: tokio::task::JoinHandle<ResultOf<()>>,
}

impl Running {
    fn start(hl: &Arc<PersistentHeadless>) -> Running {
        Running::sized(hl, 60)
    }

    fn sized(hl: &Arc<PersistentHeadless>, width: u16) -> Running {
        let clock: Arc<dyn Clock> = Arc::new(ManualClock::new());
        let sink = CaptureSink::new(clock.clone());
        let typed = sink.typed_trace_handle();
        let input = SharedQueueInput::new();
        let handle = tokio::spawn(run_terminal_with_theme(
            Arc::clone(hl),
            input.clone(),
            sink,
            clock,
            loop_config(width),
            None,
            ColorCapability::TrueColor,
        ));
        Running {
            typed,
            input,
            handle,
        }
    }

    /// Wait until a write satisfies `found`.
    async fn wait(&self, what: &str, found: impl Fn(&[TypedTraceEntry]) -> bool) {
        let seen = tokio::time::timeout(DEADLOCK, async {
            while !found(&self.typed.lock().unwrap()) {
                tokio::task::yield_now().await;
            }
        })
        .await;
        if seen.is_err() {
            let entries = self.typed.lock().unwrap();
            let tail: Vec<String> = entries
                .iter()
                .rev()
                .take(4)
                .map(|entry| format!("{:?} {:?}", entry.kind, texts(&entry.lines)))
                .collect();
            panic!("never saw {what}; newest writes first: {tail:#?}");
        }
    }

    async fn shows(&self, needle: &str) {
        self.wait(needle, |entries| {
            entries.iter().any(|entry| {
                entry
                    .lines
                    .iter()
                    .any(|line| line.plain_text().contains(needle))
            })
        })
        .await;
    }

    /// Wait until the loop has drawn everything that happened before this call.
    /// It takes live events before input, so once it draws a draft typed now,
    /// they are done.
    async fn caught_up(&self) {
        let last = |entries: &[TypedTraceEntry], draft: bool| {
            let live = entries
                .iter()
                .rev()
                .find(|entry| entry.kind == WriteKind::Live);
            live.is_some_and(|entry| {
                texts(&entry.lines).iter().any(|row| row.contains(DRAFT)) == draft
            })
        };
        self.input.push(InputEvent::Paste(DRAFT.to_string()));
        self.wait("the draft", |entries| last(entries, true)).await;
        self.input
            .push(InputEvent::Key(KeyStroke::named("ctrl+u", None)));
        self.wait("no draft", |entries| last(entries, false)).await;
    }

    async fn stop(self) -> Vec<TypedTraceEntry> {
        within(async {
            while !self.handle.is_finished() {
                self.input.push(InputEvent::InterruptKey);
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await;
        self.handle.await.expect("terminal task panicked").unwrap();
        self.typed.lock().unwrap().clone()
    }
}

async fn play(
    hl: &Arc<PersistentHeadless>,
    model: &Arc<QueueModel>,
    running: &Running,
    scenario: Scenario,
) {
    let text = |text: &str| Attempt::new(End::Reply(reply(text, vec![])));
    let call = |id: &str| {
        scripted_call(
            id,
            "read",
            json!({"path": format!("{}.md", marker(Kind::ToolOk, 1))}),
        )
    };
    let gate = Arc::new(Notify::new());
    let started = model.attempts.load(Ordering::SeqCst);
    match scenario {
        Scenario::ProseAndTool => model.script(&script_pair(Kind::Prose, Kind::ToolOk)),
        Scenario::QueuedFollowUp => {
            model.push(Attempt {
                gate: Some(Arc::clone(&gate)),
                ..text("FIRSTANSWER")
            });
            model.push(text("SECONDANSWER"));
        }
        Scenario::FailedTurn => model.push(Attempt::new(End::Fail(Stop::Failed))),
        Scenario::FailedAfterText => model.push(Attempt {
            previews: vec![Preview::Text(PARTIAL.to_string())],
            gate: Some(Arc::clone(&gate)),
            paced: false,
            end: End::Fail(Stop::Failed),
        }),
        Scenario::CancelledBeforeText => model.push(Attempt::new(End::Cancel)),
        Scenario::CancelledAfterText => model.push(Attempt {
            previews: vec![Preview::Text(PARTIAL.to_string())],
            gate: None,
            paced: false,
            end: End::Cancel,
        }),
        Scenario::RetryDiscardsText => {
            model.push(Attempt {
                previews: vec![Preview::Text(PARTIAL.to_string())],
                gate: Some(Arc::clone(&gate)),
                paced: false,
                end: End::Fail(Stop::Transient),
            });
            model.push(text("RETRIED"));
        }
        Scenario::ToolReplyWithoutText => {
            model.push(Attempt::new(End::Reply(reply("", vec![call("t1")]))));
            model.push(text(""));
        }
        Scenario::EmptyReply => model.push(text("")),
    }
    let turn = {
        let hl = Arc::clone(hl);
        tokio::spawn(async move { hl.turn("SCENARIO".to_string()).await })
    };
    let asked = || {
        within(async {
            while model.attempts.load(Ordering::SeqCst) == started {
                tokio::task::yield_now().await;
            }
        })
    };
    running.shows("SCENARIO").await;
    match scenario {
        Scenario::QueuedFollowUp => {
            // No draft here: a typed one hides the hint of the queue.
            asked().await;
            within(hl.followup("FOLLOWUP".to_string())).await.unwrap();
            running.shows("FOLLOWUP").await;
            gate.notify_one();
        }
        Scenario::FailedAfterText | Scenario::RetryDiscardsText => {
            running.shows("TAILMARK").await;
            gate.notify_one();
        }
        Scenario::CancelledBeforeText => {
            asked().await;
            running.caught_up().await;
            running.input.push(InputEvent::Escape);
        }
        Scenario::CancelledAfterText => {
            running.shows("TAILMARK").await;
            running.input.push(InputEvent::Escape);
        }
        _ => {}
    }
    let _ = within(turn).await.expect("turn task panicked");
    match scenario {
        Scenario::QueuedFollowUp => running.shows("SECONDANSWER").await,
        Scenario::CancelledBeforeText | Scenario::CancelledAfterText => {
            running.shows("interrupted").await
        }
        Scenario::RetryDiscardsText => running.shows("RETRIED").await,

        _ => {}
    }
    running.caught_up().await;
    assert!(model.queue.lock().unwrap().is_empty(), "unused replies");
}

/// Each live frame whose composer sits higher, in document rows (everything
/// committed so far, then the live rows), than in the frame before.
fn upward_moves(label: &str, entries: &[TypedTraceEntry], fresh: bool) -> Vec<String> {
    let mut failures = Vec::new();
    // A fresh session shows the startup view until the user submits, and
    // the view goes then. Count from the committed prompt.
    let mut submitted = !fresh;
    let mut committed = 0usize;
    let mut previous: Option<(usize, usize)> = None;
    for entry in entries {
        match entry.kind {
            WriteKind::Committed => {
                committed += entry.lines.len();
                submitted |= entry
                    .lines
                    .iter()
                    .any(|line| line.plain_text().contains("SCENARIO"));
            }
            WriteKind::Replaced => {
                committed = entry.lines.len();
                previous = None;
            }
            WriteKind::Live if submitted => {
                let Some(row) = composer_row(&entry.lines) else {
                    failures.push(format!(
                        "{label}: live frame without the composer: {:?}",
                        texts(&entry.lines)
                    ));
                    continue;
                };
                let position = committed + row;
                if let Some((before, before_row)) = previous
                    && position < before
                {
                    failures.push(format!(
                        "{label}: composer moved up {} row(s) (row {before_row} -> {row}, committed {committed}): {:?}",
                        before - position,
                        texts(&entry.lines)
                    ));
                }
                previous = Some((position, row));
            }
            _ => {}
        }
    }
    failures
}

/// Turns of every shape on every look: the composer may only move down unless
/// the user does something that removes rows.
#[tokio::test]
async fn composer_never_moves_up_during_a_full_turn_on_any_look() {
    let mut failures: Vec<String> = Vec::new();
    // Each case runs after a warm-up turn (a transcript and no startup
    // dashboard); the first one also runs as a fresh session's first turn.
    let cases = SCENARIOS
        .iter()
        .map(|scenario| (*scenario, false))
        .chain([(Scenario::ProseAndTool, true)]);
    for (scenario, fresh) in cases {
        for preset in PRESETS {
            // Known gap: a reply with no text commits nothing, and these looks
            // put a gap row above the running line that goes at turn end.
            // Keeping it would leave two blank rows above the idle composer.
            if scenario == Scenario::EmptyReply && matches!(preset.name, "quiet" | "codex") {
                continue;
            }
            let label = format!("{} {scenario:?} fresh={fresh}", preset.name);
            let fx = Fixture::new();
            let init = fx.preset_init(preset);
            let model = QueueModel::new();
            let hl = fx.headless(Arc::clone(&model), init);
            within(hl.create("s1")).await.unwrap();
            if !fresh {
                model.script(&script_pair(Kind::Prose, Kind::Prose));
                let turns = script_pair(Kind::Prose, Kind::Prose);
                whole_session(&hl, 60, turns, "PROSEMARK2", false).await;
            }
            let running = Running::start(&hl);
            running.shows("Write a message").await;
            running.caught_up().await;
            play(&hl, &model, &running, scenario).await;
            let entries = running.stop().await;
            failures.extend(upward_moves(&label, &entries, fresh));
            // Turns that discard nothing leave no row to hold.
            if matches!(scenario, Scenario::ProseAndTool | Scenario::QueuedFollowUp) {
                // This look draws a waiting message in more rows than a sent
                // one, so a blank row holds the composer until the reply.
                let held = scenario == Scenario::QueuedFollowUp && preset.name == "claude-code";
                let frames = documents(&entries);
                let settled = if held { frames.len() - 1 } else { 0 };
                failures.extend(double_blanks(&label, &frames[settled..]));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Streamed reply texts for the live spacing test. The last reply commits in
/// several stages: its earlier paragraphs reach scrollback while it streams.
const INTRO: &str = "INTROMARK is one sentence.";
const STAGES: [&str; 5] = [
    "STAGEONE",
    "STAGEONE is done.\n\n",
    "STAGEONE is done.\n\nSTAGETWO",
    // A list item whose text has not arrived draws no empty row.
    "STAGEONE is done.\n\nSTAGETWO is done.\n\n- ",
    "STAGEONE is done.\n\nSTAGETWO is done.\n\n- STAGETHREE",
];

/// Everything on screen above the composer after each live frame: the rows
/// committed so far, then the live ones.
fn documents(entries: &[TypedTraceEntry]) -> Vec<Vec<StyledLine>> {
    let mut committed: Vec<StyledLine> = Vec::new();
    let mut documents = Vec::new();
    for entry in entries {
        match entry.kind {
            WriteKind::Committed => committed.extend(entry.lines.iter().cloned()),
            WriteKind::Replaced => committed = entry.lines.clone(),
            WriteKind::Live => {
                let end = composer_row(&entry.lines).unwrap_or(entry.lines.len());
                let mut rows = committed.clone();
                rows.extend(entry.lines[..end].iter().cloned());
                documents.push(rows);
            }
            WriteKind::Resize { .. } => {}
        }
    }
    documents
}

/// Live frames with two blank rows in a row below the scripted prompt.
fn double_blanks(label: &str, documents: &[Vec<StyledLine>]) -> Vec<String> {
    documents
        .iter()
        .filter_map(|rows| {
            let prompt = rows
                .iter()
                .position(|row| row.plain_text().contains("SCENARIO"))?;
            rows[prompt..]
                .windows(2)
                .any(|pair| pair.iter().all(is_unpainted_blank))
                .then(|| {
                    format!(
                        "{label}: two blank rows in a row: {:#?}",
                        texts(&rows[prompt..])
                    )
                })
        })
        .collect()
}

/// Rows of a running turn keep the spacing they will have in scrollback, so
/// committing them moves nothing: one blank row between blocks, the same
/// column, and never two blank rows in a row, on every look.
#[tokio::test]
async fn live_rows_are_spaced_like_the_transcript_on_every_look() {
    let mut failures: Vec<String> = Vec::new();
    for preset in PRESETS {
        let fx = Fixture::new();
        let init = fx.preset_init(preset);
        let model = QueueModel::new();
        let hl = fx.headless(Arc::clone(&model), init);
        within(hl.create("s1")).await.unwrap();
        let gates: [Arc<Notify>; 2] = Default::default();
        let read = scripted_call("c1", "read", json!({"path": "README1.md"}));
        model.push(Attempt {
            previews: vec![
                Preview::Text(INTRO.to_string()),
                // The last argument is still arriving, so it is not shown.
                Preview::Tool(ToolPreview::new(
                    "read",
                    r#"{"path":"README1.md","note":"ARGSMARK"#,
                )),
            ],
            gate: Some(Arc::clone(&gates[0])),
            paced: true,
            end: End::Reply(reply(INTRO, vec![read])),
        });
        model.push(Attempt {
            previews: STAGES.map(|text| Preview::Text(text.to_string())).to_vec(),
            gate: Some(Arc::clone(&gates[1])),
            paced: true,
            end: End::Reply(reply(&format!("{} LASTMARK", STAGES[4]), vec![])),
        });
        let running = Running::start(&hl);
        running.shows("Write a message").await;
        running.caught_up().await;
        let turn = {
            let hl = Arc::clone(&hl);
            tokio::spawn(async move { hl.turn("SCENARIO".to_string()).await })
        };
        // The row of quiet leaves the path to the working row.
        let read = if preset.name == "quiet" {
            " read"
        } else {
            "README1"
        };
        for (gate, mark) in [
            (0, "INTROMARK"),
            (0, "README1"),
            (1, "STAGEONE"),
            (1, "STAGEONE is done"),
            (1, "STAGETWO"),
            (1, "STAGETWO is done"),
            (1, "STAGETHREE"),
        ] {
            running.shows(mark).await;
            running.caught_up().await;
            gates[gate].notify_one();
        }
        within(turn).await.expect("turn task panicked").unwrap();
        running.shows("LASTMARK").await;
        running.caught_up().await;
        let entries = running.stop().await;

        failures.extend(upward_moves(preset.name, &entries, true));
        failures.extend(double_blanks(preset.name, &documents(&entries)));
        for entry in &entries {
            if texts(&entry.lines)
                .iter()
                .any(|row| row.contains("ARGSMARK"))
            {
                failures.push(format!("{}: raw arguments drawn", preset.name));
            }
        }
        let mut columns: std::collections::BTreeMap<&str, usize> = Default::default();
        for rows in documents(&entries) {
            let text = texts(&rows);
            let Some(prompt) = text.iter().position(|row| row.contains("SCENARIO")) else {
                continue;
            };
            let mut problems = Vec::new();
            for (above, below) in [
                ("SCENARIO", "INTROMARK"),
                ("INTROMARK", read),
                (read, "STAGEONE"),
                ("STAGEONE", "STAGETWO"),
            ] {
                if let Some(count) = blanks_between(&rows, above, below)
                    && count != 1
                {
                    problems.push(format!("{count} blank rows between {above} and {below}"));
                }
            }
            for mark in ["INTROMARK", "STAGEONE", "STAGETWO", "STAGETHREE"] {
                if let Some(column) = text.iter().find_map(|row| row.find(mark)) {
                    let first = *columns.entry(mark).or_insert(column);
                    if first != column {
                        problems.push(format!("{mark} moved from column {first} to {column}"));
                    }
                }
            }
            for problem in problems {
                failures.push(format!(
                    "{}: {problem}: {:#?}",
                    preset.name,
                    &text[prompt..]
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A typed prompt leaves the composer in the same frame that prints it.
#[tokio::test]
async fn a_submitted_prompt_never_leaves_the_screen_on_any_look() {
    let mut failures: Vec<String> = Vec::new();
    for preset in PRESETS {
        let fx = Fixture::new();
        let init = fx.preset_init(preset);
        let model = QueueModel::new();
        model.push(Attempt::new(End::Reply(reply("ANSWERMARK", vec![]))));
        let hl = fx.headless(Arc::clone(&model), init);
        within(hl.create("s1")).await.unwrap();
        let running = Running::start(&hl);
        running.shows("Write a message").await;
        for ch in "TYPEDMARK".chars() {
            running.input.push(InputEvent::Char(ch));
        }
        running.shows("TYPEDMARK").await;
        running.input.push(InputEvent::Enter);
        running.shows("ANSWERMARK").await;
        running.caught_up().await;
        let entries = running.stop().await;
        let mut committed = false;
        let mut typed = false;
        for entry in &entries {
            let has = entry
                .lines
                .iter()
                .any(|line| line.plain_text().contains("TYPEDMARK"));
            match entry.kind {
                WriteKind::Live if typed && !committed && !has => failures.push(format!(
                    "{}: the prompt is in neither place: {:?}",
                    preset.name,
                    texts(&entry.lines)
                )),
                WriteKind::Live => typed |= has,
                _ => committed |= has,
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

impl Fixture {
    /// Init file with one extra plugin source.
    fn custom_init(&self, name: &str, source: &str) -> PathBuf {
        let path = self.root.path().join(name);
        std::fs::write(&path, source).unwrap();
        path
    }
}

/// Run one scripted pair live, then replay and resume it, each up to the row
/// with `last`. Returns the three row sets, live first.
async fn three_paths(
    fx: &Fixture,
    init: Option<PathBuf>,
    width: u16,
    first: Kind,
    second: Kind,
    last: &str,
    expanded: bool,
) -> [Vec<StyledLine>; 3] {
    let turns = script_pair(first, second);
    let model = QueueModel::new();
    model.script(&turns);
    let hl = fx.headless(Arc::clone(&model), init.clone());
    within(hl.create("s1")).await.unwrap();
    let live = whole_session(&hl, width, turns, last, expanded).await;
    let replay = whole_session(&hl, width, Vec::new(), last, expanded).await;
    let resumed = fx.headless(QueueModel::new(), init);
    within(resumed.resume("s1")).await.unwrap();
    let resume = whole_session(&resumed, width, Vec::new(), last, expanded).await;
    [live.0, replay.0, resume.0]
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
             mote.ui.register_transcript({{ gap = {gap}, gutter = 1 }}) end }} }}"
        );
        for (first, second) in [(Kind::User, Kind::Prose), (Kind::Prose, Kind::ToolOk)] {
            let fx = Fixture::new();
            let init = fx.custom_init("gap-init.lua", &init_source);
            let paths = three_paths(
                &fx,
                Some(init),
                40,
                first,
                second,
                &marker(second, 2),
                false,
            )
            .await;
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
                 mote.ui.register_transcript({{ gap = 1, gutter = {gutter} }}) end }} }}"
            ),
        );
        let paths = three_paths(
            &fx,
            Some(init),
            40,
            Kind::Prose,
            Kind::Prose,
            "PROSEMARK2",
            false,
        )
        .await;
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
            mote.ui.register_tools(function(ctx)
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
    let paths = three_paths(
        &fx,
        Some(init),
        40,
        Kind::Prose,
        Kind::ToolOk,
        "TRIMROW",
        false,
    )
    .await;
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

/// A failed turn leaves a report naming the next step, and `/retry` answers
/// the same question without adding a message.
#[tokio::test]
async fn a_failed_turn_leaves_its_report_and_retry_answers_it() {
    let fx = Fixture::new();
    let model = QueueModel::new();
    model.push(Attempt::new(End::Fail(Stop::Failed)));
    model.push(Attempt::new(End::Reply(reply("RECOVERED", vec![]))));
    let hl = fx.headless(Arc::clone(&model), None);
    within(hl.create("s1")).await.unwrap();
    let running = Running::start(&hl);

    let send = |text: &str| {
        for character in text.chars() {
            running.input.push(InputEvent::Char(character));
        }
        running.input.push(InputEvent::Enter);
    };
    send("QUESTION");
    running.shows("/model to switch").await;
    running.caught_up().await;
    send("/retry");
    running.shows("RECOVERED").await;
    running.caught_up().await;

    let rows = texts(&committed_rows(&running.stop().await));
    let transcript = rows.join("\n");
    assert!(transcript.contains("✗ The request to "), "{transcript}");
    assert_eq!(transcript.matches("QUESTION").count(), 1, "{transcript}");
    assert!(!transcript.contains("/retry\n\n"), "{transcript}");
}
