//! The accepted history a session holds locally, and the fixed views that
//! read it: the pending suffix from memory and, for a backend-backed session,
//! the persisted prefix from the backend.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::contracts::{
    Entry, Fault, HistoryView, Page, Pending, Pos, Record, ResultOf, SessionBackend, SessionId,
};

/// Locally held suffix of accepted entries: `[first, first + len)`.
/// In backend mode `first` starts after the persisted prefix and advances
/// as acknowledgements release entries; in memory mode it stays at 1.
#[derive(Debug)]
pub(super) struct AcceptedHistory {
    first: Pos,
    records: Vec<Record>,
}

impl AcceptedHistory {
    pub(super) fn new(first: Pos) -> AcceptedHistory {
        AcceptedHistory {
            first,
            records: Vec::new(),
        }
    }

    pub(super) fn accepted_max(&self) -> Pos {
        if self.records.is_empty() {
            self.first - 1
        } else {
            self.first + self.records.len() as u64 - 1
        }
    }

    pub(super) fn push(&mut self, record: Record) {
        debug_assert_eq!(record.pos, self.first + self.records.len() as u64);
        self.records.push(record);
    }

    pub(super) fn pop_last(&mut self) {
        self.records.pop();
    }

    pub(super) fn drop_through(&mut self, pos: Pos) {
        if pos < self.first {
            return;
        }
        let drop_count = ((pos - self.first + 1) as usize).min(self.records.len());
        self.records.drain(..drop_count);
        self.first += drop_count as u64;
    }

    #[cfg(test)]
    pub(super) fn window(&self) -> (Pos, usize) {
        (self.first, self.records.len())
    }

    /// Records in `[first, last]`, which must lie inside the held window.
    fn slice(&self, first: Pos, last: Pos) -> Vec<Record> {
        let from = (first - self.first) as usize;
        let to = (last - self.first + 1) as usize;
        self.records[from..to].to_vec()
    }
}

/// What a view reads from. Every clone sees the same records, confirmed
/// position and backend.
#[derive(Clone)]
pub(super) struct HistorySource {
    pub(super) records: Arc<Mutex<AcceptedHistory>>,
    pub(super) confirmed: Arc<AtomicU64>,
    pub(super) backend: Option<Arc<dyn SessionBackend>>,
    pub(super) id: Option<SessionId>,
}

impl HistorySource {
    /// Fixed read-only view through `through` (clamped to accepted).
    pub(super) fn view(&self, through: Pos) -> Arc<dyn HistoryView> {
        let accepted = self
            .records
            .lock()
            .expect("accepted records lock poisoned")
            .accepted_max();
        Arc::new(BoundView {
            source: self.clone(),
            through: through.min(accepted),
        })
    }
}

struct BoundView {
    source: HistorySource,
    through: Pos,
}

impl BoundView {
    fn validate(&self, first: Pos, last: Pos) -> ResultOf<()> {
        if first == 0 || last == 0 || first > last {
            return Err(Fault::Read(format!(
                "invalid history range {first}..={last}"
            )));
        }
        if last > self.through {
            return Err(Fault::Read(format!(
                "history range {first}..={last} exceeds view bound {}",
                self.through
            )));
        }
        let accepted = self
            .source
            .records
            .lock()
            .map_err(|_| Fault::Read("history view poisoned".into()))?
            .accepted_max();
        if last > accepted {
            return Err(Fault::Read(format!(
                "history range {first}..={last} exceeds accepted history {accepted}"
            )));
        }
        Ok(())
    }

    /// Merge the persisted prefix (served by the backend, when this is a
    /// backend-backed view) with the locally held pending suffix. Only the
    /// requested range is read from the backend; the lock is never held
    /// across the backend call.
    async fn fetch(&self, first: Pos, last: Pos) -> ResultOf<Vec<Record>> {
        let (window_first, pending) = {
            let history = self
                .source
                .records
                .lock()
                .map_err(|_| Fault::Read("history view poisoned".into()))?;
            let from = first.max(history.first);
            let to = last.min(history.accepted_max());
            let pending = if from <= to {
                history.slice(from, to)
            } else {
                Vec::new()
            };
            (history.first, pending)
        };
        let mut records = Vec::new();
        if first < window_first {
            let backend_end = last.min(window_first - 1);
            let (backend, id) = match (&self.source.backend, &self.source.id) {
                (Some(backend), Some(id)) => (backend, id),
                _ => {
                    return Err(Fault::Read(format!(
                        "history range {first}..={backend_end} is not held locally"
                    )));
                }
            };
            let page = backend.read(id, first, backend_end).await.map_err(|err| {
                Fault::Read(format!(
                    "backend read {first}..={backend_end} failed: {err:?}"
                ))
            })?;
            let expected = (backend_end - first + 1) as usize;
            if page.records.len() != expected
                || page
                    .records
                    .iter()
                    .enumerate()
                    .any(|(index, record)| record.pos != first + index as u64)
            {
                return Err(Fault::Read(format!(
                    "backend read {first}..={backend_end} returned a mismatched page"
                )));
            }
            records.extend(page.records);
        }
        records.extend(pending);
        Ok(records)
    }
}

impl HistoryView for BoundView {
    fn bound(&self) -> Pos {
        self.through
    }

    fn confirmed_through(&self) -> Pos {
        self.source
            .confirmed
            .load(Ordering::SeqCst)
            .min(self.through)
    }

    fn read(&self, first: Pos, last: Pos) -> Pending<'_, ResultOf<Vec<Record>>> {
        Box::pin(async move {
            self.validate(first, last)?;
            self.fetch(first, last).await
        })
    }

    fn read_page(&self, first: Pos, last: Pos, limit: usize) -> Pending<'_, ResultOf<Page>> {
        Box::pin(async move {
            if limit == 0 {
                return Err(Fault::Invalid("read_page limit must be positive".into()));
            }
            self.validate(first, last)?;
            let end = last.min(first.saturating_add(limit as u64 - 1));
            let records = self.fetch(first, end).await?;
            Ok(Page {
                records,
                next: if end < last { Some(end + 1) } else { None },
            })
        })
    }

    fn latest(&self, owner: &str, key: &str) -> Pending<'_, ResultOf<Option<Record>>> {
        let owner = owner.to_string();
        let key = key.to_string();
        Box::pin(async move {
            let matches = |record: &Record| match &record.entry {
                Entry::Extension(ext) => ext.owner == owner && ext.payload.get(&key).is_some(),
                _ => false,
            };
            let (window_first, found) = {
                let history = self
                    .source
                    .records
                    .lock()
                    .map_err(|_| Fault::Read("history view poisoned".into()))?;
                let found = history
                    .records
                    .iter()
                    .filter(|record| record.pos <= self.through)
                    .rev()
                    .find(|record| matches(record))
                    .cloned();
                (history.first, found)
            };
            if found.is_some() {
                return Ok(found);
            }
            if let (Some(backend), Some(id)) = (&self.source.backend, &self.source.id) {
                let end = self.through.min(window_first.saturating_sub(1));
                if end > 0 {
                    return backend.latest(id, end, &owner, &key).await;
                }
            }
            Ok(None)
        })
    }
}
