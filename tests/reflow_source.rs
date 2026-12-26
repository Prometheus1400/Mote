//! Phase 9B source-backed transcript replay checks (offline, scripted port).
//! Replay reads the same retained records through the bounded page API and
//! renders them with the current Markdown/tool presentation at the target
//! width. The fresh incremental core is the comparison oracle.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use mote::contracts::{
    Call, CallActivity, CallState, Entry, Fault, InvokeOutcome, LiveEvent, MAX_PAGE_ENTRIES,
    Outcome, Page, Phase, Pos, Preview, Record, Reply, ResultOf, SessionId, Snapshot, Status,
    TurnId,
};
use mote::extensions::assets::BundledSources;
use mote::extensions::host::{self, Loaded};
use mote::terminal::frontend::core::{
    TRANSCRIPT_ROW_BUDGET, TRANSCRIPT_SOURCE_BYTE_BUDGET, TerminalCore, TranscriptBoundary,
    TranscriptReplay,
};
use mote::terminal::frontend::session_port::SessionPort;
use mote::terminal::frontend::styled::StyledLine;
use mote::terminal::{Effect, PagePurpose};

const UI_OWNERS: [&str; 5] = [
    "bundled.status",
    "bundled.theme.default-dark",
    "bundled.theme.default-light",
    "bundled.theme.terminal",
    "bundled.preset.default",
];

fn bundled_ui() -> Vec<(String, String)> {
    BundledSources::embedded_only().specs_for(&UI_OWNERS)
}

fn counting_plugin(marker: &str) -> String {
    format!(
        r#"return {{ setup = function()
    local calls = 0
    mote.register_ui_tools(function(ctx)
        calls = calls + 1
        return {{ spans = {{
            {{ text = "MARKER:{marker}:" .. tostring(calls), token = "text.muted" }},
            {{ text = " " .. (ctx.name or ""), token = "tool.name" }},
        }} }}
    end)
end }}"#
    )
}

async fn load_counting_host() -> Arc<Loaded> {
    let mut specs = bundled_ui();
    specs.push((
        "test.reflow-counting".to_string(),
        counting_plugin("HOOK").to_string(),
    ));
    Arc::new(
        host::load_with_home(None, specs, None)
            .await
            .expect("counting replay host loads offline"),
    )
}

fn user(pos: Pos, text: impl Into<String>) -> Record {
    Record {
        pos,
        entry: Entry::User(text.into()),
    }
}

fn assistant(pos: Pos, text: impl Into<String>, calls: Vec<Call>) -> Record {
    Record {
        pos,
        entry: Entry::Assistant(Reply {
            effort: None,
            replay: None,
            usage: None,
            metadata: None,
            text: text.into(),
            calls,
        }),
    }
}

fn tool(pos: Pos, id: &str, status: Status, content: &str) -> Record {
    Record {
        pos,
        entry: Entry::Tool(Outcome {
            id: id.to_string(),
            status,
            content: content.to_string(),
            children: Vec::new(),
        }),
    }
}

