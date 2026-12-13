//! Data-oriented flat byte-slab path arena for fast workspace file indexing.
//!
//! Instead of storing `Vec<PathBuf>` (one heap allocation per file path, scattered
//! across allocator pages), `PathArena` packs every normalized relative path into a
//! **single contiguous `Vec<u8>` slab** alongside a dense 8-byte `Vec<PathSlot>`
//! index (`offset: u32, len: u32`).
//!
//! Scanning 10,000+ workspace paths for `glob` or prefix queries becomes a single
//! linear cache-friendly pass over contiguous bytes with zero syscalls and zero
//! per-entry heap allocations.

use std::time::{Duration, Instant};

/// Default TTL before an arena is refreshed from disk to catch external changes
/// (e.g. files created by shell commands or another editor).
pub const DEFAULT_ARENA_TTL: Duration = Duration::from_secs(5);

/// Compact 8-byte descriptor pointing into [`PathArena::slab`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct PathSlot {
    pub offset: u32,
    pub len: u32,
}

/// Contiguous byte-slab storage for normalized workspace-relative file paths.
#[derive(Debug, Clone)]
pub struct PathArena {
    slab: Vec<u8>,
    slots: Vec<PathSlot>,
    built_at: Instant,
}

impl PathArena {
    /// Build a densely packed, lexicographically sorted arena from relative paths.
    pub fn from_paths(mut paths: Vec<String>) -> Self {
        paths.sort_unstable();
        paths.dedup();
        let total_bytes: usize = paths.iter().map(String::len).sum();
        let mut slab = Vec::with_capacity(total_bytes);
        let mut slots = Vec::with_capacity(paths.len());

        for path in paths {
            let bytes = path.as_bytes();
            let Ok(offset) = u32::try_from(slab.len()) else {
                break;
            };
            let Ok(len) = u32::try_from(bytes.len()) else {
                continue;
            };
            slab.extend_from_slice(bytes);
            slots.push(PathSlot { offset, len });
        }

        Self {
            slab,
            slots,
            built_at: Instant::now(),
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    #[inline]
    pub fn slab_bytes(&self) -> usize {
        self.slab.len()
    }

    #[inline]
    pub fn is_fresh(&self, ttl: Duration) -> bool {
        self.built_at.elapsed() < ttl
    }

    /// Borrow path `idx` directly from the contiguous byte slab (zero allocation).
    #[inline]
    pub fn get(&self, idx: usize) -> Option<&str> {
        let slot = self.slots.get(idx)?;
        let start = slot.offset as usize;
        let end = start + slot.len as usize;
        // Safety: `slab` is populated exclusively from valid UTF-8 `String`s.
        std::str::from_utf8(self.slab.get(start..end)?).ok()
    }

    /// Linear, zero-allocation iterator over every path slice in the slab.
    #[inline]
    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.slots.iter().filter_map(|slot| {
            let start = slot.offset as usize;
            let end = start + slot.len as usize;
            std::str::from_utf8(self.slab.get(start..end)?).ok()
        })
    }

    /// Match paths against `matcher` with optional normalized directory prefix
    /// (`scope_prefix`, e.g. `"src/components"`), allocating `String`s only for
    /// matched entries up to `limit`.
    pub fn match_paths<F>(
        &self,
        scope_prefix: Option<&str>,
        limit: usize,
        mut matcher: F,
    ) -> Vec<String>
    where
        F: FnMut(&str) -> bool,
    {
        if limit == 0 || self.slots.is_empty() {
            return Vec::new();
        }
        let clean_scope = scope_prefix
            .map(|s| s.trim_matches('/'))
            .filter(|s| !s.is_empty());

        let mut out = Vec::with_capacity(limit.min(64));
        for path in self.iter() {
            if let Some(prefix) = clean_scope {
                if path != prefix
                    && !(path.starts_with(prefix) && path.as_bytes().get(prefix.len()) == Some(&b'/'))
                {
                    continue;
                }
            }
            if matcher(path) {
                out.push(path.to_owned());
                if out.len() >= limit {
                    break;
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arena_packs_dedups_sorts_and_scopes_with_zero_intermediate_allocations() {
        let arena = PathArena::from_paths(vec![
            "src/z.rs".into(),
            "src/a.rs".into(),
            "src/a.rs".into(),
            "src/sub/b.rs".into(),
            "src_other/c.rs".into(),
            "README.md".into(),
        ]);

        assert_eq!(arena.len(), 5);
        let all: Vec<&str> = arena.iter().collect();
        assert_eq!(
            all,
            vec![
                "README.md",
                "src/a.rs",
                "src/sub/b.rs",
                "src/z.rs",
                "src_other/c.rs"
            ]
        );

        // Scope "src" must match "src/*" but NOT "src_other/*".
        let scoped = arena.match_paths(Some("src"), 10, |p| p.ends_with(".rs"));
        assert_eq!(scoped, vec!["src/a.rs", "src/sub/b.rs", "src/z.rs"]);

        // Limit is strictly respected.
        let limited = arena.match_paths(None, 2, |p| p.ends_with(".rs"));
        assert_eq!(limited, vec!["src/a.rs", "src/sub/b.rs"]);
    }

    #[test]
    fn arena_handles_ten_thousand_paths_in_tight_slab() {
        let paths: Vec<String> = (0..10_000)
            .map(|i| format!("packages/pkg-{}/src/mod_{i}.rs", i % 50))
            .collect();
        let arena = PathArena::from_paths(paths);
        assert_eq!(arena.len(), 10_000);
        // 10k paths fit in ~320 KiB of contiguous slab + 80 KiB of 8-byte slots.
        assert!(arena.slab_bytes() < 512 * 1024);

        let hits = arena.match_paths(Some("packages/pkg-7"), 500, |p| p.ends_with(".rs"));
        assert_eq!(hits.len(), 200);
    }
}
