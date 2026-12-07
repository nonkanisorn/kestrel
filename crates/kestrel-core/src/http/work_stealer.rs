use std::sync::{Arc, Mutex};

use crate::storage::db::ChunkRecord;

/// Minimum remaining bytes required before an idle worker steals half of an active chunk.
pub const DEFAULT_MIN_STEAL_BYTES: u64 = 1024 * 1024; // 1 MiB

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChunkState {
    Pending,
    Active,
    Completed,
}

#[derive(Debug, Clone)]
pub struct ChunkSlot {
    pub index: usize,
    pub start: u64,
    pub end: u64,
    pub cursor: u64,
    pub state: ChunkState,
}

/// Thread-safe, atomic chunk coordinator supporting initial splits, resume, and dynamic work stealing.
#[derive(Debug, Clone)]
pub struct ChunkTable {
    slots: Arc<Mutex<Vec<ChunkSlot>>>,
    min_steal_bytes: u64,
}

impl ChunkTable {
    /// Splits `total_bytes` into `num_connections` initial `[start, end)` slots.
    pub fn new_split(total_bytes: u64, num_connections: usize, min_steal_bytes: u64) -> Self {
        let n = (num_connections.max(1) as u64).min(total_bytes.max(1)) as usize;
        let base = total_bytes / n as u64;
        let rem = total_bytes % n as u64;

        let mut slots = Vec::with_capacity(n);
        let mut offset = 0u64;
        for idx in 0..n {
            let len = base + if (idx as u64) < rem { 1 } else { 0 };
            let end = offset + len;
            slots.push(ChunkSlot {
                index: idx,
                start: offset,
                end,
                cursor: offset,
                state: ChunkState::Pending,
            });
            offset = end;
        }

        Self {
            slots: Arc::new(Mutex::new(slots)),
            min_steal_bytes: min_steal_bytes.max(1024),
        }
    }

    /// Rebuilds a `ChunkTable` from persisted SQLite `ChunkRecord`s for resume.
    pub fn from_records(records: Vec<ChunkRecord>, min_steal_bytes: u64) -> Self {
        let slots = records
            .into_iter()
            .map(|r| ChunkSlot {
                index: r.chunk_index,
                start: r.start_offset,
                end: r.end_offset,
                cursor: r.cursor_offset,
                state: if r.completed || r.cursor_offset >= r.end_offset {
                    ChunkState::Completed
                } else {
                    ChunkState::Pending
                },
            })
            .collect();

        Self {
            slots: Arc::new(Mutex::new(slots)),
            min_steal_bytes: min_steal_bytes.max(1024),
        }
    }

    /// Claims the next `Pending` chunk, or steals half of the slowest `Active` chunk if
    /// its remaining byte count exceeds `2 * min_steal_bytes`.
    pub fn claim_or_steal(&self) -> Option<(usize, u64, u64)> {
        let mut guard = self.slots.lock().expect("chunk table mutex poisoned");

        // 1. Prefer any Pending slot first.
        if let Some(slot) = guard.iter_mut().find(|s| s.state == ChunkState::Pending) {
            if slot.cursor >= slot.end {
                slot.state = ChunkState::Completed;
                return None;
            }
            slot.state = ChunkState::Active;
            return Some((slot.index, slot.cursor, slot.end));
        }

        // 2. Work stealing: find the Active slot with the largest remaining bytes.
        let best_pos = guard
            .iter()
            .enumerate()
            .filter(|(_, s)| s.state == ChunkState::Active)
            .max_by_key(|(_, s)| s.end.saturating_sub(s.cursor))
            .map(|(pos, _)| pos)?;

        let remaining = guard[best_pos].end.saturating_sub(guard[best_pos].cursor);
        if remaining < self.min_steal_bytes.saturating_mul(2) {
            return None;
        }

        let old_end = guard[best_pos].end;
        let mid = guard[best_pos].cursor + (remaining / 2);
        guard[best_pos].end = mid;

        let new_index = guard.len();
        guard.push(ChunkSlot {
            index: new_index,
            start: mid,
            end: old_end,
            cursor: mid,
            state: ChunkState::Active,
        });

        Some((new_index, mid, old_end))
    }

    /// Returns the current upper bound `end` for `index` (may shrink if stolen from).
    pub fn current_end(&self, index: usize) -> u64 {
        let guard = self.slots.lock().expect("chunk table mutex poisoned");
        guard[index].end
    }

    /// Advances `cursor` for `index` after a successful disk write.
    pub fn advance(&self, index: usize, new_cursor: u64) {
        let mut guard = self.slots.lock().expect("chunk table mutex poisoned");
        if let Some(slot) = guard.get_mut(index) {
            slot.cursor = new_cursor.min(slot.end);
        }
    }

    /// Marks `index` as `Completed`.
    pub fn mark_completed(&self, index: usize) {
        let mut guard = self.slots.lock().expect("chunk table mutex poisoned");
        if let Some(slot) = guard.get_mut(index) {
            slot.cursor = slot.end;
            slot.state = ChunkState::Completed;
        }
    }

    /// Releases an `Active` slot back to `Pending` when paused/cancelled so it can resume cleanly.
    pub fn release_as_pending(&self, index: usize) {
        let mut guard = self.slots.lock().expect("chunk table mutex poisoned");
        if let Some(slot) = guard.get_mut(index)
            && slot.state == ChunkState::Active
        {
            slot.state = if slot.cursor >= slot.end {
                ChunkState::Completed
            } else {
                ChunkState::Pending
            };
        }
    }

    /// Returns total bytes downloaded across all slots.
    pub fn total_downloaded(&self) -> u64 {
        let guard = self.slots.lock().expect("chunk table mutex poisoned");
        guard.iter().map(|s| s.cursor.saturating_sub(s.start)).sum()
    }

    /// Returns `true` when every slot has reached `Completed`.
    pub fn is_all_completed(&self) -> bool {
        let guard = self.slots.lock().expect("chunk table mutex poisoned");
        !guard.is_empty() && guard.iter().all(|s| s.state == ChunkState::Completed)
    }

    /// Snapshots all slots into `ChunkRecord`s for SQLite persistence.
    pub fn snapshot(&self) -> Vec<ChunkRecord> {
        let guard = self.slots.lock().expect("chunk table mutex poisoned");
        guard
            .iter()
            .map(|s| ChunkRecord {
                chunk_index: s.index,
                start_offset: s.start,
                end_offset: s.end,
                cursor_offset: s.cursor,
                completed: s.state == ChunkState::Completed,
            })
            .collect()
    }
}
