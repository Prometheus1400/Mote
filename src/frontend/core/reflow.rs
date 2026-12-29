//! Source-backed transcript replay for Phase 9B.
//!
//! The retained transcript is rendered from accepted session records (plus
//! the committed streaming source prefix), not from previously wrapped rows.
//! Reads run newest-to-oldest through the bounded page API and stop at the
//! source-byte, page and display-row budgets. Older history remains available
//! through `/history <n|all>` (or Ctrl+O for expanded output), which the leading notice names.
//!
//! The backward newest-tail policy and the leading notice reserve rows from
//! the display-row cap are adapted from OpenAI Codex
//! `codex-rs/tui/src/app/resize_reflow.rs` at commit
//! `16dc7ef1e1e334790a685683969d64c4190d66e7` (Apache-2.0; attribution in
//! `third_party/codex/NOTICE`). Local changes: reads Mote's paged `Record`
//! source instead of `HistoryCell`s, accounts for retained source bytes and
//! page reads, renders through Mote's Markdown/tool/group hooks, suppresses
//! unresolved live calls in an active turn, and appends Mote-only lifecycle
//! notices.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::sync::Arc;
use std::time::Instant;

use super::shell::LocalRun;
use super::{
    HistoryDepth, REPLAY_NOTICE_BYTE_BUDGET, REPLAY_NOTICE_LIMIT, ReplayNotice, ReplayNoticeTone,
    ReplayStats, ReplayStream, ReplayView, TRANSCRIPT_STREAM_BYTE_BUDGET, TranscriptBoundary,
    TranscriptReplay, bounded_suffix, record_block_kind,
};
use crate::contracts::{Call, Entry, Fault, MAX_PAGE_ENTRIES, Pos, Record, ResultOf};
use crate::extensions::host::Loaded;
use crate::terminal::frontend::render::markdown::{self, MarkdownStyle};
use crate::terminal::frontend::render::{
    MessagePrefixes, apply_message_prefix, message_body_width, render_record_styled_with_style,
    render_thinking, wrap_line,
};
use crate::terminal::frontend::session_port::SessionPort;
use crate::terminal::frontend::shell_view;
use crate::terminal::frontend::spacing::{BlockKind, TranscriptStyle, place_block};
use crate::terminal::frontend::styled::{Span, StyledLine, Token, tokens};
use crate::terminal::frontend::tool_presentation::{
    ToolHistorySummaryState, render_record_without_calls,
};
use crate::user_shell::ShellRecord;

