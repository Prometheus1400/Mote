//! In-memory notices waiting for drawing, saving, or a later replay.

use std::collections::BTreeSet;

use crate::contracts::{Pos, SessionId};

use super::{REPLAY_NOTICE_BYTE_BUDGET, REPLAY_NOTICE_LIMIT, ReplayNotice, bounded_suffix};

#[derive(Default)]
pub(super) struct RetainedNotices {
    records: Vec<ReplayNotice>,
    bytes: usize,
    /// Orders waiting for SessionPort to save them, in arrival order.
    persist_queue: Vec<u64>,
    /// Orders waiting for a notice hook to draw them.
    undrawn: BTreeSet<u64>,
}

impl RetainedNotices {
    pub(super) fn records(&self) -> &[ReplayNotice] {
        &self.records
    }

    pub(super) fn get(&self, order: u64) -> Option<&ReplayNotice> {
        self.records.iter().find(|record| record.order == order)
    }

    /// Record a notice and protect the work it is waiting for before trimming.
    /// Return whether any source needed for replay was lost.
    pub(super) fn record(&mut self, mut record: ReplayNotice, needs_draw: bool) -> bool {
        let truncated = record.text.len() > REPLAY_NOTICE_BYTE_BUDGET;
        if truncated {
            record.text = bounded_suffix(&record.text, REPLAY_NOTICE_BYTE_BUDGET);
        }
        if record.persist {
            self.persist_queue.push(record.order);
        }
        if needs_draw {
            self.undrawn.insert(record.order);
        }
        self.bytes += record.text.len();
        self.records.push(record);
        self.trim() || truncated
    }

    pub(super) fn anchor_last(&mut self, after: Pos) {
        if let Some(record) = self.records.last_mut() {
            record.after = after;
        }
    }

    pub(super) fn take_persist_queue(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.persist_queue)
    }

    pub(super) fn saved(&mut self, order: u64) {
        if let Some(record) = self.records.iter_mut().find(|record| record.order == order) {
            record.saved = true;
        }
    }

    pub(super) fn saved_elsewhere(&mut self, order: u64) {
        self.undrawn.remove(&order);
        if let Some(index) = self.records.iter().position(|record| record.order == order) {
            self.remove(index);
        }
    }

    pub(super) fn drawn(&mut self, order: u64) -> bool {
        self.undrawn.remove(&order);
        if let Some(index) = self
            .records
            .iter()
            .position(|record| record.order == order && record.saved)
        {
            self.remove(index);
        }
        self.trim()
    }

    pub(super) fn retain_session(&mut self, session: Option<&SessionId>) {
        self.records
            .retain(|record| record.session.as_ref() == session);
        self.bytes = self.records.iter().map(|record| record.text.len()).sum();
        if !self.persist_queue.is_empty() || !self.undrawn.is_empty() {
            let kept: BTreeSet<_> = self.records.iter().map(|record| record.order).collect();
            self.persist_queue.retain(|order| kept.contains(order));
            self.undrawn.retain(|order| kept.contains(order));
        }
    }

    fn remove(&mut self, index: usize) -> ReplayNotice {
        let record = self.records.remove(index);
        self.bytes -= record.text.len();
        record
    }

    /// Keep the newest notices by count and bytes. Waiting notices survive
    /// a burst until they can be drawn and saved. Saved notices replay from
    /// the session, so removing them does not lose source.
    fn trim(&mut self) -> bool {
        let mut truncated = false;
        let mut waiting: Option<BTreeSet<u64>> = None;
        let mut index = 0;
        while index < self.records.len()
            && (self.records.len() > REPLAY_NOTICE_LIMIT || self.bytes > REPLAY_NOTICE_BYTE_BUDGET)
        {
            let waiting = waiting.get_or_insert_with(|| {
                let mut waiting = self.undrawn.clone();
                waiting.extend(self.persist_queue.iter().copied());
                waiting
            });
            if waiting.contains(&self.records[index].order) {
                index += 1;
                continue;
            }
            truncated |= !self.remove(index).saved;
        }
        truncated
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::NoticeLevel;

    fn notice(order: u64, session: &str, bytes: usize) -> ReplayNotice {
        ReplayNotice {
            session: Some(session.to_string()),
            after: 0,
            order,
            text: "x".repeat(bytes),
            level: NoticeLevel::Info,
            owner: None,
            persist: true,
            above_group: false,
            saved: false,
        }
    }

    #[test]
    fn switching_session_releases_old_pending_notices_and_keeps_save_order() {
        let mut notices = RetainedNotices::default();
        let half_budget = REPLAY_NOTICE_BYTE_BUDGET / 2;
        assert!(!notices.record(notice(1, "old", half_budget), true));
        assert!(!notices.record(notice(2, "next", half_budget), true));
        assert!(!notices.record(notice(3, "old", half_budget), true));
        assert!(!notices.record(notice(4, "next", half_budget), true));

        notices.retain_session(Some(&"next".to_string()));
        assert_eq!(notices.take_persist_queue(), [2, 4]);
        assert_eq!(notices.undrawn.into_iter().collect::<Vec<_>>(), [2, 4]);
        assert_eq!(notices.bytes, REPLAY_NOTICE_BYTE_BUDGET);
    }
}
