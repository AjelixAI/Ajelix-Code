mod files;
mod git;
mod grants;
mod search;
#[cfg(test)]
mod tests;

pub use grants::{shell_approval_matches, shell_approval_pattern};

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
/// Binary import/upload limit (2 GiB): matches the frontend attachment cap so
/// multi-hundred-MB videos and datasets copy/stream cleanly to disk without
/// relaxing the 24 MiB text/editor/diff read ceiling above.
pub const MAX_WORKSPACE_UPLOAD_BYTES: u64 = 2 * 1024 * 1024 * 1024;
pub const MAX_EXTERNAL_IMAGE_BYTES: u64 = 12 * 1024 * 1024;
pub const DEFAULT_SEARCH_LIMIT: usize = 100;
pub const MAX_SEARCH_LIMIT: usize = 1000;
/// Cap per-file reads during grep (2 MiB): source files are well under this;
/// huge minified bundles, SQL dumps, and data blobs are skipped before open().
const MAX_GREP_FILE_BYTES: u64 = 2 * 1024 * 1024;
const BINARY_SNIFF_BYTES: usize = 8192;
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedEntry {
    pub path: String,
    pub name: String,
    pub size: u64,
    pub is_dir: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    /// Ephemeral worktree roots scoped to parallel subagents so isolated
    /// checkouts never pollute the persisted project registry or sidebar.
    ephemeral_roots: Arc<std::sync::RwLock<std::collections::HashMap<String, PathBuf>>>,
    /// Per-root contiguous byte-slab path arenas for sub-millisecond `glob`
    /// queries without repeated filesystem walks.
    path_arenas: Arc<std::sync::RwLock<std::collections::HashMap<PathBuf, Arc<crate::path_arena::PathArena>>>>,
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
        Self {
            storage,
            ephemeral_roots: Arc::new(std::sync::RwLock::new(std::collections::HashMap::new())),
            path_arenas: Arc::new(std::sync::RwLock::new(std::collections::HashMap::new())),
        }
    }

    pub fn register_ephemeral_root(&self, scope_id: &str, root: PathBuf) {
        if let Ok(mut map) = self.ephemeral_roots.write() {
            map.insert(scope_id.to_owned(), root);
        }
    }

    pub fn unregister_ephemeral_root(&self, scope_id: &str) {
        if let Ok(mut map) = self.ephemeral_roots.write() {
            map.remove(scope_id);
        }
    }

    pub fn project_root(&self, project_id: &str) -> Result<PathBuf> {
        let raw_path = if let Some(ephemeral) = self
            .ephemeral_roots
            .read()
            .ok()
            .and_then(|map| map.get(project_id).cloned())
        {
            ephemeral
        } else {
            PathBuf::from(self.storage.get_project(project_id)?.path)
        };
        let root = fs::canonicalize(&raw_path).map_err(|e| {
            error(format!(
                "failed to open workspace root {}: {e}",
                raw_path.display()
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
