//! Data-oriented Struct-of-Arrays (SoA) in-memory chat index.
//!
//! Keeps hot filtering/sorting columns (`project_ids`, `updated_at`, `ids`) in
//! parallel contiguous `Vec`s so sidebar listing, per-project filtering, and
//! recency sorting scan tight memory without touching disk or shuffling large
//! `ChatSummary` structs during sort.
//!
//! Mutations (`upsert`, `remove`, `remove_project`) use O(1) swap-remove to
//! preserve dense packing with zero tombstones.

use crate::models::ChatSummary;
use std::collections::HashMap;

#[derive(Debug, Default)]
pub struct ChatIndex {
    loaded: bool,
    ids: Vec<String>,
    project_ids: Vec<String>,
    updated_at: Vec<String>,
    summaries: Vec<ChatSummary>,
    by_id: HashMap<String, usize>,
}

impl ChatIndex {
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.ids.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    /// Replace the index with a freshly scanned set of summaries and mark loaded.
    pub fn hydrate(&mut self, rows: Vec<ChatSummary>) {
        self.clear();
        self.reserve(rows.len());
        for mut summary in rows {
            summary.match_snippet = None;
            self.upsert_unchecked(summary);
        }
        self.loaded = true;
    }

    pub fn invalidate(&mut self) {
        self.clear();
        self.loaded = false;
    }

    fn clear(&mut self) {
        self.ids.clear();
        self.project_ids.clear();
        self.updated_at.clear();
        self.summaries.clear();
        self.by_id.clear();
    }

    fn reserve(&mut self, additional: usize) {
        self.ids.reserve(additional);
        self.project_ids.reserve(additional);
        self.updated_at.reserve(additional);
        self.summaries.reserve(additional);
        self.by_id.reserve(additional);
    }

    /// Insert or update a single chat summary in O(1).
    pub fn upsert(&mut self, mut summary: ChatSummary) {
        summary.match_snippet = None;
        self.upsert_unchecked(summary);
    }

    fn upsert_unchecked(&mut self, summary: ChatSummary) {
        if let Some(&slot) = self.by_id.get(&summary.id) {
            self.project_ids[slot] = summary.project_id.clone();
            self.updated_at[slot] = summary.updated_at.clone();
            self.summaries[slot] = summary;
            return;
        }
        let slot = self.ids.len();
        self.by_id.insert(summary.id.clone(), slot);
        self.ids.push(summary.id.clone());
        self.project_ids.push(summary.project_id.clone());
        self.updated_at.push(summary.updated_at.clone());
        self.summaries.push(summary);
    }

    /// Remove a chat by ID in O(1) using swap-remove across all SoA columns.
    pub fn remove(&mut self, chat_id: &str) -> bool {
        let Some(slot) = self.by_id.remove(chat_id) else {
            return false;
        };
        let last = self.ids.len() - 1;
        self.ids.swap_remove(slot);
        self.project_ids.swap_remove(slot);
        self.updated_at.swap_remove(slot);
        self.summaries.swap_remove(slot);
        if slot != last {
            let moved_id = &self.ids[slot];
            self.by_id.insert(moved_id.clone(), slot);
        }
        true
    }

    /// Remove all chats belonging to a deleted project in a single reverse pass.
    pub fn remove_project(&mut self, project_id: &str) {
        let mut idx = self.project_ids.len();
        while idx > 0 {
            idx -= 1;
            if self.project_ids[idx] == project_id {
                let id = self.ids[idx].clone();
                self.remove(&id);
            }
        }
    }

    /// O(1) summary lookup by chat ID.
    #[inline]
    pub fn get(&self, chat_id: &str) -> Option<ChatSummary> {
        let &slot = self.by_id.get(chat_id)?;
        Some(self.summaries[slot].clone())
    }

    /// Return all chats sorted newest-first.
    ///
    /// Sorts a compact `Vec<usize>` against the hot `updated_at` column so large
    /// `ChatSummary` structs are never moved during comparison/swapping.
    pub fn list_all_sorted(&self) -> Vec<ChatSummary> {
        let mut order: Vec<usize> = (0..self.ids.len()).collect();
        order.sort_unstable_by(|&a, &b| self.updated_at[b].cmp(&self.updated_at[a]));
        order
            .into_iter()
            .map(|slot| self.summaries[slot].clone())
            .collect()
    }

    /// Return all chats for a single project sorted newest-first.
    ///
    /// Scans only the tight `project_ids` column to select matching slots.
    pub fn list_by_project_sorted(&self, project_id: &str) -> Vec<ChatSummary> {
        let mut order: Vec<usize> = self
            .project_ids
            .iter()
            .enumerate()
            .filter_map(|(slot, pid)| (pid == project_id).then_some(slot))
            .collect();
        order.sort_unstable_by(|&a, &b| self.updated_at[b].cmp(&self.updated_at[a]));
        order
            .into_iter()
            .map(|slot| self.summaries[slot].clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_chat(id: &str, project_id: &str, updated_at: &str) -> ChatSummary {
        ChatSummary {
            id: id.to_owned(),
            project_id: project_id.to_owned(),
            topic: format!("Topic {id}"),
            created_at: updated_at.to_owned(),
            updated_at: updated_at.to_owned(),
            last_message_at: Some(updated_at.to_owned()),
            agent_id: None,
            starred: false,
            run: None,
            parent_chat_id: None,
            match_snippet: None,
        }
    }

    #[test]
    fn soa_index_sorts_filters_and_swap_removes_without_corrupting_slots() {
        let mut index = ChatIndex::new();
        index.hydrate(vec![
            make_chat("c1", "p1", "2026-01-01T10:00:00Z"),
            make_chat("c2", "p2", "2026-01-03T10:00:00Z"),
            make_chat("c3", "p1", "2026-01-02T10:00:00Z"),
            make_chat("c4", "p2", "2026-01-04T10:00:00Z"),
        ]);

        assert!(index.is_loaded());
        assert_eq!(index.len(), 4);

        let all_ids: Vec<_> = index.list_all_sorted().into_iter().map(|c| c.id).collect();
        assert_eq!(all_ids, vec!["c4", "c2", "c3", "c1"]);

        let p1_ids: Vec<_> = index
            .list_by_project_sorted("p1")
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(p1_ids, vec!["c3", "c1"]);

        // Swap-remove middle element (c2 at slot 1 -> c4 moves into slot 1)
        assert!(index.remove("c2"));
        assert!(index.get("c2").is_none());
        assert_eq!(index.get("c4").unwrap().id, "c4");

        // Update c1 timestamp -> jumps to top
        index.upsert(make_chat("c1", "p1", "2026-02-01T00:00:00Z"));
        let all_ids: Vec<_> = index.list_all_sorted().into_iter().map(|c| c.id).collect();
        assert_eq!(all_ids, vec!["c1", "c4", "c3"]);

        // Remove whole project p1
        index.remove_project("p1");
        let remaining: Vec<_> = index.list_all_sorted().into_iter().map(|c| c.id).collect();
        assert_eq!(remaining, vec!["c4"]);
    }
}
