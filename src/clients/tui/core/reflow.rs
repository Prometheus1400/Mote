//! Source-backed transcript replay for Phase 9B.
//!
//! The retained transcript is rendered from accepted session records (plus
//! the committed streaming source prefix), not from previously wrapped rows.
//! Reads run newest-to-oldest in bounded page windows. Complete segments are
//! rendered and their raw records released, and the newest rendered rows fill
//! the display-row budget (4,000 collapsed, 8,000 expanded); `/history <n>`
//! keeps record semantics and `/history all` is unlimited. The leading notice
//! names older history that was left out.
//!
//! The backward newest-tail policy and the leading notice reserve rows from
//! the display-row cap are adapted from OpenAI Codex
//! `codex-rs/tui/src/app/resize_reflow.rs` at commit
//! `16dc7ef1e1e334790a685683969d64c4190d66e7` (Apache-2.0; attribution in
//! `third_party/codex/NOTICE`). Local changes: reads Mote's paged `Record`
//! source instead of `HistoryCell`s, renders bounded segments before
//! releasing raw records, renders through Mote's Markdown/tool/group hooks,
//! suppresses unresolved live calls in an active turn, and appends Mote-only
//! lifecycle notices.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::ops::Bound;
use std::sync::Arc;
use std::time::Instant;

use super::shell::LocalRun;
use super::{
    HistoryDepth, REPLAY_NOTICE_BYTE_BUDGET, REPLAY_NOTICE_LIMIT, ReplayNotice, ReplayStats,
    ReplayStream, ReplayView, TRANSCRIPT_STREAM_BYTE_BUDGET, TranscriptBoundary, TranscriptReplay,
    bounded_suffix, record_block_kind,
};
use crate::clients::port::SessionPort;
use crate::clients::tui::render::markdown::{self, MarkdownStyle};
use crate::clients::tui::render::{
    MessagePrefixes, apply_message_prefix, assistant_pane_width, message_body_width,
    render_record_styled_with_style, render_thinking, wrap_line,
};
use crate::clients::tui::shell_view;
use crate::clients::tui::spacing::{
    BlockKind, TranscriptStyle, is_unpainted_blank, place_block, separation,
};
use crate::clients::tui::styled::{Span, StyledLine, Token, tokens};
use crate::clients::tui::tool_presentation::{
    DrawnGroup, GroupBreaks, ToolHistorySummaryState, render_record_without_calls,
};
use crate::contracts::{Call, Entry, Fault, MAX_PAGE_ENTRIES, NoticeLevel, Pos, Record, ResultOf};
use crate::extensions::host::Loaded;

/// Names the action that shows more. Stays one short line at any width.
const OLDER_HISTORY_NOTICE: &str = "older messages hidden · /history <n> or /history all";

/// Extra rows beyond the row budget required before stopping the backward
/// read, covering placement differences at segment seams.
const ROW_STOP_SLACK: usize = 256;
/// Work between cooperative yields. Kept above tiny histories so small
/// initial replays finish in one pass without interleaving input mid-attach,
/// while long and source-heavy spans still yield regularly.
const YIELD_WORK_RECORDS: usize = 128;
const YIELD_WORK_BYTES: usize = 2 * 1024 * 1024;

fn should_yield(records: usize, bytes: usize) -> bool {
    records >= YIELD_WORK_RECORDS || bytes >= YIELD_WORK_BYTES
}

#[derive(Clone)]
pub(super) struct ReplaySnapshot {
    pub boundary: TranscriptBoundary,
    /// Theme name passed to a notifier on replay.
    pub theme: String,
    /// Block kind before the first replayed block: the last committed
    /// block when rows are appended, so the gap rule carries across.
    pub previous: Option<BlockKind>,
    /// Bridge time for notifier contexts (`now_ms`).
    pub now_ms: u64,
    pub width: usize,
    pub active_turn: bool,
    pub open_call_ids: HashSet<String>,
    pub source_truncated: bool,
    pub markdown_style: MarkdownStyle,
    pub prefixes: MessagePrefixes,
    pub transcript: TranscriptStyle,
    pub thinking_prefix: Vec<StyledLine>,
    pub committed_preview_source: String,
    pub notices: Vec<ReplayNotice>,
    pub streams: Vec<ReplayStream>,
    /// `!!` runs and unsaved `!` runs, which no record holds.
    pub runs: Vec<LocalRun>,
    pub view: ReplayView,
    /// What comes before the oldest row.
    pub heading: Vec<StyledLine>,
}

type KeyedRows = (Pos, u8, u64, BlockKind, Vec<StyledLine>);

/// One history record's rows, split around `above_group` notices at `pos`.
/// `head` holds thinking and any prose; `tail` holds the tool or block rows.
struct SegmentRecord {
    pos: Pos,
    head: Vec<KeyedRows>,
    tail: Vec<KeyedRows>,
}

struct SegmentOutput {
    records: Vec<SegmentRecord>,
    groups: Vec<DrawnGroup>,
    saved_notices: Vec<ReplayNotice>,
    tail_rows: Vec<StyledLine>,
    standalone_rows: usize,
    source_bytes: usize,
}

// Keep the explicit `+ Send`: the replay future is boxed as `dyn Future + Send`.
#[expect(
    clippy::manual_async_fn,
    reason = "the future must be Send, which `async fn` cannot promise here"
)]
pub(super) fn prepare_replay<P: SessionPort + 'static>(
    port: Arc<P>,
    host: Option<Arc<Loaded>>,
    snapshot: ReplaySnapshot,
) -> impl Future<Output = ResultOf<TranscriptReplay>> + Send + 'static {
    async move {
        let started = Instant::now();
        let mut stats = ReplayStats::default();
        let (rows, last_block, open_calls) =
            replay_inner(port, host, &snapshot, &mut stats).await?;
        stats.elapsed_nanos = started.elapsed().as_nanos() as u64;
        Ok(TranscriptReplay {
            boundary: snapshot.boundary.clone(),
            rows,
            last_block,
            open_calls,
            stats,
        })
    }
}

fn replay_breaks(
    snapshot: &ReplaySnapshot,
    selected_streams: &[(ReplayStream, String)],
) -> Vec<Pos> {
    snapshot
        .notices
        .iter()
        .filter(|notice| notice.session == snapshot.boundary.session && !notice.above_group)
        .map(|notice| notice.after)
        .chain(selected_streams.iter().map(|(stream, _)| stream.after))
        .chain(snapshot.runs.iter().map(|run| run.after))
        .collect()
}

fn page_budget(view: ReplayView, rows: usize) -> usize {
    let base = match view.history {
        HistoryDepth::All => return usize::MAX,
        HistoryDepth::Records(n) => n.div_ceil(MAX_PAGE_ENTRIES),
        HistoryDepth::Newest => rows.div_ceil(MAX_PAGE_ENTRIES),
    };
    base.saturating_mul(4).saturating_add(64)
}

/// Exact unresolved-call suppression and `open_calls`, maintained newest to
/// oldest. A call is only matched by outcomes above it, so once all newer
/// selected records have been processed a call's resolution is final. Only
/// calls after the newest `User`/`Message` in the selected window remain
/// pending at the end of forward matching, so the first reset closes the set.
#[derive(Default)]
struct UnresolvedTracker {
    outcome_counts: HashMap<String, usize>,
    finished: bool,
    pub suppressed: HashSet<(Pos, usize)>,
    pub open_calls: BTreeMap<(Pos, usize), Call>,
}

impl UnresolvedTracker {
    fn push_record(&mut self, record: &Record, active_turn: bool, open_ids: &HashSet<String>) {
        if self.finished {
            return;
        }
        if matches!(record.entry, Entry::User(_) | Entry::Message(_)) {
            // Forward matching clears `pending` at every User/Message, so
            // only calls after the newest one in the selected window can
            // remain open at the end. Feeding newest-first, the first reset
            // closes the window and everything below it is ignored.
            self.finished = true;
            self.outcome_counts.clear();
            return;
        }
        match &record.entry {
            Entry::Assistant(reply) => {
                for (index, call) in reply.calls.iter().enumerate().rev() {
                    let resolved = match self.outcome_counts.get_mut(&call.id) {
                        Some(count) if *count > 0 => {
                            *count -= 1;
                            true
                        }
                        _ => false,
                    };
                    if resolved {
                        continue;
                    }
                    if active_turn || open_ids.contains(&call.id) {
                        self.suppressed.insert((record.pos, index));
                        self.open_calls.insert((record.pos, index), call.clone());
                    }
                }
            }
            Entry::Tool(outcome) => {
                *self.outcome_counts.entry(outcome.id.clone()).or_insert(0) += 1;
            }
            Entry::User(_) | Entry::Message(_) | Entry::Extension(_) => {}
        }
    }
}