fn snapshot(through: Pos) -> Snapshot {
    Snapshot {
        session: Some("replay-session".to_string()),
        turn: None,
        phase: Phase::Idle,
        step: 0,
        attempt: 0,
        through,
        confirmed_through: through,
        pending_input: Vec::new(),
        partial_reply: String::new(),
        provisional_tool: None,
        calls: Vec::new(),
        effort: Default::default(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PageMode {
    Normal,
    Empty,
    Gap,
    ShortPremature,
    ShortWithNext,
    InvalidNext,
    StepOne,
}

struct ReplayPort {
    records: Vec<Record>,
    mode: PageMode,
    pages: Arc<AtomicUsize>,
}

impl ReplayPort {
    fn new(records: Vec<Record>) -> (Arc<Self>, Arc<AtomicUsize>) {
        Self::with_mode(records, PageMode::Normal)
    }

    fn with_mode(records: Vec<Record>, mode: PageMode) -> (Arc<Self>, Arc<AtomicUsize>) {
        let pages = Arc::new(AtomicUsize::new(0));
        (
            Arc::new(Self {
                records,
                mode,
                pages: Arc::clone(&pages),
            }),
            pages,
        )
    }
}

impl SessionPort for ReplayPort {
    fn attach(&self) -> mote::contracts::Pending<'_, ResultOf<mote::terminal::Attached>> {
        panic!("replay source never reattaches")
    }

    fn page(
        &self,
        _session: Option<SessionId>,
        through: Pos,
        cursor: Pos,
        limit: usize,
    ) -> mote::contracts::Pending<'_, ResultOf<Page>> {
        self.pages.fetch_add(1, Ordering::SeqCst);
        let mode = self.mode;
        let limit = limit.min(MAX_PAGE_ENTRIES);
        let mut records: Vec<Record> = if through < cursor || limit == 0 {
            Vec::new()
        } else {
            self.records
                .iter()
                .filter(|record| record.pos >= cursor && record.pos <= through)
                .cloned()
                .collect()
        };
        if mode == PageMode::Empty {
            records.clear();
        }
        if mode == PageMode::Gap {
            records.retain(|record| record.pos != 2);
        }
        if mode == PageMode::StepOne || mode == PageMode::ShortWithNext {
            records.truncate(1);
        }
        if mode == PageMode::ShortPremature {
            records.truncate(1);
        } else {
            records.truncate(limit);
        }
        let next = match mode {
            PageMode::Empty | PageMode::ShortPremature => None,
            PageMode::ShortWithNext | PageMode::StepOne => records
                .last()
                .filter(|record| record.pos < through)
                .map(|record| record.pos + 1),
            PageMode::InvalidNext => records.last().map(|record| record.pos + 2),
            _ => records
                .last()
                .filter(|record| record.pos < through)
                .map(|record| record.pos + 1),
        };
        Box::pin(async move { Ok(Page { records, next }) })
    }

    fn invoke(
        &self,
        _name: &str,
        _arguments: Vec<String>,
    ) -> mote::contracts::Pending<'_, ResultOf<InvokeOutcome>> {
        panic!("replay must not invoke tools")
    }

    fn command_definitions(
        &self,
    ) -> mote::contracts::Pending<'_, ResultOf<Vec<mote::commands::CommandDefinition>>> {
        panic!("replay must not discover commands")
    }

    fn complete_argument(
        &self,
        _name: &str,
        _prefix: &str,
        _preceding: Vec<String>,
    ) -> mote::contracts::Pending<'_, ResultOf<Vec<String>>> {
        panic!("replay must not complete arguments")
    }

    fn ui_command(
        &self,
        _name: &str,
        _arguments: Vec<String>,
        _draft: String,
    ) -> mote::contracts::Pending<'_, ResultOf<Option<String>>> {
        panic!("replay must not run UI commands")
    }

    fn prompt(
        &self,
        _text: String,
    ) -> mote::contracts::Pending<'_, ResultOf<mote::contracts::ControlReply>> {
        panic!("replay must not submit prompts")
    }

    fn steer(
        &self,
        _turn: TurnId,
        _text: String,
    ) -> mote::contracts::Pending<'_, ResultOf<mote::contracts::ControlReply>> {
        panic!("replay must not steer")
    }

    fn followup(
        &self,
        _text: String,
    ) -> mote::contracts::Pending<'_, ResultOf<mote::contracts::ControlReply>> {
        panic!("replay must not queue follow-ups")
    }

    fn interrupt(
        &self,
        _turn: TurnId,
    ) -> mote::contracts::Pending<'_, ResultOf<mote::contracts::ControlReply>> {
        panic!("replay must not interrupt")
    }

    fn resume_followups(&self) -> mote::contracts::Pending<'_, ResultOf<()>> {
        panic!("replay must not resume follow-ups")
    }

    fn remove_followup(&self, _index: usize) -> mote::contracts::Pending<'_, ResultOf<String>> {
        panic!("replay must not mutate follow-ups")
    }
}

async fn fresh_rows(port: Arc<ReplayPort>, snap: Snapshot, width: u16) -> Vec<StyledLine> {
    let mut core = TerminalCore::new(width, 24);
    let mut effects: VecDeque<Effect> = core.on_attached(snap).into();
    let mut rows = Vec::new();
    while let Some(effect) = effects.pop_front() {
        if let Effect::Page(token) = effect {
            assert_eq!(token.purpose, PagePurpose::CatchUp);
            let page = port
                .page(
                    token.session.clone(),
                    token.through,
                    token.cursor,
                    MAX_PAGE_ENTRIES,
                )
                .await
                .expect("scripted page");
            effects.extend(core.on_page(token, Ok(page)));
        }
        while let Some(commit) = core.take_styled_commit() {
            rows.extend(commit);
        }
    }
    while let Some(commit) = core.take_styled_commit() {
        rows.extend(commit);
    }
    rows
}

