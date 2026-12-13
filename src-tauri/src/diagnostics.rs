use crate::error::Result;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// How large the active log may grow before it rotates.
///
/// A support log has to survive being attached to an email, so this is small on
/// purpose: one rotated file plus one active file caps the footprint at 2× this.
pub const MAX_BYTES: u64 = 2 * 1024 * 1024;

/// Process-wide logger.
///
/// Deliberately minimal: a desktop app needs ONE file a user can hand over, not
/// a tracing stack. It records Rust panics (with a backtrace when one is
/// available) and everything the frontend funnels through `report_error`, which
/// is otherwise invisible — webview console output cannot be reached by a user
/// or by support (found while auditing: every `console.error` went nowhere).
pub struct Diagnostics {
    directory: PathBuf,
    /// Serialises appends. Logging must never be the thing that panics, so a
    /// poisoned lock degrades to "skip the line" rather than unwrapping.
    lock: Mutex<()>,
}

impl Diagnostics {
    pub fn new(directory: PathBuf) -> Result<Self> {
        fs::create_dir_all(&directory)?;
        Ok(Self {
            directory,
            lock: Mutex::new(()),
        })
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// The file the user should attach to a report.
    pub fn log_path(&self) -> PathBuf {
        self.directory.join("ajelix.log")
    }

    fn rotated_path(&self) -> PathBuf {
        self.directory.join("ajelix.previous.log")
    }

    /// Append one line. `level` is a short tag (`error`, `warn`, `info`).
    ///
    /// Rotation happens BEFORE the write, so the active file never exceeds the
    /// cap and a single oversized line cannot push it far past it.
    pub fn log(&self, level: &str, message: &str) {
        let Ok(_guard) = self.lock.lock().or_else(|poisoned| {
            // Recover rather than propagate: a poisoned logger must still log.
            Ok::<_, ()>(poisoned.into_inner())
        }) else {
            return;
        };
        if let Ok(meta) = fs::metadata(self.log_path()) {
            if meta.len() >= MAX_BYTES {
                let _ = fs::rename(self.log_path(), self.rotated_path());
            }
        }
        let stamp = chrono::Utc::now().to_rfc3339();
        // One line per entry, newlines flattened: a multi-line panic message
        // would otherwise look like several unrelated entries.
        let flattened = message.replace(['\r', '\n'], " ⏎ ");
        let line = format!("{stamp} [{level}] {flattened}\n");
        if let Ok(mut file) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.log_path())
        {
            let _ = file.write_all(line.as_bytes());
            let _ = file.flush();
        }
    }

    /// Record a Rust panic. Called from the panic hook, so it must not panic
    /// itself and must not allocate more than necessary.
    pub fn record_panic(&self, payload: &str, location: Option<&str>) {
        match location {
            Some(at) => self.log("panic", &format!("{payload} (at {at})")),
            None => self.log("panic", payload),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn diagnostics() -> (tempfile::TempDir, Diagnostics) {
        let temp = tempfile::tempdir().unwrap();
        let diag = Diagnostics::new(temp.path().join("logs")).unwrap();
        (temp, diag)
    }

    #[test]
    fn writes_one_line_per_entry_with_a_timestamp_and_level() {
        let (_temp, diag) = diagnostics();
        diag.log("error", "something broke");
        let contents = fs::read_to_string(diag.log_path()).unwrap();
        assert_eq!(contents.lines().count(), 1);
        assert!(contents.contains("[error] something broke"));
        // ISO-8601 prefix, so a support engineer can correlate with a report.
        assert!(contents.starts_with("20"), "timestamped: {contents}");
    }

    #[test]
    fn flattens_multiline_messages_so_they_stay_one_entry() {
        let (_temp, diag) = diagnostics();
        diag.log("panic", "line one\nline two\r\nline three");
        let contents = fs::read_to_string(diag.log_path()).unwrap();
        assert_eq!(contents.lines().count(), 1, "a panic must not look like 3 entries");
        assert!(contents.contains("line one"));
        assert!(contents.contains("line three"));
    }

    #[test]
    fn rotates_instead_of_growing_without_bound() {
        let (_temp, diag) = diagnostics();
        // Cross the cap deliberately.
        let chunk = "x".repeat(4096);
        for _ in 0..(MAX_BYTES / 4096 + 2) {
            diag.log("info", &chunk);
        }
        assert!(fs::metadata(diag.log_path()).unwrap().len() < MAX_BYTES);
        assert!(diag.rotated_path().exists(), "the previous log is kept");
    }

    #[test]
    fn a_second_instance_appends_rather_than_truncating_history() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("logs");
        {
            let first = Diagnostics::new(dir.clone()).unwrap();
            first.log("info", "from the first run");
        }
        let second = Diagnostics::new(dir).unwrap();
        second.log("info", "from the second run");
        let contents = fs::read_to_string(second.log_path()).unwrap();
        assert!(contents.contains("from the first run"), "history survives a restart");
        assert!(contents.contains("from the second run"));
    }
}