fn is_saved_notice_break(record: &Record) -> bool {
    let Entry::Extension(extension) = &record.entry else {
        return false;
    };
    extension.owner == crate::contracts::NOTICE_OWNER
        && extension.kind == crate::contracts::NOTICE_KIND
        && extension
            .payload
            .get("text")
            .and_then(|text| text.as_str())
            .is_some()
        && !extension
            .payload
            .get("above_group")
            .and_then(|value| value.as_bool())
            .unwrap_or(false)
}

fn is_group_reset_point(record: &Record, thinking_visible: bool) -> bool {
    match &record.entry {
        Entry::User(_) | Entry::Message(_) => true,
        Entry::Assistant(reply) => {
            !reply.text.trim().is_empty() || (thinking_visible && !reply.thinking.trim().is_empty())
        }
        _ => false,
    }
}

/// Cut keys `k` where a slice below `k` and a slice at or above `k` render
/// identically to one forward pass: either right after a record that left
/// group pending calls empty, or right before a prose/thinking assistant
/// whose prior group is fully completed (the left slice flushes it at its
/// end with `until = Some(k)`). Only positions after a group-flushing record
/// inside `unrendered` qualify, so no cut depends on unfetched records and
/// no cut separates calls from outcomes or splits a group.
fn clean_cut_keys(
    unrendered: &BTreeMap<Pos, (Record, usize)>,
    breaks: &BTreeSet<Pos>,
    thinking_visible: bool,
) -> Vec<Pos> {
    let Some((&start_pos, _)) = unrendered
        .iter()
        .find(|(_, (record, _))| is_group_reset_point(record, thinking_visible))
    else {
        return Vec::new();
    };
    let mut unresolved: HashMap<&str, usize> = HashMap::new();
    let mut unresolved_total = 0usize;
    let mut pending_len = 0usize;
    let mut cuts = Vec::new();
    let mut prev_pos: Option<Pos> = None;
    for (&pos, (record, _)) in unrendered.range((Bound::Included(start_pos), Bound::Unbounded)) {
        let has_split_before = prev_pos.is_some_and(|prev| {
            breaks
                .range((Bound::Excluded(prev), Bound::Excluded(pos)))
                .next()
                .is_some()
        });
        if has_split_before {
            pending_len = unresolved_total;
        }
        // A prose/thinking assistant flushes the prior group before drawing
        // itself. If that prior group is fully completed, cutting BEFORE this
        // assistant lets the left slice's end flush render it (with
        // `until = Some(pos)`) while the right slice starts at `pos` fresh.
        if prev_pos.is_some()
            && !has_split_before
            && unresolved_total == 0
            && matches!(&record.entry, Entry::Assistant(reply)
                if !reply.text.trim().is_empty()
                    || (thinking_visible && !reply.thinking.trim().is_empty()))
        {
            cuts.push(pos);
        }
        match &record.entry {
            Entry::Assistant(reply) => {
                if !reply.text.trim().is_empty()
                    || (thinking_visible && !reply.thinking.trim().is_empty())
                {
                    unresolved.clear();
                    unresolved_total = 0;
                    pending_len = 0;
                }
                for call in &reply.calls {
                    *unresolved.entry(call.id.as_str()).or_insert(0) += 1;
                }
                unresolved_total += reply.calls.len();
                pending_len += reply.calls.len();
            }
            Entry::Tool(outcome) => {
                let mut matched = false;
                if let Some(count) = unresolved.get_mut(outcome.id.as_str())
                    && *count > 0
                {
                    *count -= 1;
                    matched = true;
                }
                if matched {
                    unresolved_total -= 1;
                } else {
                    // Orphan outcome flushes all pending calls.
                    unresolved.clear();
                    unresolved_total = 0;
                    pending_len = 0;
                }
            }
            Entry::User(_) | Entry::Message(_) => {
                unresolved.clear();
                unresolved_total = 0;
                pending_len = 0;
            }
            Entry::Extension(_) => {}
        }
        if breaks.contains(&pos) {
            pending_len = unresolved_total;
        }
        if pending_len == 0 {
            cuts.push(pos.saturating_add(1));
        }
        prev_pos = Some(pos);
    }
    cuts.sort_unstable();
    cuts.dedup();
    cuts
}