async fn replay_rows(
    port: Arc<ReplayPort>,
    snap: Snapshot,
    width: u16,
    host: Option<Arc<Loaded>>,
) -> TranscriptReplay {
    let mut core = TerminalCore::new(width, 24);
    let _ = core.on_attached_replaying(snap);
    core.prepare_replay(port, host)
        .await
        .expect("replay succeeds")
}

fn text_rows(rows: &[StyledLine]) -> Vec<String> {
    rows.iter().map(StyledLine::plain_text).collect()
}

fn joined(rows: &[StyledLine]) -> String {
    text_rows(rows).join("\n")
}

fn scripted_history() -> Vec<Record> {
    vec![
        user(
            1,
            "请对比 CJK 与 emoji 🚀\tand a very long link https://example.test/a/very/long/path/that/wraps",
        ),
        assistant(
            2,
            "Intro paragraph with **bold** and `inline code`.\n\n```rust\nfn main() {\n    println!(\"hi\");\n}\n```\n\n| name | value |\n| --- | --- |\n| alpha | 1 |\n| beta | 2 |\n",
            Vec::new(),
        ),
        user(
            3,
            "Follow-up after the table\nwith an explicit newline and 中文继续换行测试",
        ),
        assistant(
            4,
            "Final differential:\n\n```diff\n- old line\n+ new line\n```",
            Vec::new(),
        ),
    ]
}

#[tokio::test]
async fn replay_matches_fresh_render_across_widths() {
    let records = scripted_history();
    for width in [24u16, 41, 80] {
        let (port, _) = ReplayPort::new(records.clone());
        let snap = snapshot(records.len() as Pos);
        let expected = fresh_rows(Arc::clone(&port), snap.clone(), width).await;
        let replay = replay_rows(Arc::clone(&port), snap.clone(), width, None).await;
        assert_eq!(
            text_rows(&replay.rows),
            text_rows(&expected),
            "replay differs from fresh incremental render at width {width}"
        );
        assert_eq!(replay.boundary.session, snap.session);
        assert_eq!(replay.boundary.through, records.len() as Pos);
        assert!(!replay.stats.truncated);
        assert!(replay.stats.pages_read <= 17);
    }
}

#[tokio::test]
async fn replay_renders_grouped_tools_through_current_hooks() {
    let calls = vec![
        Call {
            id: "read-1".to_string(),
            name: "read".to_string(),
            args: r#"{"path":"src/lib.rs"}"#.to_string(),
        },
        Call {
            id: "edit-1".to_string(),
            name: "edit".to_string(),
            args: r#"{"path":"src/lib.rs"}"#.to_string(),
        },
    ];
    let mut records = vec![
        user(1, "inspect and update"),
        assistant(2, "I will inspect first.", calls),
        tool(3, "read-1", Status::Succeeded, "fn old() {}\n"),
        tool(4, "edit-1", Status::Succeeded, "updated src/lib.rs"),
    ];
    // Enough tail records to force more than one page refill while the
    // retained tool header cache avoids invocations on every pass.
    for pos in 5..=90 {
        records.push(user(pos, format!("filler {pos}")));
    }
    let host = load_counting_host().await;
    let port_result = ReplayPort::new(records.clone());
    let (port, _) = port_result;
    let mut core = TerminalCore::new(32, 24);
    let _ = core.on_attached_replaying(snapshot(records.len() as Pos));
    let replay = core
        .prepare_replay(port, Some(host))
        .await
        .expect("host replay succeeds");
    let body = joined(&replay.rows);
    assert!(
        body.contains("MARKER:HOOK:"),
        "tool hook output missing: {body}"
    );
    assert!(body.contains("read"), "read call missing: {body}");
    assert!(body.contains("edit"), "edit call missing: {body}");
    assert!(
        body.find("read").unwrap() < body.find("edit").unwrap(),
        "grouped call order drifted: {body}"
    );
    assert!(
        body.contains("updated src/lib.rs"),
        "edit outcome missing: {body}"
    );
}

