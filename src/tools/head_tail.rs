//! The start and the end of a long text, kept as it arrives.

use std::collections::VecDeque;

/// Bounded retention of one stream: the first and last bytes under a
/// total budget, with the dropped count reported when truncated.
pub(super) struct HeadTailBuffer {
    budget: usize,
    head_cap: usize,
    tail_cap: usize,
    head: Vec<u8>,
    tail: VecDeque<u8>,
    total: usize,
}

impl HeadTailBuffer {
    pub(super) fn new(budget: usize) -> HeadTailBuffer {
        let head_cap = budget / 2;
        HeadTailBuffer {
            budget,
            head_cap,
            tail_cap: budget - head_cap,
            head: Vec::new(),
            tail: VecDeque::new(),
            total: 0,
        }
    }

    pub(super) fn push(&mut self, bytes: &[u8]) {
        self.total += bytes.len();
        if self.head.len() < self.head_cap {
            let take = (self.head_cap - self.head.len()).min(bytes.len());
            self.head.extend_from_slice(&bytes[..take]);
        }
        // Only what the tail can keep goes in, so one large push does not
        // grow it to its own size.
        let last = &bytes[bytes.len().saturating_sub(self.tail_cap)..];
        let excess = (self.tail.len() + last.len()).saturating_sub(self.tail_cap);
        self.tail.drain(..excess);
        self.tail.extend(last);
    }

    pub(super) fn render(&self) -> String {
        if self.total <= self.budget {
            if self.head.len() >= self.total {
                return String::from_utf8_lossy(&self.head[..self.total]).into_owned();
            }
            // total exceeds the head but fits the budget: the tail
            // overlaps the head; append only the non-overlapping part.
            let tail_start = self.total - self.tail.len();
            let skip = self.head.len().saturating_sub(tail_start);
            let mut bytes = self.head.clone();
            bytes.extend(self.tail.iter().skip(skip));
            bytes.truncate(self.total);
            return String::from_utf8_lossy(&bytes).into_owned();
        }
        let head = String::from_utf8_lossy(&self.head);
        let tail_bytes: Vec<u8> = self.tail.iter().copied().collect();
        let tail = String::from_utf8_lossy(&tail_bytes);
        format!("{head}[truncated {} bytes]{tail}", self.total - self.budget)
    }

    /// Add what `other`, of the same budget, was given: what it kept, with
    /// what it dropped counted. The result is as if this buffer had been
    /// given all of it.
    pub(super) fn append(&mut self, other: &HeadTailBuffer) {
        if other.total <= other.budget {
            self.push(other.render().as_bytes());
            return;
        }
        self.push(&other.head);
        self.total += other.total - other.budget;
        let (first, second) = other.tail.as_slices();
        self.push(first);
        self.push(second);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn given(budget: usize, pieces: &[&str]) -> HeadTailBuffer {
        let mut buffer = HeadTailBuffer::new(budget);
        for piece in pieces {
            buffer.push(piece.as_bytes());
        }
        buffer
    }

    #[test]
    fn appending_a_buffer_is_the_same_as_giving_its_text() {
        let text = "abcdefghijklmnopqrstuvwxyz";
        for budget in [8, 9] {
            // Every fill, below, at and over each half and the budget.
            for first in 0..=budget + 3 {
                for second in 0..=budget + 3 {
                    let (before, other) = (&text[..first], &text[26 - second..]);
                    let mut joined = given(budget, &[before]);
                    joined.append(&given(budget, &[other]));
                    assert_eq!(
                        joined.render(),
                        given(budget, &[before, other]).render(),
                        "{before:?} then {other:?} in {budget}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_large_push_does_not_grow_the_tail() {
        let buffer = given(8, &[&"x".repeat(100_000)]);
        assert!(buffer.tail.capacity() < 100);
        assert_eq!(buffer.render(), "xxxx[truncated 99992 bytes]xxxx");
    }
}