#[expect(
    clippy::too_many_lines,
    reason = "one newest-first scan keeps clean cuts, raw-record release, budget checks and cooperative yields in their required order"
)]
async fn replay_inner<P: SessionPort + 'static>(
    port: Arc<P>,
    host: Option<Arc<Loaded>>,
    snapshot: &ReplaySnapshot,
    stats: &mut ReplayStats,
) -> ResultOf<(Vec<StyledLine>, Option<BlockKind>, Vec<Call>)> {
    let boundary = &snapshot.boundary;
    let budget = snapshot.view.budget();
    let page_budget = page_budget(snapshot.view, budget.rows);
    let notice_rows = match host.as_deref() {
        Some(loaded) => notice_overrides(loaded, snapshot).await,
        None => HashMap::new(),
    };

    // The committed preview is bounded source; its rendered rows share the
    // display-row budget. Raw history records are not charged against a
    // cumulative byte cap: completed segments release their raw records.
    let committed_source = bounded_suffix(&snapshot.committed_preview_source, budget.source_bytes);
    let mut history_truncated = snapshot.source_truncated
        || committed_source.len() < snapshot.committed_preview_source.len();

    // Discarded attempts have their own modest budget and count cap so a
    // large abandoned stream cannot evict accepted history.
    let mut selected_streams: Vec<(ReplayStream, String)> = Vec::new();
    let mut stream_remaining = TRANSCRIPT_STREAM_BYTE_BUDGET;
    let mut stream_retained_bytes = 0usize;
    for stream in snapshot.streams.iter().rev() {
        if stream.session != boundary.session {
            continue;
        }
        if selected_streams.len() >= REPLAY_NOTICE_LIMIT || stream_remaining == 0 {
            history_truncated = true;
            break;
        }
        let text = bounded_suffix(&stream.source, stream_remaining);
        if text.is_empty() {
            history_truncated = true;
            continue;
        }
        if text.len() < stream.source.len() {
            history_truncated = true;
        }
        stream_remaining -= text.len();
        stream_retained_bytes += text.len();
        selected_streams.push((stream.clone(), text));
    }
    selected_streams.reverse();
    if snapshot.notices.len().saturating_sub(REPLAY_NOTICE_LIMIT) > 0
        || snapshot
            .notices
            .iter()
            .map(|notice| notice.text.len())
            .sum::<usize>()
            > REPLAY_NOTICE_BYTE_BUDGET
    {
        history_truncated = true;
    }

    let base_source_bytes = committed_source.len() + stream_retained_bytes;
    stats.peak_retained_bytes = base_source_bytes;

    // Raw records of the bottom-most unclosed segment not yet released by a
    // semantic cut. Closed segments above the oldest clean cut are rendered
    // and released on every pass, so raw data never accumulates between
    // groups. Only one indivisible segment can stay open here.
    let mut unrendered: BTreeMap<Pos, (Record, usize)> = BTreeMap::new();
    let mut unrendered_bytes = 0usize;
    let mut selected_count = 0usize;
    let mut cursor = boundary.through;
    let mut exhausted = cursor == 0;
    let mut stop = false;
    let mut row_budget_met = false;
    let mut page_hint: Option<usize> = None;
    let mut completed: Vec<SegmentOutput> = Vec::new();
    let mut completed_standalone_rows = 0usize;
    let mut all_breaks: BTreeSet<Pos> = replay_breaks(snapshot, &selected_streams)
        .into_iter()
        .collect();
    let mut tracker = UnresolvedTracker::default();
    let mut yield_records = 0usize;
    let mut yield_bytes = 0usize;
    let mut end_boundary: Option<Pos> = None;

    loop {
        let cuts = clean_cut_keys(&unrendered, &all_breaks, snapshot.view.thinking_visible);
        if let Some(&cut_min) = cuts.first() {
            let ready_map = unrendered.split_off(&cut_min);
            if !ready_map.is_empty() {
                let mut ready_bytes = 0usize;
                let segment_records: Vec<Record> = ready_map
                    .into_values()
                    .map(|(record, bytes)| {
                        ready_bytes += bytes;
                        record
                    })
                    .collect();
                unrendered_bytes = unrendered_bytes.saturating_sub(ready_bytes);
                let output = render_segment(
                    snapshot,
                    &segment_records,
                    &all_breaks,
                    &tracker.suppressed,
                    ready_bytes,
                    end_boundary,
                    host.as_deref(),
                )
                .await;
                completed_standalone_rows =
                    completed_standalone_rows.saturating_add(output.standalone_rows);
                completed.push(output);
                end_boundary = Some(cut_min);
                yield_records += segment_records.len();
                yield_bytes = yield_bytes.saturating_add(ready_bytes);
                if should_yield(yield_records, yield_bytes) {
                    tokio::task::yield_now().await;
                    yield_records = 0;
                    yield_bytes = 0;
                }
            }
        }
        stats.peak_open_segment_bytes = stats.peak_open_segment_bytes.max(unrendered_bytes);

        if stop || exhausted || cursor == 0 {
            if !exhausted && cursor > 0 {
                history_truncated = true;
            }
            break;
        }
        if budget.rows != usize::MAX
            && completed_standalone_rows >= budget.rows.saturating_add(ROW_STOP_SLACK)
        {
            row_budget_met = true;
            history_truncated = true;
            break;
        }
        if stats.pages_read >= page_budget {
            if cursor > 0 {
                history_truncated = true;
            }
            break;
        }
        if selected_count >= budget.records {
            if cursor > 0 {
                history_truncated = true;
            }
            break;
        }

        let before_cursor = cursor;
        let fetched = fetch_window(
            port.as_ref(),
            boundary,
            cursor,
            stats,
            &mut page_hint,
            page_budget,
        )
        .await?;
        if fetched.page_budget_exhausted {
            history_truncated = true;
            break;
        }

        let mut records: Vec<Record> = fetched
            .records
            .into_iter()
            .filter(|record| {
                record.pos >= 1
                    && record.pos <= boundary.through
                    && record.pos <= before_cursor
                    && !unrendered.contains_key(&record.pos)
            })
            .collect();
        let mut record_cap_hit = false;
        if budget.records != usize::MAX {
            let remaining_records = budget.records.saturating_sub(selected_count);
            if records.len() > remaining_records {
                let keep_from = records.len() - remaining_records;
                records.drain(..keep_from);
                record_cap_hit = true;
            }
        }
        cursor = fetched.next_cursor;
        if record_cap_hit {
            cursor = records
                .first()
                .map_or(0, |record| record.pos.saturating_sub(1));
            stop = true;
        }
        exhausted = cursor == 0;
        if stop && !exhausted {
            history_truncated = true;
        }

        let mut admitted_in_window = 0usize;
        let mut fetched_source_bytes = 0usize;
        for mut record in records.into_iter().rev() {
            tracker.push_record(&record, snapshot.active_turn, &snapshot.open_call_ids);
            if !snapshot.view.thinking_visible
                && let Entry::Assistant(reply) = &mut record.entry
            {
                reply.thinking = String::new();
            }
            // Bound Markdown layout of pathological prose only. Tool outcomes
            // and extension payloads stay byte-intact and never report hidden
            // older history merely for exceeding a raw byte budget. Assistant
            // calls are never cut, so grouping cannot change.
            match &mut record.entry {
                Entry::User(text) if text.len() > budget.source_bytes => {
                    *text = text.part(&bounded_suffix(text, budget.source_bytes));
                    history_truncated = true;
                }
                Entry::Assistant(reply) if reply.text.len() > budget.source_bytes => {
                    reply.text = bounded_suffix(&reply.text, budget.source_bytes);
                    history_truncated = true;
                }
                _ => {}
            }
            if is_saved_notice_break(&record) {
                all_breaks.insert(record.pos);
            }
            let bytes = record_source_bytes(&record);
            fetched_source_bytes += bytes;
            unrendered_bytes += bytes;
            unrendered.insert(record.pos, (record, bytes));
            selected_count += 1;
            admitted_in_window += 1;
        }
        stats.peak_retained_bytes = stats
            .peak_retained_bytes
            .max(unrendered_bytes + base_source_bytes);
        stats.peak_open_segment_bytes = stats.peak_open_segment_bytes.max(unrendered_bytes);

        if cursor >= before_cursor && !exhausted && !stop {
            return Err(Fault::Read(format!(
                "replay cursor did not advance from {before_cursor} to {cursor}"
            )));
        }
        // Yield during long fetches even while one indivisible group spans
        // many pages with no internal cut; tiny histories finish without one.
        yield_records += admitted_in_window;
        yield_bytes = yield_bytes.saturating_add(fetched_source_bytes);
        if should_yield(yield_records, yield_bytes) {
            tokio::task::yield_now().await;
            yield_records = 0;
            yield_bytes = 0;
        }
    }

    // If rows already fill the budget, the older raw leftover is dropped
    // unrendered; otherwise render remaining slices at clean cuts newest
    // first, yielding between slices once enough work has accumulated.
    if should_yield(yield_records, yield_bytes) {
        tokio::task::yield_now().await;
        yield_records = 0;
        yield_bytes = 0;
    }
    while !row_budget_met && !unrendered.is_empty() {
        let cuts = clean_cut_keys(&unrendered, &all_breaks, snapshot.view.thinking_visible);
        let first_key = unrendered.keys().next().copied().unwrap_or(0);
        let max_key = unrendered.keys().next_back().copied().unwrap_or(0);
        let cut = cuts
            .iter()
            .rev()
            .copied()
            .find(|cut| *cut <= max_key)
            .unwrap_or(first_key);
        let tail_map = unrendered.split_off(&cut);
        let mut tail_bytes = 0usize;
        let segment_records: Vec<Record> = tail_map
            .into_values()
            .map(|(record, bytes)| {
                tail_bytes += bytes;
                record
            })
            .collect();
        let slice_len = segment_records.len();
        if !segment_records.is_empty() {
            let output = render_segment(
                snapshot,
                &segment_records,
                &all_breaks,
                &tracker.suppressed,
                tail_bytes,
                end_boundary,
                host.as_deref(),
            )
            .await;
            completed_standalone_rows =
                completed_standalone_rows.saturating_add(output.standalone_rows);
            completed.push(output);
            end_boundary = Some(cut);
        }
        yield_records += slice_len;
        yield_bytes = yield_bytes.saturating_add(tail_bytes);
        if should_yield(yield_records, yield_bytes) {
            tokio::task::yield_now().await;
            yield_records = 0;
            yield_bytes = 0;
        }
    }

    let open_calls: Vec<Call> = tracker.open_calls.into_values().collect();
    let (rows, last_block) = assemble_replay(
        snapshot,
        completed,
        committed_source,
        &selected_streams,
        host.as_deref(),
        &notice_rows,
        history_truncated,
        stats,
    )
    .await;
    Ok((rows, last_block, open_calls))
}

/// Row count of `place_block` without building rows; `previous` advances by
/// the same rule.
fn placed_row_count(
    previous: &mut Option<BlockKind>,
    kind: BlockKind,
    rows: &[StyledLine],
    ends_block: bool,
    gap: usize,
) -> usize {
    let non_blank = |line: &StyledLine| !is_unpainted_blank(line);
    let kept = if kind == BlockKind::Prose {
        if *previous == Some(BlockKind::Prose) {
            rows.len()
        } else {
            let start = rows.iter().position(non_blank).unwrap_or(rows.len());
            if ends_block {
                let end = rows
                    .iter()
                    .rposition(|line| !is_unpainted_blank(line))
                    .map_or(start, |index| index + 1);
                end.saturating_sub(start)
            } else {
                rows.len().saturating_sub(start)
            }
        }
    } else {
        let start = rows.iter().position(non_blank).unwrap_or(rows.len());
        let end = rows
            .iter()
            .rposition(|line| !is_unpainted_blank(line))
            .map_or(start, |index| index + 1);
        end.saturating_sub(start)
    };
    if kept == 0 {
        return 0;
    }
    let count = separation(*previous, kind, gap).saturating_add(kept);
    *previous = Some(kind);
    count
}