#[tokio::test]
async fn replay_is_bounded_by_rows_pages_and_keeps_history_notice() {
    let records: Vec<Record> = (1..=1300)
        .map(|pos| assistant(pos, format!("row {pos}"), Vec::new()))
        .collect();
    let (port, pages) = ReplayPort::new(records);
    let snap = snapshot(1300);
    let mut core = TerminalCore::new(60, 24);
    let _ = core.on_attached_replaying(snap);
    let replay = core
        .prepare_replay(port, None)
        .await
        .expect("bounded replay succeeds");
    let body = joined(&replay.rows);
    assert_eq!(replay.stats.pages_read, pages.load(Ordering::SeqCst));
    assert!(
        replay.stats.pages_read <= 17,
        "pages={}",
        replay.stats.pages_read
    );
    assert!(
        replay.rows.len() <= TRANSCRIPT_ROW_BUDGET,
        "rows={}",
        replay.rows.len()
    );
    assert!(replay.stats.truncated);
    assert!(body.contains("Earlier messages are available"), "{body}");
    assert!(
        body.contains("row 1300"),
        "newest record must be retained: {body}"
    );
    assert!(
        !body.contains("row 1\n"),
        "oldest record not expected in cap test: {body}"
    );
    assert!(replay.stats.retained_source_bytes <= TRANSCRIPT_SOURCE_BYTE_BUDGET);
}

#[tokio::test]
async fn exact_row_cap_omits_notice_and_one_over_adds_it() {
    let exact: Vec<Record> = (1..=1000)
        .map(|pos| assistant(pos, format!("line {pos}"), Vec::new()))
        .collect();
    let mut core = TerminalCore::new(80, 24);
    let _ = core.on_attached_replaying(snapshot(1000));
    let (port, _) = ReplayPort::new(exact);
    let replay = core.prepare_replay(port, None).await.expect("exact cap");
    assert_eq!(replay.rows.len(), TRANSCRIPT_ROW_BUDGET);
    assert!(!replay.stats.truncated);
    assert!(!joined(&replay.rows).contains("Earlier messages are available"));

    let over: Vec<Record> = (1..=1001)
        .map(|pos| assistant(pos, format!("line {pos}"), Vec::new()))
        .collect();
    let mut core = TerminalCore::new(80, 24);
    let _ = core.on_attached_replaying(snapshot(1001));
    let (port, _) = ReplayPort::new(over);
    let replay = core.prepare_replay(port, None).await.expect("over cap");
    assert!(replay.rows.len() <= TRANSCRIPT_ROW_BUDGET);
    assert!(replay.stats.truncated);
    let body = joined(&replay.rows);
    assert!(body.contains("Earlier messages are available"));
    assert!(body.contains("line 1001"));
}

#[tokio::test]
async fn oversized_source_keeps_newest_bounded_suffix() {
    let huge = format!("{}TAIL-MARKER-999", "新".repeat(100_000));
    let records = vec![user(1, huge)];
    let (port, _) = ReplayPort::new(records);
    let mut core = TerminalCore::new(40, 24);
    let _ = core.on_attached_replaying(snapshot(1));
    let replay = core
        .prepare_replay(port, None)
        .await
        .expect("oversized source");
    assert!(replay.stats.truncated);
    assert!(replay.stats.retained_source_bytes <= TRANSCRIPT_SOURCE_BYTE_BUDGET);
    assert!(
        replay.stats.peak_retained_bytes <= TRANSCRIPT_SOURCE_BYTE_BUDGET + 64 * 1024,
        "peak={}",
        replay.stats.peak_retained_bytes
    );
    assert!(replay.rows.len() <= TRANSCRIPT_ROW_BUDGET);
    let body = joined(&replay.rows);
    let unwrapped: String = body.chars().filter(|c| !c.is_whitespace()).collect();
    assert!(
        unwrapped.contains("TAIL-MARKER-999"),
        "newest suffix missing; rows={} body_len={}",
        replay.rows.len(),
        body.len()
    );
    assert!(body.contains("Earlier messages are available"));
}

