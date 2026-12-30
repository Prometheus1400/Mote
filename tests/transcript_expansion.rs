#![allow(dead_code)]
//! Expanded transcript replay (Ctrl+O, `/history`): budgets, notices and
//! page splits, checked offline against a scripted session port. The small
//! scripted port is copied from `reflow_source.rs`, which another change owns.

use std::sync::Arc;

use mote::contracts::{
    Call, ChildCallRecord, Entry, LiveEvent, Outcome, Pos, Preview, Record, Status,
};
use mote::extensions::assets::BundledSources;
use mote::extensions::host::Loaded;
use mote::terminal::frontend::core::{
    EXPANDED_ROW_BUDGET, EXPANDED_SOURCE_BYTE_BUDGET, HISTORY_ROW_CAP, HistoryDepth,
    TRANSCRIPT_ROW_BUDGET, TRANSCRIPT_SOURCE_BYTE_BUDGET, TerminalCore, TranscriptReplay,
};
use mote::terminal::frontend::styled::StyledLine;

use crate::replay;
use replay::{ReplayPort, assistant, snapshot, tool, user};

fn joined(rows: &[StyledLine]) -> String {
    rows.iter()
        .map(|row| row.plain_text())
        .collect::<Vec<_>>()
        .join("\n")
}

async fn replay_with(
    port: Arc<ReplayPort>,
    through: Pos,
    expanded: bool,
    history: Option<HistoryDepth>,
) -> TranscriptReplay {
    let mut core = TerminalCore::new(60, 24);
    let _ = core.on_attached_replaying(snapshot(through));
    if expanded {
        let _ = core.toggle_expanded();
    }
    if let Some(depth) = history {
        let _ = core.set_history_depth(depth);
    }
    core.prepare_replay(port, None)
        .await
        .expect("replay succeeds")
}