async fn render_segment(
    snapshot: &ReplaySnapshot,
    records: &[Record],
    all_breaks: &BTreeSet<Pos>,
    suppressed: &HashSet<(Pos, usize)>,
    source_bytes: usize,
    end_boundary: Option<Pos>,
    host: Option<&Loaded>,
) -> SegmentOutput {
    let width = snapshot.width.max(1);
    // Calls still open in the session live in the streaming/group tracker;
    // suppression positions are computed globally over the selected records.
    let filtered_records: Option<Vec<Record>> = if suppressed.is_empty() {
        None
    } else {
        Some(
            records
                .iter()
                .map(|record| match &record.entry {
                    Entry::Assistant(reply) => {
                        let mut filtered = reply.clone();
                        let mut index = 0usize;
                        filtered.calls.retain(|_| {
                            let call_index = index;
                            index += 1;
                            !suppressed.contains(&(record.pos, call_index))
                        });
                        Record {
                            pos: record.pos,
                            entry: Entry::Assistant(filtered),
                        }
                    }
                    _ => record.clone(),
                })
                .collect(),
        )
    };
    let render_records: &[Record] = filtered_records.as_deref().unwrap_or(records);

    let saved_notices = persisted_notices(records, snapshot.boundary.session.as_ref());
    let first_pos = records.first().map(|record| record.pos);
    let last_pos = records.last().map(|record| record.pos);
    let in_segment = |at: Pos| {
        first_pos.is_some_and(|first| at >= first) && last_pos.is_some_and(|last| at <= last)
    };
    let breaks: Vec<Pos> = all_breaks
        .iter()
        .copied()
        .filter(|at| in_segment(*at))
        .collect();

    let mut raw_rows: Vec<Vec<StyledLine>> = Vec::with_capacity(records.len());
    let mut tail_rows = Vec::new();
    let mut groups = Vec::new();
    if let Some(loaded) = host {
        let mut summary = ToolHistorySummaryState::new()
            .with_gap(snapshot.transcript.gap)
            .with_gutter(snapshot.transcript.gutter)
            .with_expanded(snapshot.view.expanded);
        summary.set_thinking_visible(snapshot.view.thinking_visible);
        summary.preserve_header_cache();
        let page = summary
            .render_page_styled_with_breaks(
                loaded,
                render_records,
                width,
                &snapshot.markdown_style,
                &snapshot.prefixes,
                GroupBreaks {
                    positions: &breaks,
                    end: end_boundary,
                },
            )
            .await;
        raw_rows.extend(page.rows.into_iter().map(|block| block.rows));
        groups = page.groups;
        // Only the newest segment reaches the tail of the transcript.
        if end_boundary.is_none() {
            if snapshot.active_turn {
                // Pending calls belong to the live tracker, not historical rows.
                let _ = summary.drain_pending_calls();
            } else {
                tail_rows = summary.finish_styled(loaded, width).await;
            }
        }
    } else {
        raw_rows.extend(render_records.iter().map(|record| {
            render_record_styled_with_style(
                record,
                width,
                snapshot.transcript.gutter,
                &snapshot.markdown_style,
                &snapshot.prefixes,
            )
        }));
    }

    let mut segment_records = Vec::with_capacity(records.len());
    for (index, (record, rows)) in records.iter().zip(raw_rows).enumerate() {
        if index > 0 && index % 128 == 0 {
            tokio::task::yield_now().await;
        }
        let mut head = Vec::new();
        if snapshot.view.thinking_visible
            && let Entry::Assistant(reply) = &record.entry
            && !reply.thinking.trim().is_empty()
        {
            let rows = render_thinking(
                &reply.thinking,
                width,
                &snapshot.markdown_style,
                &snapshot.thinking_prefix,
            );
            head.push((record.pos, 0, record.pos, BlockKind::Thinking, rows));
        }
        // An assistant record with text and calls is two blocks: its prose
        // rows come first, then the call rows that the summary appends.
        let prose_rows = match &record.entry {
            Entry::Assistant(reply) if !reply.text.trim().is_empty() && !reply.calls.is_empty() => {
                render_record_without_calls(
                    record,
                    width,
                    snapshot.transcript.gutter,
                    &snapshot.markdown_style,
                    &snapshot.prefixes,
                )
                .len()
            }
            _ => 0,
        };
        let mut tail = Vec::new();
        if prose_rows > 0 && prose_rows < rows.len() {
            let mut rows = rows;
            let calls = rows.split_off(prose_rows);
            head.push((record.pos, 0, record.pos, BlockKind::Prose, rows));
            tail.push((record.pos, 0, record.pos, BlockKind::ToolGroup, calls));
        } else {
            // A `!` run's block follows the expanded view like a tool call.
            let rows = shell_view::record_rows(&record.entry, width, snapshot.view.expanded)
                .unwrap_or(rows);
            tail.push((record.pos, 0, record.pos, record_block_kind(record), rows));
        }
        segment_records.push(SegmentRecord {
            pos: record.pos,
            head,
            tail,
        });
    }

    // Standalone placement is a close estimate of this segment's rows and is
    // used only to decide when the backward read has enough rows. Final
    // placement runs once across all retained segments.
    let mut previous = None;
    let mut standalone_rows = 0usize;
    for record in &segment_records {
        for (_, tag, _, kind, rows) in record.head.iter().chain(record.tail.iter()) {
            let ends_block = !(*kind == BlockKind::Prose && *tag == 3);
            standalone_rows += placed_row_count(
                &mut previous,
                *kind,
                rows,
                ends_block,
                snapshot.transcript.gap,
            );
        }
    }

    SegmentOutput {
        records: segment_records,
        groups,
        saved_notices,
        tail_rows,
        standalone_rows,
        source_bytes,
    }
}

/// Fetch the contiguous accepted positions `window_start..=cursor` (wrapping
/// any valid short/incomplete page via `next`) within the shared page budget.
/// Missing, empty, gapped, reordered or prematurely-short pages fail the
/// replay instead of producing a transcript with silently dropped records.
async fn fetch_window<P: SessionPort>(
    port: &P,
    boundary: &TranscriptBoundary,
    cursor: Pos,
    stats: &mut ReplayStats,
    page_hint: &mut Option<usize>,
    page_budget: usize,
) -> ResultOf<WindowFetch> {
    let window_span = page_hint
        .unwrap_or(MAX_PAGE_ENTRIES)
        .clamp(1, MAX_PAGE_ENTRIES);
    let window_start = cursor.saturating_sub(window_span as Pos - 1).max(1);
    let mut page_cursor = window_start;
    let mut collected = Vec::new();
    loop {
        if stats.pages_read >= page_budget {
            return Ok(WindowFetch {
                records: Vec::new(),
                next_cursor: cursor,
                page_budget_exhausted: true,
            });
        }
        let limit = (cursor.saturating_sub(page_cursor) as usize)
            .saturating_add(1)
            .clamp(1, MAX_PAGE_ENTRIES);
        let page = port
            .page(boundary.session.clone(), cursor, page_cursor, limit)
            .await?;
        stats.pages_read += 1;
        stats.records_read += page.records.len();
        let returned_len = page.records.len();
        if page.records.is_empty() {
            return Err(Fault::Read(format!(
                "replay page at {page_cursor} was empty for target {cursor}"
            )));
        }
        let mut expected = page_cursor;
        for record in page.records {
            if record.pos != expected || record.pos > cursor {
                return Err(Fault::Read(format!(
                    "replay page at {page_cursor} expected position {expected} through {cursor}, got {}",
                    record.pos
                )));
            }
            expected = expected.saturating_add(1);
            collected.push(record);
        }
        let target_next = cursor.saturating_add(1);
        match page.next {
            None => {
                if expected != target_next {
                    return Err(Fault::Read(format!(
                        "replay page at {page_cursor} ended at {} before {cursor}",
                        expected.saturating_sub(1)
                    )));
                }
                return Ok(WindowFetch {
                    records: collected,
                    next_cursor: window_start.saturating_sub(1),
                    page_budget_exhausted: false,
                });
            }
            Some(next) if next == expected && next <= target_next => {
                if expected == target_next {
                    return Ok(WindowFetch {
                        records: collected,
                        next_cursor: window_start.saturating_sub(1),
                        page_budget_exhausted: false,
                    });
                }
                // A valid short page may wrap via `next`, but when each page
                // advances only a little and the remaining page budget cannot
                // reach the newest target, switch to one-record newest-first
                // reads so the retained tail stays the newest tail.
                let remaining_pages = page_budget.saturating_sub(stats.pages_read);
                let needed = target_next.saturating_sub(expected) as usize;
                if returned_len < limit && *page_hint != Some(1) && needed > remaining_pages {
                    *page_hint = Some(1);
                    if stats.pages_read >= page_budget {
                        return Ok(WindowFetch {
                            records: Vec::new(),
                            next_cursor: cursor,
                            page_budget_exhausted: true,
                        });
                    }
                    let newest = port
                        .page(boundary.session.clone(), cursor, cursor, 1)
                        .await?;
                    stats.pages_read += 1;
                    stats.records_read += newest.records.len();
                    if newest.records.is_empty()
                        || newest.records.iter().enumerate().any(|(index, record)| {
                            record.pos != cursor.saturating_sub(index as Pos)
                        })
                        || newest
                            .records
                            .first()
                            .is_none_or(|record| record.pos != cursor)
                    {
                        return Err(Fault::Read(format!(
                            "replay newest page at {cursor} did not return the target record"
                        )));
                    }
                    match newest.next {
                        None => {
                            if newest.records.len() != 1 {
                                return Err(Fault::Read(format!(
                                    "replay newest page at {cursor} returned an invalid length"
                                )));
                            }
                        }
                        Some(next) if newest.records.len() == 1 && next == cursor + 1 => {}
                        Some(next) => {
                            return Err(Fault::Read(format!(
                                "replay newest page at {cursor} returned invalid next {next}"
                            )));
                        }
                    }
                    return Ok(WindowFetch {
                        records: newest.records,
                        next_cursor: cursor.saturating_sub(1),
                        page_budget_exhausted: false,
                    });
                }
                page_cursor = next;
            }
            Some(next) => {
                return Err(Fault::Read(format!(
                    "replay page at {page_cursor} returned invalid next {next} after {} for target {cursor}",
                    expected.saturating_sub(1)
                )));
            }
        }
    }
}

