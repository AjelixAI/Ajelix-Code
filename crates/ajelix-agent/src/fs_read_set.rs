//! What the agent has actually READ, so a write can be refused when the file
//! changed underneath it.
//!
//! Why this exists: an `edit` compares text. If the file moved on since the
//! model last looked, the text may still match — in a place the model no longer
//! means — and the edit lands somewhere unintended. Recording reads lets the
//! write path say "you have not read this" or "this changed since you read it",
//! which are the only two conditions the model can act on.
//!
//! Scope: one per RUN, held in the shared run state. Fresh state per run is
//! correct because the filesystem can change between runs and a stale memory of
//! a read is exactly the failure this guards against.
//!
//! Deliberately NOT a lock: this never prevents a write, it only annotates one.
//! A wrong refusal is worse than a missed hint, and a file may legitimately be
//! written without being read (a brand new file).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// State key under which the shared read-set lives in `AgentRunContext::state`.
pub const READ_SET_KEY: &str = "FsReadSet";

/// The bytes of a file as of the last read, keyed by the path the agent used.
///
/// The interior map lives behind an `Arc`, so a CLONE shares it. That matters
/// because `StateBag::set_arc` stores the pointee, not the `Arc`: every tool
/// call gets a clone of the run context, and a clone that copied the map would
/// start empty — the guard would then see nothing and allow every edit.
#[derive(Default, Clone)]
pub struct ReadSet {
    /// Project-relative path -> a cheap content fingerprint.
    entries: Arc<Mutex<HashMap<String, u64>>>,
    /// Project-relative path -> (content_fingerprint, start_line, end_line) of
    /// the last returned window in this run. Cleared on write or compaction.
    windows: Arc<Mutex<HashMap<String, (u64, usize, usize)>>>,
}

impl ReadSet {
    pub fn new() -> Self {
        Self::default()
    }

    /// Normalise so `./a`, `a`, and `a\` are one entry, not three.
    fn key(path: &str) -> String {
        let unified = path.trim().replace('\\', "/");
        // Drop "." segments anywhere, not just at the front: `src/./main.rs`
        // and `src/main.rs` are the same file, and treating them as two entries
        // would let an edit slip past the guard.
        let segments: Vec<&str> = unified
            .split('/')
            .filter(|segment| !segment.is_empty() && *segment != ".")
            .collect();
        segments.join("/")
    }

    /// A stable, cheap fingerprint. Not a security hash — this only needs to
    /// notice "the bytes I saw are not the bytes here now".
    pub fn fingerprint(content: &str) -> u64 {
        // FNV-1a: tiny, no dependency, and good enough to detect a change.
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in content.as_bytes() {
            hash ^= *byte as u64;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash
    }

    /// Record what a read returned.
    pub fn note_read(&self, path: &str, content: &str) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.insert(Self::key(path), Self::fingerprint(content));
        }
    }

    /// Record that the agent itself wrote this content, which counts as knowing
    /// it: a write immediately followed by an edit of the same text is not a
    /// stale read.
    pub fn note_write(&self, path: &str, content: &str) {
        let key = Self::key(path);
        if let Ok(mut entries) = self.entries.lock() {
            entries.insert(key.clone(), Self::fingerprint(content));
        }
        if let Ok(mut windows) = self.windows.lock() {
            windows.remove(&key);
        }
    }

    /// Record the exact line window returned for a read so an accidental
    /// duplicate read of the same unchanged window can be short-circuited.
    pub fn note_read_window(
        &self,
        path: &str,
        content: &str,
        start_line: usize,
        end_line: usize,
    ) {
        let key = Self::key(path);
        let fp = Self::fingerprint(content);
        if let Ok(mut entries) = self.entries.lock() {
            entries.insert(key.clone(), fp);
        }
        if let Ok(mut windows) = self.windows.lock() {
            windows.insert(key, (fp, start_line, end_line));
        }
    }

    /// Returns `true` if this exact `(start_line, end_line)` window of `path`
    /// was already returned unchanged in this run. Consumes the window entry on
    /// hit so a deliberate follow-up re-read always returns the full text.
    pub fn check_and_consume_window(
        &self,
        path: &str,
        content: &str,
        start_line: usize,
        end_line: usize,
    ) -> bool {
        let key = Self::key(path);
        let fp = Self::fingerprint(content);
        if let Ok(mut windows) = self.windows.lock() {
            if windows.get(&key) == Some(&(fp, start_line, end_line)) {
                windows.remove(&key);
                return true;
            }
        }
        false
    }

    /// Clear cached read windows (e.g. after context compaction) while keeping
    /// content fingerprints for edit-safety checks.
    pub fn clear_windows(&self) {
        if let Ok(mut windows) = self.windows.lock() {
            windows.clear();
        }
    }

    pub fn has_read(&self, path: &str) -> bool {
        self.entries
            .lock()
            .map(|entries| entries.contains_key(&Self::key(path)))
            .unwrap_or(false)
    }

    /// `None` when the path was never read, `Some(true)` when the bytes are
    /// unchanged since that read, `Some(false)` when they moved on.
    pub fn check(&self, path: &str, current: &str) -> Option<bool> {
        let entries = self.entries.lock().ok()?;
        let seen = entries.get(&Self::key(path))?;
        Some(*seen == Self::fingerprint(current))
    }

    pub fn clear(&self) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.clear();
        }
        if let Ok(mut windows) = self.windows.lock() {
            windows.clear();
        }
    }
}