#[tokio::test]
async fn page_failures_are_reported_and_never_silently_drop_records() {
    let records: Vec<Record> = (1..=5)
        .map(|pos| assistant(pos, format!("rec {pos}"), Vec::new()))
        .collect();
    for mode in [
        PageMode::Empty,
        PageMode::Gap,
        PageMode::ShortPremature,
        PageMode::InvalidNext,
    ] {
        let (port, _) = ReplayPort::with_mode(records.clone(), mode);
        let mut core = TerminalCore::new(50, 24);
        let before = core.transcript_boundary();
        let _ = core.on_attached_replaying(snapshot(5));
        let after_attach = core.transcript_boundary();
        assert_ne!(before, after_attach);
        let err = core
            .prepare_replay(port, None)
            .await
            .expect_err("malformed page protocol must fail");
        assert!(matches!(err, Fault::Read(_)), "{mode:?} gave {err:?}");
    }

    let (port, pages) = ReplayPort::with_mode(records.clone(), PageMode::ShortWithNext);
    let mut core = TerminalCore::new(50, 24);
    let _ = core.on_attached_replaying(snapshot(5));
    let replay = core
        .prepare_replay(port, None)
        .await
        .expect("short pages with valid next within budget are accepted");
    assert_eq!(replay.stats.pages_read, 5);
    assert_eq!(pages.load(Ordering::SeqCst), 5);
    let body = joined(&replay.rows);
    for pos in 1..=5 {
        assert!(
            body.contains(&format!("rec {pos}")),
            "missing rec {pos}: {body}"
        );
    }
}

#[tokio::test]
async fn page_cap_exhaustion_retains_bounded_tail_with_notice() {
    let records: Vec<Record> = (1..=40)
        .map(|pos| assistant(pos, format!("step {pos}"), Vec::new()))
        .collect();
    let (port, pages) = ReplayPort::with_mode(records, PageMode::StepOne);
    let mut core = TerminalCore::new(60, 24);
    let _ = core.on_attached_replaying(snapshot(40));
    let replay = core
        .prepare_replay(port, None)
        .await
        .expect("page exhaustion truncates instead of failing the display");
    assert!(replay.stats.pages_read <= 17);
    assert!(pages.load(Ordering::SeqCst) <= 17);
    assert!(replay.stats.truncated);
    let body = joined(&replay.rows);
    assert!(body.contains("Earlier messages are available"));
    assert!(body.contains("step 40"), "newest record missing: {body}");
    assert!(replay.rows.len() <= TRANSCRIPT_ROW_BUDGET);
}

#[tokio::test]
async fn replay_stats_report_small_and_long_histories() {
    for count in [10usize, 10_000usize] {
        let records: Vec<Record> = (1..=count as Pos)
            .map(|pos| assistant(pos, format!("stat {pos}"), Vec::new()))
            .collect();
        let (port, pages) = ReplayPort::new(records);
        let mut core = TerminalCore::new(80, 24);
        let _ = core.on_attached_replaying(snapshot(count as Pos));
        let replay = core
            .prepare_replay(port, None)
            .await
            .expect("stats replay succeeds");
        let stats = &replay.stats;
        eprintln!("replay stats count={count} {stats:?}");
        assert_eq!(stats.pages_read, pages.load(Ordering::SeqCst));
        assert!(stats.pages_read <= 17, "count={count} stats={stats:?}");
        assert!(stats.records_read <= 17 * MAX_PAGE_ENTRIES);
        assert!(stats.retained_records <= 17 * MAX_PAGE_ENTRIES);
        assert!(replay.rows.len() <= TRANSCRIPT_ROW_BUDGET);
        assert!(stats.rendered_rows == replay.rows.len());
        assert!(stats.peak_retained_bytes >= stats.retained_source_bytes);
        assert!(stats.retained_source_bytes <= TRANSCRIPT_SOURCE_BYTE_BUDGET);
        assert!(stats.elapsed_nanos > 0, "replay timing missing: {stats:?}");
        if count == 10 {
            assert_eq!(stats.pages_read, 1);
            assert_eq!(replay.rows.len(), 10);
            assert!(!stats.truncated);
        } else {
            assert_eq!(replay.rows.len(), TRANSCRIPT_ROW_BUDGET);
            assert!(stats.truncated);
        }
    }
}