#[tokio::test(flavor = "current_thread")]
async fn expanded_replay_of_a_huge_message_stays_in_budget_and_announces_the_cut() {
    let body: String = (1..=50_000)
        .map(|line| format!("line {line}\n\n"))
        .collect();
    let records = vec![
        assistant(1, body, Vec::new()),
        user(2, "after the big reply"),
    ];
    let (port, _pages) = ReplayPort::new(records);
    let replay = replay_with(port, 2, true, None).await;
    let text = joined(&replay.rows);
    assert!(
        replay.rows.len() <= EXPANDED_ROW_BUDGET,
        "rows={}",
        replay.rows.len()
    );
    assert!(replay.stats.retained_source_bytes <= EXPANDED_SOURCE_BYTE_BUDGET);
    assert!(replay.stats.truncated);
    assert!(text.contains("older messages hidden"), "{text}");
    assert!(
        text.contains("after the big reply"),
        "newest record kept: {text}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn collapsed_replay_keeps_its_budget_and_the_same_notice() {
    let body: String = (1..=50_000)
        .map(|line| format!("line {line}\n\n"))
        .collect();
    let records = vec![
        assistant(1, body, Vec::new()),
        user(2, "after the big reply"),
    ];
    let (port, _pages) = ReplayPort::new(records);
    let replay = replay_with(port, 2, false, None).await;
    let text = joined(&replay.rows);
    assert!(
        replay.rows.len() <= TRANSCRIPT_ROW_BUDGET,
        "rows={}",
        replay.rows.len()
    );
    assert!(
        text.contains("older messages hidden · /history <n> or /history all"),
        "{text}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn history_n_shows_the_newest_n_records_in_the_current_mode() {
    let records: Vec<Record> = (1..=300)
        .map(|pos| user(pos, format!("msg {pos}")))
        .collect();
    let (port, _pages) = ReplayPort::new(records);
    let replay = replay_with(port, 300, false, Some(HistoryDepth::Records(5))).await;
    let text = joined(&replay.rows);
    assert!(text.contains("msg 300"), "{text}");
    assert!(text.contains("msg 296"), "{text}");
    assert!(!text.contains("msg 295"), "{text}");
    assert!(text.contains("older messages hidden"), "{text}");
}

#[tokio::test(flavor = "current_thread")]
async fn history_all_shows_every_record_beyond_the_old_caps() {
    let count = 13_000;
    let records: Vec<Record> = (1..=count as Pos)
        .map(|pos| user(pos, format!("m{pos}")))
        .collect();
    let (port, _pages) = ReplayPort::new(records);
    let replay = replay_with(port, count as Pos, false, Some(HistoryDepth::All)).await;
    let text = joined(&replay.rows);
    assert_eq!(replay.stats.retained_records, count);
    assert!(!replay.stats.truncated);
    assert!(
        replay.rows.len() > HISTORY_ROW_CAP,
        "rows={}",
        replay.rows.len()
    );
    assert!(
        text.lines().any(|line| line.trim() == "m1"),
        "oldest record missing"
    );
    assert!(
        !text.contains("older messages hidden"),
        "history all should not truncate: {text}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn toggling_twice_replays_the_collapsed_budget_again() {
    let lines = (TRANSCRIPT_ROW_BUDGET + EXPANDED_ROW_BUDGET) / 2;
    let body: String = (1..=lines).map(|line| format!("row {line}\n\n")).collect();
    let records = vec![assistant(1, body, Vec::new()), user(2, "tail")];
    let (port, _pages) = ReplayPort::new(records);
    let mut core = TerminalCore::new(60, 24);
    let _ = core.on_attached_replaying(snapshot(2));
    let _ = core.toggle_expanded();
    let expanded = core
        .prepare_replay(Arc::clone(&port), None)
        .await
        .expect("expanded");
    let _ = core.toggle_expanded();
    let collapsed = core.prepare_replay(port, None).await.expect("collapsed");
    assert!(expanded.rows.len() > collapsed.rows.len());
    assert!(collapsed.rows.len() <= TRANSCRIPT_ROW_BUDGET);
}

/// Timing of one Ctrl+O toggle: the key-to-finished-replay path without the
/// terminal write. Run with `--release --ignored --nocapture`.
#[tokio::test(flavor = "current_thread")]
#[ignore = "benchmark: run with --release --ignored --nocapture"]
async fn bench_toggle_to_finished_replay() {
    for records_count in [100usize, 1_000, 10_000] {
        let records: Vec<Record> = (1..=records_count as Pos)
            .map(|pos| {
                if pos % 2 == 0 {
                    user(
                        pos,
                        format!("question {pos} about the build and its output"),
                    )
                } else {
                    assistant(
                        pos,
                        format!("answer {pos}: here is the result of the check.\n\n- one\n- two"),
                        Vec::new(),
                    )
                }
            })
            .collect();
        let (port, _pages) = ReplayPort::new(records);
        let mut core = TerminalCore::new(100, 40);
        let _ = core.on_attached_replaying(snapshot(records_count as Pos));
        let mut times = Vec::new();
        for _ in 0..3 {
            let started = std::time::Instant::now();
            let _ = core.toggle_expanded();
            let replay = core
                .prepare_replay(Arc::clone(&port), None)
                .await
                .expect("replay");
            times.push(started.elapsed());
            assert!(!replay.rows.is_empty());
        }
        crate::measure::times(&format!("Ctrl+O with {records_count} records"), &times);
    }
}

fn shell_call(id: &str, command: &str) -> Call {
    Call {
        id: id.to_string(),
        name: "shell".to_string(),
        args: format!("{{\"command\":\"{command}\"}}"),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn toggling_twice_matches_a_fresh_collapsed_render_for_shell_output() {
    let output: String = (1..=60).map(|line| format!("out {line}\n")).collect();
    let records = vec![
        user(1, "run it"),
        assistant(2, "", vec![shell_call("c1", "seq 60")]),
        tool(3, "c1", Status::Succeeded, &output),
        user(4, "done"),
    ];
    let (port, _pages) = ReplayPort::new(records);
    let fresh = replay_with(Arc::clone(&port), 4, false, None).await;
    let mut core = TerminalCore::new(60, 24);
    let _ = core.on_attached_replaying(snapshot(4));
    let _ = core.toggle_expanded();
    let _ = core
        .prepare_replay(Arc::clone(&port), None)
        .await
        .expect("expanded");
    let _ = core.toggle_expanded();
    let _ = core
        .prepare_replay(Arc::clone(&port), None)
        .await
        .expect("collapsed");
    let _ = core.toggle_expanded();
    let _ = core.toggle_expanded();
    let twice = core
        .prepare_replay(port, None)
        .await
        .expect("collapsed again");
    assert_eq!(joined(&twice.rows), joined(&fresh.rows));
}

/// A tool outcome with two persisted child calls, as the replay sees them.
fn tool_with_children(pos: Pos) -> Record {
    let mut outcome = Outcome::new("c1", Status::Succeeded, "review complete");
    outcome.children = vec![
        ChildCallRecord::new("r1", "read", "c1", Status::Rejected),
        ChildCallRecord::new("r2", "edit", "c1", Status::Succeeded),
    ];
    Record {
        pos,
        entry: Entry::Tool(outcome),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn expanded_replay_renders_persisted_child_calls() {
    let (port, _pages) = ReplayPort::new(vec![tool_with_children(1)]);
    let replay = replay_with(port, 1, true, None).await;
    let rows: Vec<String> = replay.rows.iter().map(StyledLine::plain_text).collect();
    for expected in ["   × read  denied", "   • edit"] {
        assert!(
            rows.iter().any(|row| row == expected),
            "missing child row {expected:?}: {rows:?}"
        );
    }
}

const UI_OWNERS: [&str; 3] = [
    "bundled.theme.default-dark",
    "bundled.theme.default-light",
    "bundled.theme.terminal",
];

/// The bundled UI plus one extra owner script, loaded offline.
async fn lua_host(extra: &str) -> Arc<Loaded> {
    let mut specs = BundledSources::embedded_only().specs_for(&UI_OWNERS);
    specs.push(("detail.test".to_string(), extra.to_string()));
    Arc::new(
        mote::extensions::host::load_with_home(None, specs, None)
            .await
            .unwrap(),
    )
}

fn read_call(id: &str) -> Call {
    Call {
        id: id.to_string(),
        name: "read".to_string(),
        args: r#"{"path":"x.txt"}"#.to_string(),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn fifty_thousand_line_tool_result_through_a_lua_host_stays_in_budget() {
    let content: String = (1..=50_000).map(|line| format!("line {line}\n")).collect();
    let host = lua_host(
        r#"return { setup = function()
            mote.ui.register_tool_detail("read", function(ctx) return { ctx.result.content } end)
        end }"#,
    )
    .await;
    let records = vec![
        assistant(1, "", vec![read_call("c1")]),
        tool(2, "c1", Status::Succeeded, &content),
        user(3, "after the read"),
    ];
    let (port, _pages) = ReplayPort::new(records);
    let mut core = TerminalCore::new(60, 24);
    let _ = core.on_attached_replaying(snapshot(3));
    let _ = core.toggle_expanded();
    let replay = core
        .prepare_replay(port, Some(host))
        .await
        .expect("replay succeeds");
    let text = joined(&replay.rows);
    assert!(
        replay.rows.len() <= EXPANDED_ROW_BUDGET,
        "rows={}",
        replay.rows.len()
    );
    assert!(replay.stats.retained_source_bytes <= EXPANDED_SOURCE_BYTE_BUDGET);
    assert!(replay.stats.truncated, "a 50,000-line result must be cut");
    assert!(
        text.contains("after the read"),
        "newest record kept: {text}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn detail_hooks_run_in_record_order_while_expanded() {
    let host = lua_host(
        r#"return { setup = function()
            mote.ui.register_tool_detail("read", function(ctx) return { "HOOK:" .. ctx.result.content } end)
        end }"#,
    )
    .await;
    let records = vec![
        assistant(1, "", vec![read_call("c1")]),
        tool(2, "c1", Status::Succeeded, "first"),
        assistant(3, "", vec![read_call("c2")]),
        tool(4, "c2", Status::Succeeded, "second"),
        user(5, "done"),
    ];
    let (port, _pages) = ReplayPort::new(records);
    let mut core = TerminalCore::new(60, 30);
    let _ = core.on_attached_replaying(snapshot(5));
    let _ = core.toggle_expanded();
    let replay = core
        .prepare_replay(port, Some(host))
        .await
        .expect("replay succeeds");
    let text = joined(&replay.rows);
    let first = text.find("HOOK:first").unwrap_or_else(|| panic!("{text}"));
    let second = text.find("HOOK:second").unwrap_or_else(|| panic!("{text}"));
    assert!(first < second, "hooks ran out of record order: {text}");
}

#[test]
fn toggle_during_streaming_keeps_the_streamed_text_once() {
    let mut core = TerminalCore::new(60, 24);
    let _ = core.on_attached(snapshot(0));
    let _ = core.on_live(LiveEvent::Preview {
        turn: 1,
        step: 1,
        attempt: 1,
        preview: Preview::Text("streamed words".to_string()).into(),
    });
    let effects = core.toggle_expanded();
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, mote::terminal::frontend::core::Effect::ReplayView)),
        "toggle asks for a replay: {effects:?}"
    );
    let _ = core.on_live(LiveEvent::Accepted {
        turn: 1,
        record: assistant(1, "streamed words", Vec::new()),
    });
    let _ = core.on_live(LiveEvent::Completed {
        turn: 1,
        through: 1,
    });
    let mut committed = Vec::new();
    while let Some(rows) = core.take_styled_commit() {
        committed.extend(rows);
    }
    let live = joined(&core.live_frame_styled());
    let count = committed
        .iter()
        .filter(|row| row.plain_text().contains("streamed words"))
        .count();
    assert_eq!(count, 1, "streamed text committed once: {committed:?}");
    assert!(
        !live.contains("streamed words"),
        "live tail cleared: {live}"
    );
}

#[tokio::test]
async fn thinking_and_tool_expansion_are_independent_and_tool_only_steps_stay_in_order() {
    let host = lua_host(
        r#"return { setup = function()
        mote.ui.register_tool_group(function(ctx)
            local outputs = {}
            for _, call in ipairs(ctx.calls) do outputs[#outputs+1] = call.output end
            return { (ctx.expanded and 'detail:' or 'compact:') .. table.concat(outputs, ',') }
        end)
    end }"#,
    )
    .await;
    let reply = |pos, text, thinking: &str, calls| {
        let mut record = assistant(pos, text, calls);
        let Entry::Assistant(reply) = &mut record.entry else {
            unreachable!()
        };
        reply.thinking = thinking.into();
        record
    };
    let records = vec![
        user(1, "question"),
        reply(2, "", "first plan", vec![read_call("c1")]),
        tool(3, "c1", Status::Succeeded, "first"),
        reply(4, "", "second plan", vec![read_call("c2")]),
        tool(5, "c2", Status::Succeeded, "second"),
        reply(6, "the answer", "final plan", Vec::new()),
    ];
    let (port, _) = ReplayPort::new(records);
    for expanded in [false, true] {
        for thinking in [false, true] {
            let mut core = TerminalCore::new(80, 24);
            core.on_attached_replaying(snapshot(6));
            if expanded {
                core.toggle_expanded();
            }
            if thinking {
                core.toggle_thinking();
            }
            let replay = core
                .prepare_replay(port.clone(), Some(host.clone()))
                .await
                .unwrap();
            let text = joined(&replay.rows);
            let label = if expanded { "detail:" } else { "compact:" };
            if thinking {
                let ordered = [
                    "first plan".into(),
                    format!("{label}first"),
                    "second plan".into(),
                    format!("{label}second"),
                    "final plan".into(),
                    "the answer".into(),
                ];
                let positions: Vec<_> = ordered
                    .iter()
                    .map(|s| {
                        text.find(s)
                            .unwrap_or_else(|| panic!("missing {s}: {text}"))
                    })
                    .collect();
                assert!(positions.windows(2).all(|p| p[0] < p[1]), "{text}");
            } else {
                assert!(!text.contains("Thinking"), "{text}");
                assert!(!text.contains("plan"), "{text}");
                assert!(text.contains(&format!("{label}first,second")), "{text}");
            }
        }
    }
}

#[tokio::test]
async fn hidden_thinking_does_not_spend_the_history_source_budget() {
    let mut large = assistant(2, "newest answer", Vec::new());
    let Entry::Assistant(reply) = &mut large.entry else {
        unreachable!()
    };
    let thinking_line = "long thinking row\n";
    reply.thinking = thinking_line.repeat(TRANSCRIPT_SOURCE_BYTE_BUDGET / thinking_line.len() + 10);
    let (port, _) = ReplayPort::new(vec![user(1, "earlier prompt"), large]);
    let mut core = TerminalCore::new(80, 24);
    core.on_attached_replaying(snapshot(2));
    let hidden = core.prepare_replay(port.clone(), None).await.unwrap();
    assert!(!hidden.stats.truncated);
    assert_eq!(
        hidden.stats.retained_source_bytes,
        "earlier promptnewest answer".len()
    );
    core.toggle_thinking();
    let visible = core.prepare_replay(port, None).await.unwrap();
    assert!(visible.stats.truncated);
    assert!(visible.stats.retained_source_bytes <= TRANSCRIPT_SOURCE_BYTE_BUDGET);
    let text = joined(&visible.rows);
    assert!(
        text.contains("long thinking row") && text.contains("newest answer"),
        "{text}"
    );
}

fn extension(pos: Pos, owner: &str, kind: &str) -> Record {
    Record {
        pos,
        entry: Entry::Extension(mote::contracts::ExtensionEntry {
            owner: owner.to_string(),
            kind: kind.to_string(),
            payload: serde_json::json!({"policy": "hold"}),
        }),
    }
}

/// Rows a replay of `records` shows, collapsed.
async fn replayed_rows(records: Vec<Record>, through: Pos) -> Vec<String> {
    let (port, _pages) = ReplayPort::new(records);
    replay_with(port, through, false, None)
        .await
        .rows
        .iter()
        .map(StyledLine::plain_text)
        .collect()
}

/// Rows a live turn commits for `records`, in arrival order.
fn committed_rows(records: Vec<Record>) -> Vec<String> {
    let mut core = TerminalCore::new(60, 24);
    let _ = core.on_attached(snapshot(0));
    for record in records {
        let _ = core.on_live(LiveEvent::Accepted { turn: 1, record });
    }
    let mut rows = Vec::new();
    while let Some(lines) = core.take_styled_commit() {
        rows.extend(lines.iter().map(StyledLine::plain_text));
    }
    rows
}

#[tokio::test(flavor = "current_thread")]
async fn hidden_extension_records_leave_no_row_and_no_gap_live_and_replayed() {
    let plain = || {
        vec![
            assistant(1, "first reply", Vec::new()),
            assistant(2, "second reply", Vec::new()),
        ]
    };
    let with_hidden = || {
        vec![
            assistant(1, "first reply", Vec::new()),
            extension(2, "unknown.owner", "note"),
            extension(3, "fixture.memory", "policy"),
            assistant(4, "second reply", Vec::new()),
        ]
    };
    assert!(
        !committed_rows(plain()).is_empty(),
        "the comparison has rows"
    );
    assert_eq!(
        replayed_rows(with_hidden(), 4).await,
        replayed_rows(plain(), 2).await,
        "replayed spacing matches a transcript without the records"
    );
    assert_eq!(
        committed_rows(with_hidden()),
        committed_rows(plain()),
        "live spacing matches a transcript without the records"
    );
    let rows = replayed_rows(with_hidden(), 4).await;
    assert!(
        rows.iter()
            .all(|row| !row.contains("unknown.owner") && !row.contains("fixture.memory")),
        "no owner:kind rows: {rows:?}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn hidden_extension_record_does_not_split_a_tool_group() {
    let call = |id: &str| Call {
        id: id.to_string(),
        name: "read".to_string(),
        args: r#"{"path":"x.txt"}"#.to_string(),
    };
    let baseline = vec![
        assistant(1, "", vec![call("c1")]),
        tool(2, "c1", Status::Succeeded, "contents"),
    ];
    let split = vec![
        assistant(1, "", vec![call("c1")]),
        extension(2, "fixture.memory", "policy"),
        tool(3, "c1", Status::Succeeded, "contents"),
    ];
    assert_eq!(
        replayed_rows(split, 3).await,
        replayed_rows(baseline, 2).await,
        "the outcome still pairs with its call across the hidden record"
    );
}