struct WindowFetch {
    records: Vec<Record>,
    next_cursor: Pos,
    page_budget_exhausted: bool,
}
#[expect(
    clippy::too_many_arguments,
    reason = "bounded sources, rendered segments and notifier overrides are independent inputs; only the retention counters are mutated"
)]
async fn assemble_replay(
    snapshot: &ReplaySnapshot,
    completed: Vec<SegmentOutput>,
    committed_source: String,
    selected_streams: &[(ReplayStream, String)],
    host: Option<&Loaded>,
    notice_rows: &HashMap<u64, Option<Vec<StyledLine>>>,
    mut history_truncated: bool,
    stats: &mut ReplayStats,
) -> (Vec<StyledLine>, Option<BlockKind>) {
    let width = snapshot.width.max(1);
    let body_width = message_body_width(
        assistant_pane_width(
            width,
            &snapshot.prefixes.assistant,
            snapshot.transcript.gutter,
        ),
        &snapshot.prefixes.assistant,
    );
    let budget_rows = snapshot.view.budget().rows;
    // Segments were rendered newest first; `rev()` puts them oldest first.
    let first_pos = completed
        .iter()
        .rev()
        .find_map(|segment| segment.records.first().map(|record| record.pos));
    let last_pos = completed
        .iter()
        .filter_map(|segment| segment.records.last().map(|record| record.pos))
        .max()
        .unwrap_or(0);

    let mut groups: Vec<DrawnGroup> = Vec::new();
    let mut saved_notices: Vec<ReplayNotice> = Vec::new();
    let mut tail_rows: Vec<StyledLine> = Vec::new();
    let mut segment_records: Vec<SegmentRecord> = Vec::new();
    let mut retained_records = 0usize;
    let mut retained_source_bytes = committed_source.len()
        + selected_streams
            .iter()
            .map(|(_, text)| text.len())
            .sum::<usize>();
    for (index, segment) in completed.into_iter().rev().enumerate() {
        retained_records += segment.records.len();
        retained_source_bytes += segment.source_bytes;
        groups.extend(segment.groups);
        saved_notices.extend(segment.saved_notices);
        tail_rows.extend(segment.tail_rows);
        segment_records.extend(segment.records);
        if index > 0 && index % 64 == 0 {
            tokio::task::yield_now().await;
        }
    }

    stats.retained_records = retained_records;
    stats.retained_source_bytes = retained_source_bytes;

    let notices = collect_notice_rows(
        snapshot,
        &saved_notices,
        host,
        notice_rows,
        first_pos,
        width,
    )
    .await;

    let mut events: Vec<KeyedRows> = Vec::new();
    // A group stops at anything printed between its calls, except notices
    // that go above the group. Key those by the record that draws it.
    let mut above: BTreeMap<Pos, Vec<KeyedRows>> = BTreeMap::new();
    for (notice, rows) in notices {
        let group = notice
            .above_group
            .then(|| groups.iter().find(|group| group.open_at(notice.after)))
            .flatten();
        match group {
            Some(group) => {
                let rows = (group.at, 0, group.at, BlockKind::Notice, rows);
                above.entry(group.at).or_default().push(rows);
            }
            None => events.push((notice.after, 1, notice.order, BlockKind::Notice, rows)),
        }
    }
    for (index, record) in segment_records.into_iter().enumerate() {
        if index > 0 && index % 2_048 == 0 {
            tokio::task::yield_now().await;
        }
        events.extend(record.head);
        events.extend(above.remove(&record.pos).unwrap_or_default());
        events.extend(record.tail);
    }
    for (stream, source) in selected_streams {
        if stream.after > 0 {
            match first_pos {
                Some(first) if stream.after >= first => {}
                _ => continue,
            }
        }
        let body = markdown::render(source, body_width, &snapshot.markdown_style);
        let lines = apply_message_prefix(&snapshot.prefixes.assistant, body, true);
        events.push((stream.after, 1, stream.order, BlockKind::Prose, lines));
    }
    for run in &snapshot.runs {
        if run.session != snapshot.boundary.session {
            continue;
        }
        if run.after > 0 && !first_pos.is_some_and(|first| run.after >= first) {
            continue;
        }
        let rows = shell_view::finished_rows(
            &run.shell,
            &run.result.status,
            &run.result.output,
            width,
            snapshot.view.expanded,
        );
        events.push((run.after, 1, run.order, BlockKind::Shell, rows));
    }
    if !tail_rows.is_empty() {
        events.push((last_pos, 2, 0, BlockKind::ToolGroup, tail_rows));
    }
    if !committed_source.is_empty() {
        let body = markdown::render(&committed_source, body_width, &snapshot.markdown_style);
        let lines = apply_message_prefix(&snapshot.prefixes.assistant, body, true);
        events.push((Pos::MAX, 3, 0, BlockKind::Prose, lines));
    }
    events.sort_by_key(|(pos, kind, order, _, _)| (*pos, *kind, *order));

    // Same placement rule as live commits: gap from the previous block,
    // trimmed edges and gutter.
    let prose_drawn_here = snapshot.prefixes.assistant.is_empty();
    let mut previous = snapshot.previous;
    let mut rebuilt: Vec<StyledLine> = Vec::new();
    for (index, (_, tag, _, kind, rows)) in events.into_iter().enumerate() {
        if index > 0 && index % 2_048 == 0 {
            tokio::task::yield_now().await;
        }
        let rust_drawn = kind != BlockKind::Prose || prose_drawn_here;
        // The uncommitted source tail (tag 3) is still streaming: a stage.
        let ends_block = !(kind == BlockKind::Prose && tag == 3);
        rebuilt.extend(place_block(
            &mut previous,
            kind,
            rows,
            snapshot.transcript,
            rust_drawn,
            ends_block,
        ));
    }
    let last_block = previous;
    if rebuilt.len() > budget_rows {
        let drop = rebuilt.len() - budget_rows;
        rebuilt.drain(..drop);
        history_truncated = true;
    }
    if history_truncated && !rebuilt.is_empty() {
        let notice = replay_notice_rows(
            &ReplayNotice {
                session: snapshot.boundary.session.clone(),
                after: 0,
                order: u64::MAX,
                text: OLDER_HISTORY_NOTICE.to_string(),
                level: NoticeLevel::Info,
                owner: None,
                persist: false,
                above_group: false,
                saved: false,
            },
            width,
            0,
        );
        let available = budget_rows.saturating_sub(notice.len());
        if available > 0 {
            if rebuilt.len() > available {
                let drop = rebuilt.len() - available;
                rebuilt.drain(..drop);
            }
            let mut with_notice = notice;
            with_notice.extend(rebuilt);
            rebuilt = with_notice;
        }
    }
    rebuilt.splice(0..0, snapshot.heading.iter().cloned());
    stats.rendered_rows = rebuilt.len();
    stats.truncated = history_truncated;
    (rebuilt, last_block)
}