#[tokio::test]
async fn stale_held_and_switched_session_replay_does_not_apply() {
    let (port, _) = ReplayPort::new(vec![user(1, "old session")]);
    let mut core = TerminalCore::new(60, 24);
    let _ = core.on_attached(snapshot(1));
    let stale = core
        .prepare_replay(Arc::clone(&port), None)
        .await
        .expect("initial replay");
    let mut switched = TranscriptBoundary::clone(&stale.boundary);
    switched.session = Some("another-session".to_string());
    let effects = core.adopt_replayed_transcript(&switched);
    assert!(matches!(effects.as_slice(), [Effect::Live(_)]));
    let boundary = core.transcript_boundary();
    assert_ne!(boundary.session, Some("another-session".to_string()));
    assert!(
        !core.paging_done(),
        "stale adopt must not finish current paging"
    );
}

#[tokio::test]
async fn retry_stream_and_notice_are_retained_once_after_replay() {
    let records = vec![user(1, "accepted question")];
    let (port, _) = ReplayPort::new(records.clone());
    let mut core = TerminalCore::new(64, 24);
    let _ = core.on_attached_replaying(snapshot(1));
    let initial = core
        .prepare_replay(Arc::clone(&port), None)
        .await
        .expect("initial replay");
    let _ = core.adopt_replayed_transcript(&initial.boundary);
    let _ = core.on_live(LiveEvent::Preview {
        turn: 7,
        step: 1,
        attempt: 1,
        preview: Preview::Text("abandoned prefix\n\nscratch tail".to_string()),
    });
    let _ = core.take_styled_commit();
    let _ = core.on_live(LiveEvent::Retrying {
        turn: 7,
        step: 1,
        attempt: 2,
    });
    let _ = core.take_styled_commit();
    let replay = core
        .prepare_replay(Arc::clone(&port), None)
        .await
        .expect("retry replay");
    let body = joined(&replay.rows);
    assert_eq!(body.matches("accepted question").count(), 1, "{body}");
    assert_eq!(body.matches("abandoned prefix").count(), 1, "{body}");
    assert_eq!(
        body.matches("attempt 1 discarded below this line").count(),
        1,
        "{body}"
    );
    assert!(
        body.contains("scratch tail"),
        "interrupted transient source missing"
    );
    let _ = core.adopt_replayed_transcript(&replay.boundary);
    let effects = core.on_live(LiveEvent::Accepted {
        turn: 7,
        record: user(2, "next accepted once"),
    });
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, Effect::Commit(_)))
    );
    let committed = text_rows(&core.take_styled_commit().expect("live commit")).join("\n");
    assert_eq!(
        committed.matches("next accepted once").count(),
        1,
        "{committed}"
    );
    assert!(!committed.contains("abandoned prefix"), "{committed}");
}

#[tokio::test]
async fn interrupted_preview_source_is_not_double_rendered() {
    let records = vec![assistant(1, "already accepted", Vec::new())];
    let (port, _) = ReplayPort::new(records);
    let mut core = TerminalCore::new(64, 24);
    let _ = core.on_attached_replaying(snapshot(1));
    let initial = core
        .prepare_replay(Arc::clone(&port), None)
        .await
        .expect("initial replay");
    let _ = core.adopt_replayed_transcript(&initial.boundary);
    let _ = core.on_live(LiveEvent::Preview {
        turn: 4,
        step: 1,
        attempt: 1,
        preview: Preview::Text("interrupted block\n\npartial".to_string()),
    });
    let _ = core.take_styled_commit();
    let _ = core.on_live(LiveEvent::Interrupted {
        turn: 4,
        through: 1,
    });
    let replay = core
        .prepare_replay(Arc::clone(&port), None)
        .await
        .expect("interrupted replay");
    let body = joined(&replay.rows);
    assert_eq!(body.matches("already accepted").count(), 1, "{body}");
    assert_eq!(body.matches("interrupted block").count(), 1, "{body}");
    assert_eq!(body.matches("[interrupted]").count(), 1, "{body}");
    assert_eq!(body.matches("interrupted block").count(), 1, "{body}");
    assert!(body.contains("partial"), "transient tail missing: {body}");
}

