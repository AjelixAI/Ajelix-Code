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

#[derive(Debug, Clone)]
pub struct Workspace {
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchMatch {
    pub path: String,
    pub line_number: usize,
    pub column: usize,
    pub line: String,
}

impl Workspace {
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

    pub async fn git_diff(&self, project_id: &str, path: Option<&str>) -> Result<String> {
        let root = self.project_root(project_id)?;
        let mut args = vec![
            "diff".to_owned(),
            "--no-ext-diff".to_owned(),
            "--".to_owned(),
        ];
        if let Some(path) = path {
            let path = resolve_at_root(&root, path)?;
            let path = relative_display(&root, &path)?;
            if !path.is_empty() {
                args.push(path);
            }
        }
        self.run_git(root, args).await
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
        workspace: Workspace,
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
            workspace: Workspace::new(storage),
            root,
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
}