async fn collect_notice_rows<'a>(
    snapshot: &'a ReplaySnapshot,
    saved_notices: &'a [ReplayNotice],
    host: Option<&Loaded>,
    notice_rows: &HashMap<u64, Option<Vec<StyledLine>>>,
    first_pos: Option<Pos>,
    width: usize,
) -> Vec<(&'a ReplayNotice, Vec<StyledLine>)> {
    let mut notices = Vec::new();
    for notice in &snapshot.notices {
        if notice.session != snapshot.boundary.session {
            continue;
        }
        if notice.after > 0 {
            match first_pos {
                Some(first) if notice.after >= first => {}
                _ => continue,
            }
        }
        // A notifier's rows replace the native ones. Without a notifier, or
        // when it answers nil, the native look draws; no rows hides it.
        let rows = match notice_rows.get(&notice.order) {
            Some(Some(rows)) => rows.clone(),
            _ => replay_notice_rows(notice, width, snapshot.transcript.gutter),
        };
        notices.push((notice, rows));
    }
    // Saved notices come from the session's own records, so a resumed or
    // forked session shows them where they were posted.
    for notice in saved_notices {
        let render = match host {
            Some(loaded) => {
                crate::clients::tui::ui::render_notice(
                    loaded,
                    &snapshot.theme,
                    notice,
                    width,
                    true,
                    snapshot.now_ms,
                )
                .await
                .rows
            }
            None => None,
        };
        let rows =
            render.unwrap_or_else(|| replay_notice_rows(notice, width, snapshot.transcript.gutter));
        notices.push((notice, rows));
    }
    notices.retain(|(_, rows)| !rows.is_empty());
    notices.sort_by_key(|(notice, _)| (notice.after, notice.order));
    notices
}

/// Rows of every session notice as its notifier draws them on replay.
/// `None` means the native look. Diagnostics from a failing notifier are
/// not repeated on replay.
async fn notice_overrides(
    loaded: &Loaded,
    snapshot: &ReplaySnapshot,
) -> HashMap<u64, Option<Vec<StyledLine>>> {
    let mut overrides = HashMap::new();
    for notice in &snapshot.notices {
        if notice.session != snapshot.boundary.session {
            continue;
        }
        let render = crate::clients::tui::ui::render_notice(
            loaded,
            &snapshot.theme,
            notice,
            snapshot.width,
            true,
            snapshot.now_ms,
        )
        .await;
        overrides.insert(notice.order, render.rows);
    }
    overrides
}

/// Notices saved with the session (`mote.notice` records), in the form replay
/// draws. A record's order and anchor are its own position, so the notice
/// sits where it was posted.
pub(super) fn persisted_notices(
    records: &[Record],
    session: Option<&crate::contracts::SessionId>,
) -> Vec<ReplayNotice> {
    records
        .iter()
        .filter_map(|record| {
            let Entry::Extension(ext) = &record.entry else {
                return None;
            };
            if ext.owner != crate::contracts::NOTICE_OWNER
                || ext.kind != crate::contracts::NOTICE_KIND
            {
                return None;
            }
            let text = ext.payload.get("text")?.as_str()?.to_string();
            // A malformed saved level keeps the existing unaccented rendering.
            let level = ext
                .payload
                .get("level")
                .and_then(|level| level.as_str())
                .and_then(NoticeLevel::parse)
                .unwrap_or(NoticeLevel::Info);
            let owner = ext
                .payload
                .get("owner")
                .and_then(|owner| owner.as_str())
                .map(str::to_string);
            let above_group = ext
                .payload
                .get("above_group")
                .and_then(|above| above.as_bool())
                .unwrap_or(false);
            Some(ReplayNotice {
                session: session.cloned(),
                after: record.pos,
                order: record.pos,
                text,
                level,
                owner,
                persist: true,
                above_group,
                saved: true,
            })
        })
        .collect()
}

/// Native rows of one notice: each line wrapped, coloured by its tone. The
/// rows leave room for the `gutter` that placing them adds.
pub(super) fn replay_notice_rows(
    notice: &ReplayNotice,
    width: usize,
    gutter: usize,
) -> Vec<StyledLine> {
    let width = width.saturating_sub(gutter);
    let token = match notice.level {
        NoticeLevel::Info => tokens::TEXT_MUTED,
        NoticeLevel::Warning => tokens::WARNING,
        NoticeLevel::Error => tokens::ERROR,
    };
    notice
        .text
        .split('\n')
        .flat_map(|line| wrap_line(line, width.max(1)))
        .map(|text| StyledLine::new(vec![Span::new(text, Token::new(token))]))
        .collect()
}