#[tokio::test]
async fn repeated_retries_bound_notices_and_stream_bytes() {
    let (port, _) = ReplayPort::new(Vec::new());
    let mut core = TerminalCore::new(72, 24);
    let _ = core.on_attached_replaying(snapshot(0));
    for attempt in 1..=700u64 {
        let _ = core.on_live(LiveEvent::Preview {
            turn: 9,
            step: 1,
            attempt,
            preview: Preview::Text(format!("attempt block {attempt}\n\nstill streaming")),
        });
        let _ = core.take_styled_commit();
        let _ = core.on_live(LiveEvent::Retrying {
            turn: 9,
            step: 1,
            attempt: attempt + 1,
        });
    }
    let replay = core
        .prepare_replay(port, None)
        .await
        .expect("retry storm replay bounded");
    assert!(replay.stats.truncated);
    assert!(replay.rows.len() <= TRANSCRIPT_ROW_BUDGET);
    assert!(
        replay.stats.retained_source_bytes <= TRANSCRIPT_SOURCE_BYTE_BUDGET + 32 * 1024,
        "stats={:?}",
        replay.stats
    );
    let body = joined(&replay.rows);
    assert!(body.contains("Earlier messages are available"));
    assert!(body.matches("discarded below").count() <= TRANSCRIPT_ROW_BUDGET);
    assert!(
        body.contains("000") || body.contains("attempt block"),
        "{body}"
    );
}

#[tokio::test]
async fn historical_resolved_call_with_reused_id_is_not_suppressed() {
    let call = |id: &str, args: &str| Call {
        id: id.to_string(),
        name: "read".to_string(),
        args: args.to_string(),
    };
    let records = vec![
        assistant(
            1,
            "historical step",
            vec![call("dup", r#"{"path":"old.rs"}"#)],
        ),
        tool(2, "dup", Status::Succeeded, "old.rs resolved output"),
        user(3, "second turn"),
        assistant(4, "live step", vec![call("dup", r#"{"path":"new.rs"}"#)]),
    ];
    let (port, _) = ReplayPort::new(records);
    let mut snap = snapshot(4);
    snap.turn = Some(2);
    snap.phase = Phase::Running;
    snap.calls = vec![CallActivity {
        id: "dup".to_string(),
        name: "read".to_string(),
        parent: None,
        state: CallState::Accepted,
        preview: None,
        outcome: None,
    }];

    let mut core = TerminalCore::new(72, 24);
    let _ = core.on_attached_replaying(snap);
    let replay = core
        .prepare_replay(port, None)
        .await
        .expect("reused id replay");
    let body = joined(&replay.rows);
    assert!(body.contains("historical step"), "{body}");
    assert!(body.contains("old.rs resolved output"), "{body}");
    assert!(body.contains("live step"), "{body}");
    assert!(
        !body.contains("new.rs"),
        "only trailing unresolved duplicate call must be suppressed: {body}"
    );
}

#[tokio::test]
async fn open_call_ids_do_not_remove_resolved_history() {
    // Calls that are still open in the snapshot suppress only their trailing
    // unresolved occurrence, retaining earlier resolved turns with the same id.
    let records = vec![
        assistant(
            1,
            "",
            vec![Call {
                id: "same".to_string(),
                name: "read".to_string(),
                args: "old".to_string(),
            }],
        ),
        tool(2, "same", Status::Succeeded, "resolved historical"),
        assistant(
            3,
            "",
            vec![Call {
                id: "same".to_string(),
                name: "read".to_string(),
                args: "unfinished".to_string(),
            }],
        ),
    ];
    let (port, _) = ReplayPort::new(records);
    let mut snap = snapshot(3);
    snap.turn = Some(3);
    snap.phase = Phase::Running;
    snap.calls = vec![CallActivity {
        id: "same".to_string(),
        name: "read".to_string(),
        parent: None,
        state: CallState::Accepted,
        preview: None,
        outcome: None,
    }];
    let _ = snap;
    let mut core = TerminalCore::new(64, 24);
    let _ = core.on_attached_replaying(snap);
    let replay = core
        .prepare_replay(port, None)
        .await
        .expect("open call replay");
    let body = joined(&replay.rows);
    assert!(body.contains("resolved historical"), "{body}");
    assert!(
        !body.contains("unfinished"),
        "live unresolved call suppressed: {body}"
    );
}

#[allow(dead_code)]
fn _assert_contract(
    core: &TerminalCore,
    port: Arc<ReplayPort>,
) -> impl std::future::Future<Output = ResultOf<TranscriptReplay>> + Send + 'static {
    core.prepare_replay(port, None)
}