/// Read the shared set out of a run state, if the run seeded one.
///
/// `StateBag::set_arc` stores `T` (the pointee), so this asks for `ReadSet`,
/// not `Arc<ReadSet>` — the same way `EmitSSEEvent` is read back as its inner
/// type. Clones share one mutex, so this returns a handle to live state.
pub fn read_set_from(state: &crate::context::StateBag) -> Option<ReadSet> {
    state.get_cloned::<ReadSet>(READ_SET_KEY)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The set must survive the run-state round trip, or the guard never fires.
    ///
    /// This is the plumbing that failed first in practice: a guard that cannot
    /// see its own state silently allows every edit.
    #[test]
    fn the_set_round_trips_through_run_state() {
        let mut bag = crate::context::StateBag::default();
        bag.set_arc(READ_SET_KEY, Arc::new(ReadSet::new()));

        let recovered = read_set_from(&bag).expect("the set must be recoverable");
        recovered.note_read("a.txt", "hello");
        assert_eq!(recovered.check("a.txt", "hello"), Some(true));

        // A CLONE of the bag shares the same set: tool contexts are clones, so
        // without shared state every tool call would see an empty set.
        let cloned = bag.clone();
        let from_clone = read_set_from(&cloned).expect("clones must see the set");
        assert!(from_clone.has_read("a.txt"), "a clone lost the read record");
    }

    #[test]
    fn reads_are_tracked_per_normalised_path() {
        let set = ReadSet::new();
        set.note_read("src/./main.rs", "fn main() {}");
        assert!(set.has_read("src/main.rs"));
        assert!(set.has_read("./src\\main.rs"));
        assert!(!set.has_read("src/other.rs"));
    }

    #[test]
    fn a_change_after_a_read_is_detected() {
        let set = ReadSet::new();
        set.note_read("a.txt", "original");
        assert_eq!(set.check("a.txt", "original"), Some(true));
        assert_eq!(set.check("a.txt", "changed"), Some(false));
        // Never read: the caller gets no opinion rather than a guess.
        assert_eq!(set.check("b.txt", "anything"), None);
    }

    #[test]
    fn a_write_counts_as_knowing_the_content() {
        let set = ReadSet::new();
        set.note_write("new.txt", "written by the agent");
        assert_eq!(set.check("new.txt", "written by the agent"), Some(true));
        assert_eq!(set.check("new.txt", "someone else edited this"), Some(false));
    }

    #[test]
    fn the_fingerprint_separates_content_that_differs_at_all() {
        assert_ne!(
            ReadSet::fingerprint("let x = 1;"),
            ReadSet::fingerprint("let x = 2;")
        );
        // Whitespace differences matter: an edit must match exact bytes.
        assert_ne!(
            ReadSet::fingerprint("a b"),
            ReadSet::fingerprint("a  b")
        );
    }

    #[test]
    fn unchanged_window_short_circuits_once_and_clears_on_change_or_compaction() {
        let set = ReadSet::new();
        set.note_read_window("src/lib.rs", "body v1", 1, 300);
        // Exact repeat hits once and consumes so an explicit retry gets full text.
        assert!(set.check_and_consume_window("src/lib.rs", "body v1", 1, 300));
        assert!(!set.check_and_consume_window("src/lib.rs", "body v1", 1, 300));

        // Different window or changed bytes never short-circuit.
        set.note_read_window("src/lib.rs", "body v1", 1, 300);
        assert!(!set.check_and_consume_window("src/lib.rs", "body v1", 301, 600));
        assert!(!set.check_and_consume_window("src/lib.rs", "body v2", 1, 300));

        // Compaction clears windows while preserving edit-safety fingerprints.
        set.clear_windows();
        assert!(!set.check_and_consume_window("src/lib.rs", "body v1", 1, 300));
        assert_eq!(set.check("src/lib.rs", "body v1"), Some(true));
    }
}