/// The calls that [`unresolved_call_positions`] leaves out of the rows.
#[cfg(test)]
fn unresolved_call_positions(
    records: &[Record],
    active_turn: bool,
    open_call_ids: &HashSet<String>,
) -> HashSet<(Pos, usize)> {
    let mut pending: Vec<(String, Pos, usize)> = Vec::new();
    for record in records {
        match &record.entry {
            Entry::Assistant(reply) => {
                for (index, call) in reply.calls.iter().enumerate() {
                    pending.push((call.id.clone(), record.pos, index));
                }
            }
            Entry::Tool(outcome) => {
                if let Some(index) = pending.iter().rposition(|(id, _, _)| id == &outcome.id) {
                    pending.remove(index);
                }
            }
            Entry::User(_) | Entry::Message(_) => pending.clear(),
            // Extension state is not a turn boundary: calls stay open.
            Entry::Extension(_) => {}
        }
    }
    pending
        .into_iter()
        .filter(|(id, _, _)| active_turn || open_call_ids.contains(id))
        .map(|(_, pos, index)| (pos, index))
        .collect()
}
fn record_source_bytes(record: &Record) -> usize {
    match &record.entry {
        Entry::User(text) => text.len(),
        Entry::Message(message) => {
            let shown = message.display.as_ref();
            let shown = shown.and_then(|display| display.body.as_ref());
            message.from.len() + message.text.len() + shown.map_or(0, String::len)
        }
        Entry::Assistant(reply) => {
            reply.text.len()
                + reply.thinking.len()
                + reply
                    .calls
                    .iter()
                    .map(|call| call.id.len() + call.name.len() + call.args.len())
                    .sum::<usize>()
        }
        Entry::Tool(outcome) => {
            outcome.id.len()
                + outcome.content.len()
                + outcome
                    .children
                    .iter()
                    .map(|child| child.id.len() + child.name.len() + child.parent.len())
                    .sum::<usize>()
        }
        Entry::Extension(extension) => {
            extension.owner.len()
                + extension.kind.len()
                + serde_json::to_string(&extension.payload)
                    .map(|payload| payload.len())
                    .unwrap_or(0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clients::port::SessionPort;
    use crate::contracts::UserText;
    use crate::contracts::{
        AgentMessage, ExtensionEntry, InvokeOutcome, NOTICE_KIND, NOTICE_OWNER, Outcome, Page,
        Reply, SessionId, Status, TurnId,
    };
    use crate::extensions::assets::BundledSources;

    #[test]
    fn persisted_notice_levels_use_the_shared_vocabulary_and_malformed_levels_are_info() {
        let levels = [
            Some(serde_json::json!("info")),
            Some(serde_json::json!("warning")),
            Some(serde_json::json!("error")),
            None,
            Some(serde_json::Value::Null),
            Some(serde_json::json!("Warning")),
            Some(serde_json::json!("loud")),
        ];
        let records = levels
            .iter()
            .enumerate()
            .map(|(index, level)| {
                let mut payload = serde_json::json!({"text": format!("notice {index}")});
                if let Some(level) = level {
                    payload["level"] = level.clone();
                }
                Record {
                    pos: index as Pos + 1,
                    entry: Entry::Extension(ExtensionEntry {
                        owner: NOTICE_OWNER.to_string(),
                        kind: NOTICE_KIND.to_string(),
                        payload,
                    }),
                }
            })
            .collect::<Vec<_>>();

        let notices = persisted_notices(&records, None);
        let actual = notices
            .iter()
            .map(|notice| notice.level)
            .collect::<Vec<_>>();
        assert_eq!(
            actual,
            [
                NoticeLevel::Info,
                NoticeLevel::Warning,
                NoticeLevel::Error,
                NoticeLevel::Info,
                NoticeLevel::Info,
                NoticeLevel::Info,
                NoticeLevel::Info,
            ]
        );
    }

    struct PageOnlyPort(Vec<Record>);

    impl SessionPort for PageOnlyPort {
        fn attach(
            &self,
        ) -> crate::contracts::Pending<'_, ResultOf<crate::clients::port::Attached>> {
            panic!("no attach in replay unit test")
        }

        fn page(
            &self,
            _session: Option<SessionId>,
            through: Pos,
            cursor: Pos,
            limit: usize,
        ) -> crate::contracts::Pending<'_, ResultOf<Page>> {
            let limit = limit.min(MAX_PAGE_ENTRIES);
            let records: Vec<Record> = self
                .0
                .iter()
                .filter(|record| record.pos >= cursor && record.pos <= through)
                .take(limit)
                .cloned()
                .collect();
            let next = records
                .last()
                .filter(|record| record.pos < through)
                .map(|record| record.pos + 1);
            Box::pin(async move { Ok(Page { records, next }) })
        }

        fn invoke(
            &self,
            _name: &str,
            _arguments: Vec<String>,
        ) -> crate::contracts::Pending<'_, ResultOf<InvokeOutcome>> {
            panic!("no invoke")
        }

        fn command_definitions(
            &self,
        ) -> crate::contracts::Pending<'_, ResultOf<Vec<crate::commands::CommandDefinition>>>
        {
            panic!("no commands")
        }

        fn complete_argument(
            &self,
            _name: &str,
            _prefix: &str,
            _preceding: Vec<String>,
        ) -> crate::contracts::Pending<'_, ResultOf<Vec<String>>> {
            panic!("no completion")
        }

        fn ui_command(
            &self,
            _name: &str,
            _arguments: Vec<String>,
            _draft: String,
        ) -> crate::contracts::Pending<'_, ResultOf<Option<String>>> {
            panic!("no ui command")
        }

        fn prompt(
            &self,
            _text: UserText,
        ) -> crate::contracts::Pending<'_, ResultOf<crate::contracts::ControlReply>> {
            panic!("no prompt")
        }

        fn steer(
            &self,
            _turn: TurnId,
            _text: UserText,
        ) -> crate::contracts::Pending<'_, ResultOf<crate::contracts::ControlReply>> {
            panic!("no steer")
        }

        fn followup(
            &self,
            _text: UserText,
        ) -> crate::contracts::Pending<'_, ResultOf<crate::contracts::ControlReply>> {
            panic!("no followup")
        }

        fn interrupt(
            &self,
            _turn: TurnId,
        ) -> crate::contracts::Pending<'_, ResultOf<crate::contracts::ControlReply>> {
            panic!("no interrupt")
        }

        fn resume_followups(&self) -> crate::contracts::Pending<'_, ResultOf<()>> {
            panic!("no resume followups")
        }
    }

    fn push_record(records: &mut Vec<Record>, entry: Entry) -> Pos {
        let pos = records.len() as Pos + 1;
        records.push(Record { pos, entry });
        pos
    }

    fn reply(text: &str, thinking: &str, calls: Vec<Call>) -> Entry {
        Entry::Assistant(Reply {
            thinking: thinking.to_string(),
            sources: Vec::new(),
            effort: None,
            replay: None,
            usage: None,
            metadata: None,
            text: text.to_string(),
            calls,
        })
    }

    fn rich_records() -> Vec<Record> {
        let mut records = Vec::new();
        for turn in 0..8u32 {
            push_record(
                &mut records,
                Entry::User(format!("turn {turn} question").into()),
            );
            push_record(
                &mut records,
                reply(
                    &format!("step prose {turn}"),
                    &format!("plan {turn}"),
                    vec![
                        Call {
                            id: format!("dup-{turn}"),
                            name: "read".to_string(),
                            args: format!(r#"{{"path":"a{turn}"}}"#),
                        },
                        Call {
                            id: format!("open-{turn}"),
                            name: "read".to_string(),
                            args: format!(r#"{{"path":"b{turn}"}}"#),
                        },
                    ],
                ),
            );
            push_record(
                &mut records,
                Entry::Extension(ExtensionEntry {
                    owner: "fixture.hidden".to_string(),
                    kind: "state".to_string(),
                    payload: serde_json::json!({"n": turn}),
                }),
            );
            push_record(
                &mut records,
                Entry::Tool(Outcome::new(
                    format!("dup-{turn}"),
                    Status::Succeeded,
                    format!("out a {turn}"),
                )),
            );
            // Leave `open-{turn}` unresolved only for the last turn; earlier
            // ones get outcomes after a notice.
            if turn < 7 {
                push_record(
                    &mut records,
                    Entry::Tool(Outcome::new(
                        format!("open-{turn}"),
                        Status::Succeeded,
                        format!("out b {turn}"),
                    )),
                );
            }
            push_record(
                &mut records,
                Entry::Extension(ExtensionEntry {
                    owner: NOTICE_OWNER.to_string(),
                    kind: NOTICE_KIND.to_string(),
                    payload: serde_json::json!({
                        "text": format!("saved note {turn}"), "level": "info", "above_group": turn % 2 == 0,
                    }),
                }),
            );
            if turn % 2 == 1 {
                push_record(
                    &mut records,
                    Entry::Message(AgentMessage {
                        from: "fixture".to_string(),
                        text: format!("agent message {turn}\nbody line"),
                        display: None,
                    }),
                );
            }
            push_record(
                &mut records,
                reply(&format!("answer {turn}"), "", Vec::new()),
            );
        }
        // One wide group spanning several 64-record fetch windows.
        let calls: Vec<Call> = (0..150)
            .map(|i| Call {
                id: format!("wide-{i}"),
                name: "read".to_string(),
                args: format!(r#"{{"path":"wide-{i}"}}"#),
            })
            .collect();
        push_record(&mut records, reply("", "", calls));
        for i in 0..150 {
            push_record(
                &mut records,
                Entry::Tool(Outcome::new(
                    format!("wide-{i}"),
                    Status::Succeeded,
                    format!("wide out {i}"),
                )),
            );
        }
        push_record(&mut records, Entry::User("after wide".into()));
        push_record(
            &mut records,
            reply(
                "",
                "",
                vec![Call {
                    id: "live-open".to_string(),
                    name: "read".to_string(),
                    args: r#"{"path":"live"}"#.to_string(),
                }],
            ),
        );
        records
    }

    fn make_snapshot(
        through: Pos,
        open_call_ids: HashSet<String>,
        expanded: bool,
        thinking_visible: bool,
        history: HistoryDepth,
    ) -> ReplaySnapshot {
        ReplaySnapshot {
            boundary: TranscriptBoundary {
                session: Some("unit-session".to_string()),
                through,
                preview: None,
                committed_source_offset: 0,
                source_revision: 0,
            },
            theme: String::new(),
            previous: Some(BlockKind::Prose),
            now_ms: 12,
            width: 72,
            active_turn: true,
            open_call_ids,
            source_truncated: false,
            markdown_style: MarkdownStyle::default(),
            prefixes: MessagePrefixes::default(),
            transcript: TranscriptStyle { gap: 2, gutter: 3 },
            thinking_prefix: vec![StyledLine::plain("thinking: ")],
            committed_preview_source: "committed tail paragraph\n\nsecond line".to_string(),
            notices: vec![
                ReplayNotice {
                    session: Some("unit-session".to_string()),
                    after: 5,
                    order: 1,
                    text: "transient note".to_string(),
                    level: NoticeLevel::Info,
                    owner: None,
                    persist: false,
                    above_group: false,
                    saved: false,
                },
                ReplayNotice {
                    session: Some("unit-session".to_string()),
                    after: 9,
                    order: 2,
                    text: "above group transient".to_string(),
                    level: NoticeLevel::Warning,
                    owner: None,
                    persist: false,
                    above_group: true,
                    saved: false,
                },
            ],
            streams: vec![ReplayStream {
                session: Some("unit-session".to_string()),
                after: 12,
                order: 3,
                source: "abandoned stream paragraph".to_string(),
            }],
            runs: Vec::new(),
            view: ReplayView {
                expanded,
                thinking_visible,
                history,
            },
            heading: vec![StyledLine::plain("shown heading")],
        }
    }

    async fn reference_for_records(
        snapshot: &ReplaySnapshot,
        records: &[Record],
        history_truncated: bool,
        host: Option<&Arc<Loaded>>,
    ) -> (Vec<StyledLine>, Option<BlockKind>, Vec<Call>) {
        let notice_rows = match host {
            Some(loaded) => notice_overrides(loaded, snapshot).await,
            None => HashMap::new(),
        };
        let selected_streams: Vec<(ReplayStream, String)> = snapshot
            .streams
            .iter()
            .map(|stream| (stream.clone(), stream.source.clone()))
            .collect();
        let mut all_breaks: BTreeSet<Pos> = replay_breaks(snapshot, &selected_streams)
            .into_iter()
            .collect();
        for record in records {
            if is_saved_notice_break(record) {
                all_breaks.insert(record.pos);
            }
        }
        let mut tracker = UnresolvedTracker::default();
        for record in records.iter().rev() {
            tracker.push_record(record, snapshot.active_turn, &snapshot.open_call_ids);
        }
        let output = render_segment(
            snapshot,
            records,
            &all_breaks,
            &tracker.suppressed,
            records.iter().map(record_source_bytes).sum(),
            None,
            host.map(Arc::as_ref),
        )
        .await;
        let committed_source = bounded_suffix(
            &snapshot.committed_preview_source,
            snapshot.view.budget().source_bytes,
        );
        let mut stats = ReplayStats::default();
        let (rows, last_block) = assemble_replay(
            snapshot,
            vec![output],
            committed_source,
            &selected_streams,
            host.map(Arc::as_ref),
            &notice_rows,
            history_truncated,
            &mut stats,
        )
        .await;
        (rows, last_block, tracker.open_calls.into_values().collect())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn segmented_batches_match_single_segment_reference() {
        let records = rich_records();
        let through = records.len() as Pos;
        let specs = BundledSources::embedded_only().specs_for(&[
            "bundled.theme.default-dark",
            "bundled.theme.default-light",
            "bundled.theme.terminal",
        ]);
        let mut specs = specs;
        specs.push((
            "unit.replay-look".to_string(),
            r#"return { setup = function()
                mote.ui.register_tool_group(function(ctx)
                    local items = {}
                    for _, c in ipairs(ctx.calls) do
                        items[#items+1] = c.argument .. "=" .. tostring(c.status)
                    end
                    return { "G:" .. table.concat(items, ";") }
                end)
                mote.ui.register_notice(function(n)
                    return { lines = { "NOTE> " .. n.text, "second notice line" } }
                end)
            end }"#
                .to_string(),
        ));
        let host = Arc::new(
            crate::extensions::host::load_with_home(None, specs, None)
                .await
                .expect("unit host loads"),
        );

        for (expanded, thinking_visible, history, slice_records, expected_truncated) in [
            (false, false, HistoryDepth::All, None, false),
            (false, true, HistoryDepth::All, None, false),
            (true, false, HistoryDepth::All, None, false),
            (true, true, HistoryDepth::All, None, false),
            (
                false,
                false,
                HistoryDepth::Records(137),
                Some(137usize),
                true,
            ),
            (true, true, HistoryDepth::Records(61), Some(61usize), true),
        ] {
            let snapshot = make_snapshot(
                through,
                HashSet::from(["live-open".to_string()]),
                expanded,
                thinking_visible,
                history,
            );
            let mut stats = ReplayStats::default();
            let got = replay_inner(
                Arc::new(PageOnlyPort(records.clone())),
                Some(host.clone()),
                &snapshot,
                &mut stats,
            )
            .await
            .expect("pipeline succeeds");
            let selected: Vec<Record> = match slice_records {
                Some(n) => records[records.len() - n..].to_vec(),
                None => records.clone(),
            };
            let reference =
                reference_for_records(&snapshot, &selected, expected_truncated, Some(&host)).await;
            assert_eq!(
                got.0, reference.0,
                "rows differ for expanded={expanded} thinking={thinking_visible} history={history:?}"
            );
            assert_eq!(got.1, reference.1, "last_block differs");
            assert_eq!(got.2, reference.2, "open_calls differ");
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn fallback_segment_cuts_match_single_segment_reference_for_prose() {
        let mut records = Vec::new();
        for index in 0..2_600 {
            push_record(
                &mut records,
                reply(&format!("prose line {index}"), "", Vec::new()),
            );
        }
        let through = records.len() as Pos;
        let snapshot = make_snapshot(through, HashSet::new(), false, false, HistoryDepth::All);
        let mut stats = ReplayStats::default();
        let got = replay_inner(
            Arc::new(PageOnlyPort(records.clone())),
            None,
            &snapshot,
            &mut stats,
        )
        .await
        .expect("pipeline succeeds");
        let reference = reference_for_records(&snapshot, &records, false, None).await;
        assert_eq!(got.0, reference.0);
        assert_eq!(got.1, reference.1);
        assert_eq!(got.2, reference.2);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn prose_separated_groups_without_users_match_single_segment_reference() {
        for prose_on_first_call in [false, true] {
            let mut records = Vec::new();
            for group in 0..30u32 {
                for call_index in 0..4 {
                    let id = format!("g{group}-c{call_index}");
                    let text = if prose_on_first_call && call_index == 0 {
                        format!("lead {group}")
                    } else {
                        String::new()
                    };
                    push_record(
                        &mut records,
                        reply(
                            &text,
                            "",
                            vec![Call {
                                id: id.clone(),
                                name: "read".to_string(),
                                args: format!(r#"{{"path":"{id}"}}"#),
                            }],
                        ),
                    );
                    push_record(
                        &mut records,
                        Entry::Tool(Outcome::new(
                            id,
                            Status::Succeeded,
                            format!("out {group} {call_index}"),
                        )),
                    );
                    if !prose_on_first_call && call_index == 3 {
                        push_record(
                            &mut records,
                            reply(&format!("boundary {group}"), "", Vec::new()),
                        );
                    }
                }
                if group % 3 == 1 {
                    push_record(
                        &mut records,
                        Entry::Extension(ExtensionEntry {
                            owner: NOTICE_OWNER.to_string(),
                            kind: NOTICE_KIND.to_string(),
                            payload: serde_json::json!({
                                "text": format!("note {group}"), "level": "info", "above_group": true,
                            }),
                        }),
                    );
                }
            }
            let through = records.len() as Pos;
            let host =
                crate::extensions::host::load_with_home(None, Vec::<(String, String)>::new(), None)
                    .await
                    .expect("plain host");
            let host = Arc::new(host);
            for expanded in [false, true] {
                let snapshot =
                    make_snapshot(through, HashSet::new(), expanded, false, HistoryDepth::All);
                let mut stats = ReplayStats::default();
                let got = replay_inner(
                    Arc::new(PageOnlyPort(records.clone())),
                    Some(host.clone()),
                    &snapshot,
                    &mut stats,
                )
                .await
                .expect("pipeline succeeds");
                let reference =
                    reference_for_records(&snapshot, &records, false, Some(&host)).await;
                assert_eq!(
                    got, reference,
                    "prose_on_first_call={prose_on_first_call} expanded={expanded}"
                );
            }
        }
    }

    #[test]
    fn unresolved_tracker_matches_forward_reference() {
        let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for trial in 0..300 {
            let active_turn = trial % 2 == 0;
            let open_ids: HashSet<String> =
                ["a".to_string(), "c".to_string()].into_iter().collect();
            let mut records = Vec::new();
            for pos in 1..=160u64 {
                let entry = match next() % 10 {
                    0 => Entry::User(format!("u{pos}").into()),
                    1 => Entry::Message(AgentMessage {
                        from: "fixture".to_string(),
                        text: format!("m{pos}"),
                        display: None,
                    }),
                    2 => Entry::Extension(ExtensionEntry {
                        owner: "fixture".to_string(),
                        kind: "state".to_string(),
                        payload: serde_json::json!({}),
                    }),
                    3..=5 => {
                        let id = ["a", "b", "c"][next() as usize % 3];
                        Entry::Tool(Outcome::new(id, Status::Succeeded, "out"))
                    }
                    _ => {
                        let count = next() % 4;
                        let calls = (0..count)
                            .map(|_| Call {
                                id: ["a", "b", "c", "d"][next() as usize % 4].to_string(),
                                name: "read".to_string(),
                                args: "{}".to_string(),
                            })
                            .collect();
                        Entry::Assistant(Reply {
                            thinking: String::new(),
                            sources: Vec::new(),
                            effort: None,
                            replay: None,
                            usage: None,
                            metadata: None,
                            text: String::new(),
                            calls,
                        })
                    }
                };
                records.push(Record { pos, entry });
            }
            let expected_positions: HashSet<(Pos, usize)> =
                unresolved_call_positions(&records, active_turn, &open_ids);
            let mut expected_keys: Vec<(Pos, usize)> = expected_positions.iter().copied().collect();
            expected_keys.sort_unstable();
            let mut expected_open = Vec::new();
            for (pos, index) in &expected_keys {
                if let Some(Entry::Assistant(reply)) =
                    records.get((*pos - 1) as usize).map(|r| &r.entry)
                {
                    expected_open.push(reply.calls[*index].clone());
                }
            }

            let mut tracker = UnresolvedTracker::default();
            for record in records.iter().rev() {
                tracker.push_record(record, active_turn, &open_ids);
            }
            assert_eq!(tracker.suppressed, expected_positions);
            assert_eq!(
                tracker.open_calls.into_values().collect::<Vec<_>>(),
                expected_open
            );
        }
    }
}