/// Names the action that shows more. Stays one short line at any width.
fn older_history_notice(record_capped: bool) -> String {
    if record_capped {
        format!(
            "older messages hidden · /history <n> or /history all (capped at {} records)",
            super::HISTORY_ALL_RECORD_CAP
        )
    } else {
        "older messages hidden · /history <n> or /history all".to_string()
    }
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

// Keep the explicit `+ Send`: the replay future is boxed as `dyn Future + Send`.
#[allow(clippy::manual_async_fn)]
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

async fn replay_inner<P: SessionPort + 'static>(
    port: Arc<P>,
    host: Option<Arc<Loaded>>,
    snapshot: &ReplaySnapshot,
    stats: &mut ReplayStats,
) -> ResultOf<(Vec<StyledLine>, Option<BlockKind>, Vec<Call>)> {
    let width = snapshot.width.max(1);
    let boundary = &snapshot.boundary;
    let budget = snapshot.view.budget();
    let page_budget = budget.rows.div_ceil(MAX_PAGE_ENTRIES) + 1;
    let notice_rows = match host.as_deref() {
        Some(loaded) => notice_overrides(loaded, snapshot).await,
        None => HashMap::new(),
    };

    // The committed preview is the newest source; keep its tail within the
    // same byte budget before spending the rest on accepted records. Core
    // already bounds the captured snapshot before cloning; keep this sink
    // boundary defensive for other callers.
    let committed_source = bounded_suffix(&snapshot.committed_preview_source, budget.source_bytes);
    let source_bytes = committed_source.len();
    let mut retained_bytes = source_bytes;
    let mut remaining = budget.source_bytes.saturating_sub(retained_bytes);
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
    stats.peak_retained_bytes = retained_bytes + stream_retained_bytes;

    let mut retained: BTreeMap<Pos, Record> = BTreeMap::new();
    let mut cursor = boundary.through;
    let mut exhausted = cursor == 0;
    let mut stop = remaining == 0;
    if stop && cursor > 0 {
        history_truncated = true;
    }

    let capacity_rows = budget.rows;
    let mut raw_rows: Vec<StyledLine> = Vec::new();
    let mut raw_last: Option<BlockKind> = None;
    let mut rendered_count: Option<usize> = None;
    let mut record_capped = false;
    let mut pages_to_fetch = 1usize;
    let mut page_hint: Option<usize> = None;
    let mut tool_summary = host.as_ref().map(|_| {
        let mut summary = ToolHistorySummaryState::new()
            .with_gap(snapshot.transcript.gap)
            .with_expanded(snapshot.view.expanded);
        summary.set_thinking_visible(snapshot.view.thinking_visible);
        summary.preserve_header_cache();
        summary
    });

    loop {
        if !stop && !exhausted && cursor > 0 && stats.pages_read < page_budget {
            let mut windows = 0usize;
            while windows < pages_to_fetch
                && !stop
                && !exhausted
                && cursor > 0
                && stats.pages_read < page_budget
            {
                let fetched = fetch_window(
                    port.as_ref(),
                    boundary,
                    cursor,
                    stats,
                    &mut page_hint,
                    page_budget,
                )
                .await?;
                windows += 1;
                if fetched.page_budget_exhausted {
                    history_truncated = true;
                    stop = true;
                    break;
                }
                for mut record in fetched.records.into_iter().rev() {
                    if record.pos == 0
                        || record.pos > boundary.through
                        || record.pos > cursor
                        || retained.contains_key(&record.pos)
                    {
                        continue;
                    }
                    if retained.len() >= budget.records {
                        // Only `/history` sets a record cap; the notice says so.
                        record_capped = true;
                        history_truncated = true;
                        stop = true;
                        break;
                    }
                    if !snapshot.view.thinking_visible
                        && let Entry::Assistant(reply) = &mut record.entry
                    {
                        reply.thinking = String::new();
                    }
                    let bytes = record_source_bytes(&record);
                    if bytes > remaining {
                        if retained.is_empty()
                            && let Some(fitted) = fit_record(record, remaining)
                        {
                            let used = record_source_bytes(&fitted);
                            remaining -= used;
                            retained_bytes += used;
                            stats.peak_retained_bytes = stats
                                .peak_retained_bytes
                                .max(retained_bytes + stream_retained_bytes);
                            retained.insert(fitted.pos, fitted);
                        }
                        history_truncated = true;
                        stop = true;
                        break;
                    }
                    remaining -= bytes;
                    retained_bytes += bytes;
                    stats.peak_retained_bytes = stats
                        .peak_retained_bytes
                        .max(retained_bytes + stream_retained_bytes);
                    retained.insert(record.pos, record);
                }
                cursor = fetched.next_cursor;
                if cursor == 0 {
                    exhausted = true;
                }
            }
        }

        if rendered_count != Some(retained.len()) || rendered_count.is_none() {
            let records: Vec<Record> = retained.values().cloned().collect();
            (raw_rows, raw_last) = render_replay_rows(
                snapshot,
                &records,
                &selected_streams,
                &committed_source,
                host.as_deref(),
                &notice_rows,
                tool_summary.as_mut(),
            )
            .await;
            rendered_count = Some(retained.len());
        }
        stats.retained_records = retained.len();
        stats.retained_source_bytes = retained_bytes + stream_retained_bytes;

        // Stop pulling older records as soon as the current newest tail can
        // fill the display budget. Dense outputs thus avoid laying out whole
        // pages of older history that trimming would discard.
        if raw_rows.len() >= capacity_rows && cursor > 0 && !exhausted {
            history_truncated = true;
            break;
        }
        if stop || exhausted || cursor == 0 {
            if !exhausted && cursor > 0 {
                history_truncated = true;
            }
            break;
        }
        if stats.pages_read >= page_budget {
            history_truncated = true;
            break;
        }

        // Estimate the next batch from measured rows per retained record so
        // short/dense pages fill the tail without reading far past it.
        let records = retained.len().max(1);
        let average_rows = (raw_rows.len() / records).max(1);
        let missing = capacity_rows.saturating_sub(raw_rows.len()).max(1);
        let need_records = missing.div_ceil(average_rows).max(1);
        let remaining_pages = page_budget.saturating_sub(stats.pages_read);
        if remaining_pages == 0 {
            history_truncated = true;
            break;
        }
        pages_to_fetch = need_records
            .div_ceil(MAX_PAGE_ENTRIES)
            .clamp(1, remaining_pages);
    }

    stats.retained_records = retained.len();
    stats.retained_source_bytes = retained_bytes + stream_retained_bytes;

    let last_block = raw_last;
    let mut rebuilt = raw_rows;
    if rebuilt.len() > budget.rows {
        let drop = rebuilt.len() - budget.rows;
        rebuilt.drain(..drop);
        history_truncated = true;
    }
    if history_truncated && !rebuilt.is_empty() {
        let notice = replay_notice_rows(
            &ReplayNotice {
                session: boundary.session.clone(),
                after: 0,
                order: u64::MAX,
                text: older_history_notice(
                    record_capped && snapshot.view.history == HistoryDepth::All,
                ),
                tone: ReplayNoticeTone::Muted,
                owner: None,
                persist: false,
                above_group: false,
                saved: false,
            },
            width,
            0,
        );
        let available = budget.rows.saturating_sub(notice.len());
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
    let records: Vec<Record> = retained.into_values().collect();
    let open_calls = open_calls(&records, snapshot);
    Ok((rebuilt, last_block, open_calls))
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
async fn render_replay_rows(
    snapshot: &ReplaySnapshot,
    records: &[Record],
    selected_streams: &[(ReplayStream, String)],
    committed_source: &str,
    host: Option<&Loaded>,
    notice_rows: &HashMap<u64, Option<Vec<StyledLine>>>,
    summary: Option<&mut ToolHistorySummaryState>,
) -> (Vec<StyledLine>, Option<BlockKind>) {
    let width = snapshot.width.max(1);
    // Calls still open in the session live in the streaming/group tracker.
    // Suppress only the trailing unresolved occurrence of an open call id;
    // an earlier turn may have used the same id and already resolved it.
    let suppressed =
        unresolved_call_positions(records, snapshot.active_turn, &snapshot.open_call_ids);
    let filtered_records: Vec<Record> = if suppressed.is_empty() {
        records.to_vec()
    } else {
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
            .collect()
    };

    // Saved notices come from the session's own records, so a resumed or
    // forked session shows them where they were posted.
    let saved_notices = persisted_notices(records, snapshot.boundary.session.clone());
    // A group of calls stops at anything printed between them. A notice
    // posted while it was open was printed above it, and stops nothing.
    let mut breaks: Vec<Pos> = snapshot
        .notices
        .iter()
        .filter(|notice| notice.session == snapshot.boundary.session)
        .chain(&saved_notices)
        .filter(|notice| !notice.above_group)
        .map(|notice| notice.after)
        .collect();
    breaks.extend(selected_streams.iter().map(|(stream, _)| stream.after));
    breaks.extend(snapshot.runs.iter().map(|run| run.after));

    let mut rows_by_pos: BTreeMap<Pos, Vec<StyledLine>> = BTreeMap::new();
    let mut tail_rows = Vec::new();
    if let (Some(loaded), Some(summary)) = (host, summary) {
        summary.clear_pending_calls();
        let blocks = summary
            .render_page_styled_with_breaks(
                loaded,
                &filtered_records,
                width,
                &snapshot.markdown_style,
                &snapshot.prefixes,
                &breaks,
            )
            .await;
        for block in blocks {
            rows_by_pos.insert(block.pos, block.rows);
        }
        if snapshot.active_turn {
            // Pending calls belong to the live tracker, not historical rows.
            let _ = summary.drain_pending_calls();
        } else {
            tail_rows = summary.finish_styled(loaded, width).await;
        }
    } else {
        for record in &filtered_records {
            rows_by_pos.insert(
                record.pos,
                render_record_styled_with_style(
                    record,
                    width,
                    &snapshot.markdown_style,
                    &snapshot.prefixes,
                ),
            );
        }
    }

    let first_pos = records.first().map(|record| record.pos);
    let last_pos = records.last().map(|record| record.pos).unwrap_or(0);
    // Every notice, in the order posted: unsaved ones with the rows their
    // notifier drew, then saved ones.
    let mut notices: Vec<(&ReplayNotice, Vec<StyledLine>)> = Vec::new();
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
    for notice in &saved_notices {
        let render = match host {
            Some(loaded) => {
                crate::terminal::frontend::ui::render_notice(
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

    let mut events: Vec<KeyedRows> = Vec::new();
    // Notices that go above a group, by the record with its first call.
    let mut above: BTreeMap<Pos, Vec<KeyedRows>> = BTreeMap::new();
    for (notice, rows) in notices {
        let start = notice.above_group.then(|| {
            group_start(
                records,
                notice.after,
                &breaks,
                snapshot.view.thinking_visible,
            )
        });
        match start.flatten() {
            Some(pos) => {
                let rows = (pos, 0, pos, BlockKind::Notice, rows);
                above.entry(pos).or_default().push(rows);
            }
            None => events.push((notice.after, 1, notice.order, BlockKind::Notice, rows)),
        }
    }
    for record in records {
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
            events.push((record.pos, 0, record.pos, BlockKind::Thinking, rows));
        }
        let rows = rows_by_pos.remove(&record.pos).unwrap_or_default();
        // An assistant record with text and calls is two blocks: its prose
        // rows come first, then the call rows that the summary appends.
        let prose_rows = match &record.entry {
            Entry::Assistant(reply) if !reply.text.trim().is_empty() && !reply.calls.is_empty() => {
                render_record_without_calls(
                    record,
                    width,
                    &snapshot.markdown_style,
                    &snapshot.prefixes,
                )
                .len()
            }
            _ => 0,
        };
        let notices_above = above.remove(&record.pos).unwrap_or_default();
        if prose_rows > 0 && prose_rows < rows.len() {
            let mut rows = rows;
            let calls = rows.split_off(prose_rows);
            events.push((record.pos, 0, record.pos, BlockKind::Prose, rows));
            events.extend(notices_above);
            events.push((record.pos, 0, record.pos, BlockKind::ToolGroup, calls));
        } else {
            // A `!` run's block follows the expanded view like a tool call.
            let rows = shell_view::record_rows(&record.entry, width, snapshot.view.expanded)
                .unwrap_or(rows);
            let drawn = (record.pos, 0, record.pos, record_block_kind(record), rows);
            // With nothing but text here, the group's rows are elsewhere.
            if prose_rows > 0 {
                events.push(drawn);
                events.extend(notices_above);
            } else {
                events.extend(notices_above);
                events.push(drawn);
            }
        }
    }
    for (stream, source) in selected_streams {
        if stream.after > 0 {
            match first_pos {
                Some(first) if stream.after >= first => {}
                _ => continue,
            }
        }
        let body_width = message_body_width(width, &snapshot.prefixes.assistant);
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
        let body_width = message_body_width(width, &snapshot.prefixes.assistant);
        let body = markdown::render(committed_source, body_width, &snapshot.markdown_style);
        let lines = apply_message_prefix(&snapshot.prefixes.assistant, body, true);
        events.push((Pos::MAX, 3, 0, BlockKind::Prose, lines));
    }
    events.sort_by_key(|(pos, kind, order, _, _)| (*pos, *kind, *order));

    // Same placement rule as live commits: gap from the previous block,
    // trimmed edges and gutter.
    let prose_drawn_here = snapshot.prefixes.assistant.is_empty();
    let mut previous = snapshot.previous;
    let mut rebuilt: Vec<StyledLine> = Vec::new();
    for (_, tag, _, kind, rows) in events {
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
    (rebuilt, previous)
}

/// The record that holds the first call of the group open after position
/// `after`, or `None` when no group is open there. What ends a group is what
/// ends one in [`ToolHistorySummaryState`].
fn group_start(
    records: &[Record],
    after: Pos,
    breaks: &[Pos],
    thinking_visible: bool,
) -> Option<Pos> {
    let split = breaks.iter().copied().filter(|&at| at < after).max();
    let mut start = None;
    for record in records {
        if record.pos > after || split.is_some_and(|split| record.pos <= split) {
            continue;
        }
        match &record.entry {
            Entry::User(_) | Entry::Message(_) => start = None,
            Entry::Assistant(reply) => {
                if !reply.text.trim().is_empty()
                    || (thinking_visible && !reply.thinking.trim().is_empty())
                {
                    start = None;
                }
                if !reply.calls.is_empty() {
                    start.get_or_insert(record.pos);
                }
            }
            Entry::Tool(_) | Entry::Extension(_) => {}
        }
    }
    start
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
        let render = crate::terminal::frontend::ui::render_notice(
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
    session: Option<crate::contracts::SessionId>,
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
            let tone = match ext.payload.get("level").and_then(|level| level.as_str()) {
                Some("warning") => ReplayNoticeTone::Warning,
                Some("error") => ReplayNoticeTone::Error,
                _ => ReplayNoticeTone::Muted,
            };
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
                session: session.clone(),
                after: record.pos,
                order: record.pos,
                text,
                tone,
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
    let token = match notice.tone {
        ReplayNoticeTone::Muted => tokens::TEXT_MUTED,
        ReplayNoticeTone::Warning => tokens::WARNING,
        ReplayNoticeTone::Error => tokens::ERROR,
    };
    notice
        .text
        .split('\n')
        .flat_map(|line| wrap_line(line, width.max(1)))
        .map(|text| StyledLine::new(vec![Span::new(text, Token::new(token))]))
        .collect()
}

/// The calls that [`unresolved_call_positions`] leaves out of the rows.
fn open_calls(records: &[Record], snapshot: &ReplaySnapshot) -> Vec<Call> {
    let open = unresolved_call_positions(records, snapshot.active_turn, &snapshot.open_call_ids);
    records
        .iter()
        .filter_map(|record| match &record.entry {
            Entry::Assistant(reply) => Some((record.pos, &reply.calls)),
            _ => None,
        })
        .flat_map(|(pos, calls)| {
            let open = &open;
            calls
                .iter()
                .enumerate()
                .filter(move |&(index, _)| open.contains(&(pos, index)))
                .map(|(_, call)| call.clone())
        })
        .collect()
}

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

fn fit_record(mut record: Record, budget: usize) -> Option<Record> {
    if budget == 0 {
        return None;
    }
    if record_source_bytes(&record) <= budget {
        return Some(record);
    }
    if let Some(mut run) = ShellRecord::from_entry(&record.entry) {
        // Keep the end of the output, not a cut-off payload.
        let output = std::mem::take(&mut run.output);
        let mut keep = output.len();
        loop {
            keep /= 2;
            run.output = bounded_suffix(&output, keep);
            record.entry = run.entry();
            if record_source_bytes(&record) <= budget {
                return Some(record);
            }
            if keep == 0 {
                return None;
            }
        }
    }
    match &mut record.entry {
        Entry::User(text) => {
            *text = bounded_suffix(text, budget);
        }
        Entry::Message(message) => {
            message.text = bounded_suffix(&message.text, budget);
            if let Some(body) = message.display.as_mut().and_then(|d| d.body.as_mut()) {
                *body = bounded_suffix(body, budget.saturating_sub(message.text.len()));
            }
        }
        Entry::Assistant(reply) => {
            let calls_bytes: usize = reply
                .calls
                .iter()
                .map(|call| call.id.len() + call.name.len() + call.args.len())
                .sum();
            if calls_bytes >= budget {
                reply.calls.clear();
                reply.text = bounded_suffix(&reply.text, budget);
            } else {
                reply.text = bounded_suffix(&reply.text, budget - calls_bytes);
            }
            let remaining = budget.saturating_sub(calls_bytes + reply.text.len());
            reply.thinking = bounded_suffix(&reply.thinking, remaining);
        }
        Entry::Tool(outcome) => {
            let children_bytes: usize = outcome
                .children
                .iter()
                .map(|child| child.id.len() + child.name.len() + child.parent.len())
                .sum();
            if outcome.id.len() + children_bytes >= budget {
                outcome.children.clear();
                let available = budget.saturating_sub(outcome.id.len());
                outcome.content = bounded_suffix(&outcome.content, available);
            } else {
                let available = budget - outcome.id.len() - children_bytes;
                outcome.content = bounded_suffix(&outcome.content, available);
            }
        }
        Entry::Extension(extension) => {
            let serialized = serde_json::to_string(&extension.payload).unwrap_or_default();
            extension.payload = serde_json::Value::String(String::new());
            let base = extension.owner.len() + extension.kind.len() + 2;
            if base >= budget {
                return None;
            }
            extension.payload =
                serde_json::Value::String(bounded_suffix(&serialized, budget - base));
        }
    }
    (record_source_bytes(&record) <= budget).then_some(record)
}
