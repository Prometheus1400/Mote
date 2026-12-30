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
    assert!(visible.stats.retained_source_bytes > hidden.stats.retained_source_bytes);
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

fn saved_notice(pos: Pos, text: &str, above_group: bool) -> Record {
    Record {
        pos,
        entry: Entry::Extension(mote::contracts::ExtensionEntry {
            owner: mote::contracts::NOTICE_OWNER.to_string(),
            kind: mote::contracts::NOTICE_KIND.to_string(),
            payload: serde_json::json!({
                "text": text, "level": "info", "owner": "fixture", "above_group": above_group,
            }),
        }),
    }
}

fn compact_group_plugin() -> &'static str {
    r#"return { setup = function()
        mote.ui.register_tool_group(function(ctx)
            local rows = {}
            for _, call in ipairs(ctx.calls) do
                rows[#rows+1] = "MARK:" .. call.argument
            end
            return rows
        end)
    end }"#
}

fn read_group_records(
    groups: usize,
    calls_per_group: usize,
    output_bytes: usize,
) -> (Vec<Record>, usize) {
    let mut records = Vec::new();
    let mut pos: Pos = 0;
    for group in 0..groups {
        pos += 1;
        records.push(user(pos, format!("prompt {group}")));
        let calls: Vec<Call> = (0..calls_per_group)
            .map(|index| Call {
                id: format!("call-{group}-{index}"),
                name: "read".to_string(),
                args: format!(r#"{{"path":"path-{group}-{index}"}}"#),
            })
            .collect();
        let call_ids: Vec<String> = calls.iter().map(|call| call.id.clone()).collect();
        pos += 1;
        records.push(assistant(pos, "", calls));
        for (index, id) in call_ids.iter().enumerate() {
            pos += 1;
            let filler = format!("raw-output-{group}-{index}:");
            let repeat = (output_bytes.saturating_sub(filler.len())) / 4;
            let mut content = filler;
            content.push_str(&"x".repeat(repeat * 4));
            records.push(tool(pos, id, Status::Succeeded, &content));
        }
    }
    (records, pos as usize)
}

#[tokio::test(flavor = "current_thread")]
async fn collapsed_large_hidden_outputs_keep_rows_and_release_raw_batches() {
    let (records, count) = read_group_records(40, 25, 32 * 1024);
    let host = lua_host(compact_group_plugin()).await;
    let (all_port, _) = ReplayPort::new(records.clone());
    let (port, _) = ReplayPort::new(records);
    let mut core = TerminalCore::new(60, 24);
    core.on_attached_replaying(snapshot(count as Pos));
    let replay = core
        .prepare_replay(port, Some(host.clone()))
        .await
        .expect("collapsed replay");
    let body = joined(&replay.rows);
    assert!(!replay.stats.truncated, "stats={:?}", replay.stats);
    assert!(replay.rows.len() < TRANSCRIPT_ROW_BUDGET);
    assert_eq!(body.matches("MARK:").count(), 1_000, "every read kept");
    assert!(!body.contains("raw-output-"), "raw outcomes stay hidden");
    assert!(body.contains("path-0-0") && body.contains("path-39-24"));
    assert!(replay.stats.retained_source_bytes > 30 * 1024 * 1024);
    assert!(
        replay.stats.peak_retained_bytes < 8 * 1024 * 1024
            && replay.stats.peak_retained_bytes * 4 < replay.stats.retained_source_bytes,
        "peak raw working set should stay bounded while releasing raw batches: {:#?}",
        replay.stats
    );

    let mut all_core = TerminalCore::new(60, 24);
    all_core.on_attached_replaying(snapshot(count as Pos));
    all_core.set_history_depth(HistoryDepth::All);
    let all = all_core
        .prepare_replay(all_port, Some(host))
        .await
        .expect("unlimited replay");
    assert_eq!(joined(&all.rows), body);
}

#[tokio::test(flavor = "current_thread")]
async fn collapsed_large_hidden_outputs_stop_at_row_budget_without_loading_all() {
    let (records, count) = read_group_records(240, 25, 16 * 1024);
    let total_records = records.len();
    let host = lua_host(compact_group_plugin()).await;
    let (port, pages) = ReplayPort::new(records);
    let mut core = TerminalCore::new(60, 24);
    core.on_attached_replaying(snapshot(count as Pos));
    let replay = core
        .prepare_replay(port, Some(host))
        .await
        .expect("bounded replay");
    let body = joined(&replay.rows);
    assert!(replay.stats.truncated, "stats={:?}", replay.stats);
    assert_eq!(replay.rows.len(), TRANSCRIPT_ROW_BUDGET);
    assert!(body.contains("older messages hidden"));
    assert!(body.contains("path-239-24"), "newest call kept");
    assert!(
        !body.contains("path-0-0"),
        "oldest call dropped by row budget"
    );
    assert!(replay.stats.records_read < total_records);
    assert_eq!(
        replay.stats.pages_read,
        pages.load(std::sync::atomic::Ordering::SeqCst)
    );
    assert!(
        replay.stats.peak_retained_bytes < 8 * 1024 * 1024,
        "peak={} should stay far below the raw tail size",
        replay.stats.peak_retained_bytes
    );
}

#[tokio::test(flavor = "current_thread")]
async fn tool_group_spanning_multiple_pages_draws_once_with_custom_look() {
    // 600 consecutive assistant(one read) + outcome pairs form ONE tool group
    // with no User boundary between them (1,202 records across 19 pages).
    let count = 600usize;
    fn push_at(records: &mut Vec<Record>, pos: &mut Pos, entry: Entry) {
        *pos += 1;
        records.push(Record { pos: *pos, entry });
    }
    let mut records = Vec::new();
    let mut pos: Pos = 0;
    push_at(
        &mut records,
        &mut pos,
        Entry::User("group start".to_string()),
    );
    for index in 0..count {
        let call = Call {
            id: format!("c{index}"),
            name: "read".to_string(),
            args: format!(r#"{{"path":"f{index:04}"}}"#),
        };
        push_at(
            &mut records,
            &mut pos,
            Entry::Assistant(mote::contracts::Reply {
                thinking: String::new(),
                sources: Vec::new(),
                effort: None,
                replay: None,
                usage: None,
                metadata: None,
                text: String::new(),
                calls: vec![call],
            }),
        );
        push_at(
            &mut records,
            &mut pos,
            Entry::Tool(mote::contracts::Outcome::new(
                format!("c{index}"),
                Status::Succeeded,
                format!("out-{index}"),
            )),
        );
    }
    push_at(&mut records, &mut pos, Entry::User("group end".to_string()));
    let last = pos;
    let host = lua_host(
        r#"return { setup = function()
            mote.ui.register_tool_group(function(ctx)
                local paths = {}
                for _, call in ipairs(ctx.calls) do paths[#paths+1] = call.argument end
                return { "ONEGROUP(" .. #ctx.calls .. "):" .. table.concat(paths, ",") }
            end)
        end }"#,
    )
    .await;
    let (port, _) = ReplayPort::new(records);
    let mut core = TerminalCore::new(10_000, 24);
    core.on_attached_replaying(snapshot(last));
    let replay = core
        .prepare_replay(port, Some(host))
        .await
        .expect("cross-page group replay");
    let body = joined(&replay.rows);
    assert_eq!(
        body.matches("ONEGROUP(").count(),
        1,
        "the 600-call group must reach the custom look once: {body}"
    );
    let expected_paths: Vec<String> = (0..count).map(|i| format!("f{i:04}")).collect();
    assert!(
        body.contains(&format!("ONEGROUP({count}):{}", expected_paths.join(","))),
        "all 600 calls and outcomes stay in one group: {body}"
    );
    assert!(
        !body.contains("orphan") && !replay.stats.truncated,
        "{body}"
    );
    let start = body.find("group start").unwrap();
    let group = body.find("ONEGROUP(").unwrap();
    let end = body.find("group end").unwrap();
    assert!(start < group && group < end);
    assert!(replay.stats.peak_open_segment_bytes > 0);
}

#[tokio::test(flavor = "current_thread")]
async fn raw_working_set_stays_bounded_between_closed_groups_without_users() {
    // 120 groups of 8 pairs separated by text-only assistant boundaries (no
    // Users), each outcome 64 KiB: ~60 MiB of raw outcomes in total.
    let compact = r#"return { setup = function()
        mote.ui.register_tool_group(function(ctx)
            return { "GRP(" .. #ctx.calls .. ")" }
        end)
    end }"#;
    let host = lua_host(compact).await;
    let mut records = Vec::new();
    let mut pos: Pos = 0;
    for group in 0..120 {
        for call_index in 0..8 {
            let id = format!("g{group}-c{call_index}");
            pos += 1;
            records.push(assistant(
                pos,
                "",
                vec![Call {
                    id: id.clone(),
                    name: "read".to_string(),
                    args: format!(r#"{{"path":"{id}"}}"#),
                }],
            ));
            pos += 1;
            let content = format!("group-{group}-out-{call_index}:") + &"q".repeat(64 * 1024);
            records.push(tool(pos, &id, Status::Succeeded, &content));
        }
        pos += 1;
        records.push(assistant(
            pos,
            format!("boundary prose {group}"),
            Vec::new(),
        ));
    }
    let last = pos;
    let total_source_bytes: usize = records
        .iter()
        .map(|record| match &record.entry {
            Entry::Tool(outcome) => outcome.content.len(),
            _ => 0,
        })
        .sum();
    let (port, _) = ReplayPort::new(records);
    let mut core = TerminalCore::new(80, 24);
    core.on_attached_replaying(snapshot(last));
    let replay = core
        .prepare_replay(port, Some(host))
        .await
        .expect("closed groups replay");
    let body = joined(&replay.rows);
    assert_eq!(
        body.matches("GRP(").count(),
        120,
        "120 intact groups: {body}"
    );
    assert_eq!(body.matches("GRP(8)").count(), 120);
    assert!(!replay.stats.truncated, "stats={:?}", replay.stats);
    assert!(replay.stats.retained_source_bytes > total_source_bytes);
    assert!(
        replay.stats.peak_open_segment_bytes < 16 * 1024 * 1024
            && replay.stats.peak_retained_bytes < 16 * 1024 * 1024,
        "closed groups must release raw between group boundaries: {:#?}",
        replay.stats
    );
}

#[tokio::test(flavor = "current_thread")]
async fn raw_working_set_stays_bounded_when_boundary_prose_carries_next_calls() {
    // Audit variant: boundary prose sits on each group's first call-bearing
    // assistant rather than a separate prose-only record. Each prose+calls
    // assistant flushes the previous group and starts the next one.
    let compact = r#"return { setup = function()
        mote.ui.register_tool_group(function(ctx)
            return { "GRP(" .. #ctx.calls .. ")" }
        end)
    end }"#;
    let host = lua_host(compact).await;
    let mut records = Vec::new();
    let mut pos: Pos = 0;
    for group in 0..120 {
        for call_index in 0..8 {
            let id = format!("g{group}-c{call_index}");
            pos += 1;
            let text = if call_index == 0 {
                format!("boundary prose {group}")
            } else {
                String::new()
            };
            records.push(assistant(
                pos,
                text,
                vec![Call {
                    id: id.clone(),
                    name: "read".to_string(),
                    args: format!(r#"{{"path":"{id}"}}"#),
                }],
            ));
            pos += 1;
            let content = format!("group-{group}-out-{call_index}:") + &"q".repeat(64 * 1024);
            records.push(tool(pos, &id, Status::Succeeded, &content));
        }
    }
    let last = pos;
    let total_source_bytes: usize = records
        .iter()
        .map(|record| match &record.entry {
            Entry::Tool(outcome) => outcome.content.len(),
            _ => 0,
        })
        .sum();
    let (port, _) = ReplayPort::new(records);
    let mut core = TerminalCore::new(80, 24);
    core.on_attached_replaying(snapshot(last));
    let replay = core
        .prepare_replay(port, Some(host))
        .await
        .expect("mixed boundary groups replay");
    let body = joined(&replay.rows);
    assert_eq!(body.matches("GRP(").count(), 120, "120 intact groups");
    assert_eq!(body.matches("GRP(8)").count(), 120);
    assert!(!replay.stats.truncated, "stats={:?}", replay.stats);
    assert!(replay.stats.retained_source_bytes > total_source_bytes);
    assert!(
        replay.stats.peak_open_segment_bytes < 16 * 1024 * 1024
            && replay.stats.peak_retained_bytes < 16 * 1024 * 1024,
        "closed groups must release raw before prose+calls boundaries: {:#?}",
        replay.stats
    );
}

#[tokio::test(flavor = "current_thread")]
async fn oversized_hidden_outcomes_do_not_fake_older_history_notice() {
    let big = "t".repeat(3 * 1024 * 1024);
    let records = vec![
        user(1, "OLDEST-USER-PROMPT"),
        assistant(2, "", vec![read_call("big-1")]),
        tool(3, "big-1", Status::Succeeded, &big),
        user(4, "NEWEST-USER-PROMPT"),
    ];
    let (port, _) = ReplayPort::new(records);
    let replay = replay_with(port, 4, false, None).await;
    let body = joined(&replay.rows);
    assert!(body.contains("OLDEST-USER-PROMPT"), "{body}");
    assert!(body.contains("NEWEST-USER-PROMPT"), "{body}");
    assert!(
        !replay.stats.truncated && !body.contains("older messages hidden"),
        "a hidden oversized outcome is not hidden older history: {:#?} {body}",
        replay.stats
    );
    assert!(replay.stats.retained_source_bytes > 3 * 1024 * 1024);
}

#[tokio::test(flavor = "current_thread")]
async fn oversized_extension_payloads_stay_intact_and_invisible() {
    let mut records = vec![user(1, "before extension")];
    records.push(Record {
        pos: 2,
        entry: Entry::Extension(mote::contracts::ExtensionEntry {
            owner: "fixture.blob".to_string(),
            kind: "state".to_string(),
            payload: serde_json::json!({
                "text": "HIDDEN-EXTENSION-SECRET-TEXT",
                "data": "z".repeat(2 * 1024 * 1024),
            }),
        }),
    });
    records.push(saved_notice(3, "REAL SAVED NOTICE", false));
    records.push(user(4, "after extension"));
    let (port, _) = ReplayPort::new(records);
    let replay = replay_with(port, 4, false, None).await;
    let body = joined(&replay.rows);
    assert!(
        body.contains("before extension") && body.contains("after extension"),
        "{body}"
    );
    assert!(
        body.contains("REAL SAVED NOTICE"),
        "saved notice intact: {body}"
    );
    assert!(!body.contains("HIDDEN-EXTENSION-SECRET-TEXT"), "{body}");
    assert!(
        !body.contains("zzzz"),
        "extension payload never drawn: {body}"
    );
    assert!(!replay.stats.truncated && !body.contains("older messages hidden"));
}

/// `/history n` selects records, not raw source bytes.
#[tokio::test(flavor = "current_thread")]
async fn history_n_keeps_record_semantics_beyond_cumulative_byte_caps() {
    let mut records = Vec::new();
    for index in 0..200 {
        let pos = (index * 2 + 1) as Pos;
        records.push(user(pos, format!("USERPOS-{pos}")));
        let ep = pos + 1;
        records.push(Record {
            pos: ep,
            entry: Entry::Extension(mote::contracts::ExtensionEntry {
                owner: "fixture.blob".to_string(),
                kind: "state".to_string(),
                payload: serde_json::json!({ "data": "z".repeat(512 * 1024) }),
            }),
        });
    }
    let count = records.len() as Pos;
    let (port, _) = ReplayPort::new(records);
    let mut core = TerminalCore::new(80, 24);
    core.on_attached_replaying(snapshot(count));
    core.set_history_depth(HistoryDepth::Records(160));
    let replay = core
        .prepare_replay(port, None)
        .await
        .expect("history n replay");
    let body = joined(&replay.rows);
    assert_eq!(
        replay.stats.retained_records, 160,
        "stats={:?}",
        replay.stats
    );
    assert!(
        replay.stats.retained_source_bytes > 32 * 1024 * 1024,
        "selected raw source exceeds the old cumulative byte cap"
    );
    // Positions 241..=400 are selected: even positions are hidden extension
    // records, odd positions 241, 243, ..., 399 are user markers.
    for pos in (241..400).step_by(2) {
        assert!(
            body.contains(&format!("USERPOS-{pos}")),
            "missing {pos}: {body}"
        );
    }
    assert!(
        !body.contains("USERPOS-239"),
        "239 is outside newest 160 records"
    );
    assert!(body.contains("older messages hidden"));
}

/// Measurement of the large-hidden-output regression: rows retained, peak raw
/// working set, cumulative source rendered and latency. Run in release.
#[tokio::test(flavor = "current_thread")]
#[ignore = "benchmark: run with --release --ignored --nocapture"]
async fn bench_large_hidden_outputs_replay() {
    let host = lua_host(compact_group_plugin()).await;
    for (groups, calls_per_group, output_bytes) in
        [(40usize, 25usize, 32 * 1024), (240, 25, 16 * 1024)]
    {
        let (records, count) = read_group_records(groups, calls_per_group, output_bytes);
        let raw_bytes: usize = records
            .iter()
            .map(|record| match &record.entry {
                Entry::Tool(outcome) => outcome.content.len(),
                _ => 0,
            })
            .sum();
        let mut times = Vec::new();
        let mut last = None;
        for _ in 0..5 {
            let (port, _) = ReplayPort::new(records.clone());
            let mut core = TerminalCore::new(80, 24);
            core.on_attached_replaying(snapshot(count as Pos));
            let started = std::time::Instant::now();
            let replay = core
                .prepare_replay(Arc::clone(&port), Some(host.clone()))
                .await
                .expect("benchmark replay");
            times.push(started.elapsed());
            last = Some(replay);
        }
        let replay = last.unwrap();
        eprintln!(
            "HIDDEN_OUTPUT_BENCH groups={groups} raw_outcome_mib={:.1} outcome_records={} pages={} records_read={} retained_records={} rows={} retained_mib={:.2} peak_working_mib={:.2} open_seg_mib={:.2} truncated={} internal_ms={:.3}",
            raw_bytes as f64 / (1024.0 * 1024.0),
            groups * calls_per_group,
            replay.stats.pages_read,
            replay.stats.records_read,
            replay.stats.retained_records,
            replay.rows.len(),
            replay.stats.retained_source_bytes as f64 / (1024.0 * 1024.0),
            replay.stats.peak_retained_bytes as f64 / (1024.0 * 1024.0),
            replay.stats.peak_open_segment_bytes as f64 / (1024.0 * 1024.0),
            replay.stats.truncated,
            replay.stats.elapsed_nanos as f64 / 1e6,
        );
        crate::measure::times(
            &format!("large hidden outputs {groups}x{calls_per_group} (outer)"),
            &times,
        );
    }
}
