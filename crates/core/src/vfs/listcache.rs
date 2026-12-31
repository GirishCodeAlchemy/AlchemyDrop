//! Small per-share cache of sorted directory snapshots, so paging through a
//! 50,000-entry folder does not re-read and re-sort it for every page.

use super::{Entry, SortKey, SortOrder};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// Snapshots older than this are rebuilt even if the directory mtime is unchanged
/// (file sizes and mtimes inside it may have changed).
const TTL: Duration = Duration::from_secs(30);
/// Snapshots kept per share.
const SLOTS: usize = 4;

/// What a snapshot is the listing *of*.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ListKey {
    pub vpath: String,
    pub sort: SortKey,
    pub order: SortOrder,
    pub dirs_first: bool,
}

#[derive(Debug)]
struct Slot {
    key: ListKey,
    stamp: u128,
    at: Instant,
    entries: Arc<Vec<Entry>>,
}

/// Least-recently-inserted cache of sorted listings.
#[derive(Debug, Default)]
pub(crate) struct ListCache {
    slots: Mutex<Vec<Slot>>,
}

impl ListCache {
    /// A fresh snapshot for `key` whose directory mtime still equals `stamp`.
    pub(crate) fn get(&self, key: &ListKey, stamp: u128) -> Option<Arc<Vec<Entry>>> {
        let slots = self.slots.lock().ok()?;
        slots
            .iter()
            .find(|s| &s.key == key && s.stamp == stamp && s.at.elapsed() < TTL)
            .map(|s| Arc::clone(&s.entries))
    }

    /// Stores a snapshot, evicting the oldest when full.
    pub(crate) fn put(&self, key: ListKey, stamp: u128, entries: Arc<Vec<Entry>>) {
        let Ok(mut slots) = self.slots.lock() else {
            return;
        };
        slots.retain(|s| s.key != key);
        if slots.len() >= SLOTS {
            slots.remove(0);
        }
        slots.push(Slot {
            key,
            stamp,
            at: Instant::now(),
            entries,
        });
    }
}
