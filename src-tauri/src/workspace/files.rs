use super::grants::expand_home;
use super::*;

impl FileTree {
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
        Storage::atomic_write(&path, content)?;
        self.invalidate_path_arena(&root);
        Ok(())
    }

    pub fn write(&self, project_id: &str, path: &str, content: &str) -> Result<()> {
        if content.len() as u64 > MAX_WORKSPACE_FILE_BYTES {
            return Err(error(format!(
                "content exceeds {MAX_WORKSPACE_FILE_BYTES} byte write limit"
            )));
        }
        let root = self.project_root(project_id)?;
        let path = resolve_at_root(&root, path)?;
        Storage::atomic_write(&path, content.as_bytes())?;
        self.invalidate_path_arena(&root);
        Ok(())
    }

    pub fn mkdir(&self, project_id: &str, path: &str) -> Result<()> {
        let root = self.project_root(project_id)?;
        let path = resolve_at_root(&root, path)?;
        fs::create_dir_all(path)?;
        self.invalidate_path_arena(&root);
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
        self.invalidate_path_arena(&root);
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
        copy_entry(&root, &source, &target)?;
        self.invalidate_path_arena(&root);
        Ok(())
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
        self.invalidate_path_arena(&root);
        Ok(())
    }

    /// Native OS file/folder import: copies external paths directly on disk
    /// into `target_dir` inside the project root via streaming `std::fs::copy`
    /// (zero WebView2 IPC serialization, zero JS heap overhead — handles
    /// multi-hundred-MB videos and folders in milliseconds).
    pub fn import_external_paths(
        &self,
        project_id: &str,
        target_dir: &str,
        source_paths: &[String],
    ) -> Result<Vec<ImportedEntry>> {
        let root = self.project_root(project_id)?;
        let trimmed_dir = target_dir.trim().trim_matches('/');
        let dest_base = if trimmed_dir.is_empty() {
            root.clone()
        } else {
            resolve_at_root(&root, trimmed_dir)?
        };
        fs::create_dir_all(&dest_base)?;

        let mut imported = Vec::new();
        for raw_src in source_paths {
            let trimmed = raw_src.trim();
            if trimmed.is_empty() {
                continue;
            }
            let src = PathBuf::from(trimmed);
            let meta = fs::metadata(&src).map_err(|err| {
                error(format!("could not read '{}': {err}", src.display()))
            })?;
            let name = src
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|n| !n.is_empty() && *n != "." && *n != "..")
                .ok_or_else(|| error(format!("invalid source filename: '{}'", src.display())))?
                .to_owned();

            let rel_target = if trimmed_dir.is_empty() {
                name.clone()
            } else {
                format!("{trimmed_dir}/{name}")
            };
            let target = resolve_at_root(&root, &rel_target)?;
            reject_root_mutation(&root, &target)?;

            if meta.is_file() {
                if meta.len() > MAX_WORKSPACE_UPLOAD_BYTES {
                    return Err(error(format!(
                        "'{}' exceeds the {} MB upload limit",
                        name,
                        MAX_WORKSPACE_UPLOAD_BYTES / (1024 * 1024)
                    )));
                }
                let same_file = match (fs::canonicalize(&src), fs::canonicalize(&target)) {
                    (Ok(a), Ok(b)) => a == b,
                    _ => false,
                };
                if !same_file {
                    if let Some(parent) = target.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    fs::copy(&src, &target)?;
                }
                imported.push(ImportedEntry {
                    path: relative_display(&root, &target)?,
                    name,
                    size: meta.len(),
                    is_dir: false,
                });
            } else if meta.is_dir() {
                let canonical_src = fs::canonicalize(&src)?;
                if let Ok(canonical_base) = fs::canonicalize(&dest_base) {
                    if canonical_base == canonical_src || canonical_base.starts_with(&canonical_src) {
                        return Err(error(format!("cannot copy folder '{name}' into itself")));
                    }
                }
                fs::create_dir_all(&target)?;
                imported.push(ImportedEntry {
                    path: relative_display(&root, &target)?,
                    name: name.clone(),
                    size: 0,
                    is_dir: true,
                });
                for entry in WalkDir::new(&src).follow_links(false) {
                    let entry = entry.map_err(|err| error(err.to_string()))?;
                    let rel = entry
                        .path()
                        .strip_prefix(&src)
                        .map_err(|err| error(err.to_string()))?;
                    if rel.as_os_str().is_empty() {
                        continue;
                    }
                    if rel.components().any(|c| c.as_os_str() == ".git") {
                        continue;
                    }
                    let dst = target.join(rel);
                    let ft = entry.file_type();
                    if ft.is_symlink() {
                        continue;
                    }
                    if ft.is_dir() {
                        fs::create_dir_all(&dst)?;
                    } else if ft.is_file() {
                        let fmeta = entry.metadata().map_err(|err| error(err.to_string()))?;
                        if fmeta.len() > MAX_WORKSPACE_UPLOAD_BYTES {
                            return Err(error(format!(
                                "'{}' exceeds the {} MB upload limit",
                                entry.file_name().to_string_lossy(),
                                MAX_WORKSPACE_UPLOAD_BYTES / (1024 * 1024)
                            )));
                        }
                        if let Some(parent) = dst.parent() {
                            fs::create_dir_all(parent)?;
                        }
                        fs::copy(entry.path(), &dst)?;
                        imported.push(ImportedEntry {
                            path: relative_display(&root, &dst)?,
                            name: entry.file_name().to_string_lossy().into_owned(),
                            size: fmeta.len(),
                            is_dir: false,
                        });
                    }
                }
            }
        }
        if !imported.is_empty() {
            self.invalidate_path_arena(&root);
        }
        Ok(imported)
    }

    fn upload_staging_path(root: &Path, upload_id: &str) -> Result<PathBuf> {
        let valid = !upload_id.is_empty()
            && upload_id.len() <= 64
            && upload_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if !valid {
            return Err(error("invalid upload_id"));
        }
        Ok(root.join(format!(".ajelix-upload-{upload_id}.tmp")))
    }

    /// Appends one raw binary chunk (up to 2 GiB total) to a project-scoped
    /// staging file. Used for browser `File` objects (clipboard paste / HTML
    /// file inputs) so large files never serialize through JSON IPC.
    pub fn upload_write_chunk(
        &self,
        project_id: &str,
        upload_id: &str,
        reset: bool,
        chunk: &[u8],
    ) -> Result<u64> {
        use std::io::Write;
        let root = self.project_root(project_id)?;
        let staging = Self::upload_staging_path(&root, upload_id)?;
        let current_len = if reset {
            0
        } else {
            fs::metadata(&staging).map(|m| m.len()).unwrap_or(0)
        };
        let next_len = current_len.saturating_add(chunk.len() as u64);
        if next_len > MAX_WORKSPACE_UPLOAD_BYTES {
            let _ = fs::remove_file(&staging);
            return Err(error(format!(
                "file exceeds the {} MB upload limit",
                MAX_WORKSPACE_UPLOAD_BYTES / (1024 * 1024)
            )));
        }
        let mut file = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(reset)
            .append(!reset)
            .open(&staging)?;
        file.write_all(chunk)?;
        Ok(next_len)
    }

    /// Atomically moves a completed staged upload into its final project path.
    pub fn upload_finish(
        &self,
        project_id: &str,
        upload_id: &str,
        target_path: &str,
    ) -> Result<u64> {
        let root = self.project_root(project_id)?;
        let staging = Self::upload_staging_path(&root, upload_id)?;
        let meta = fs::metadata(&staging)
            .map_err(|_| error("staged upload not found"))?;
        let target = resolve_at_root(&root, target_path)?;
        reject_root_mutation(&root, &target)?;
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        // Windows `fs::rename` fails when replacing an existing file.
        if target.exists() {
            if target.is_dir() {
                let _ = fs::remove_file(&staging);
                return Err(error("destination path is a directory"));
            }
            fs::remove_file(&target)?;
        }
        fs::rename(&staging, &target)?;
        self.invalidate_path_arena(&root);
        Ok(meta.len())
    }

    /// Removes a partial staged upload on failure/cancel.
    pub fn upload_abort(&self, project_id: &str, upload_id: &str) -> Result<()> {
        let root = self.project_root(project_id)?;
        let staging = Self::upload_staging_path(&root, upload_id)?;
        if staging.exists() {
            let _ = fs::remove_file(&staging);
        }
        Ok(())
    }

    /// Reads one external image file (bounded to 12 MiB and image extensions)
    /// so composer native drag/drop and native file picks can still compress
    /// and inline vision attachments while non-image files copy directly on disk.
    pub fn read_external_image_bytes(source_path: &str) -> Result<Vec<u8>> {
        let src = PathBuf::from(source_path.trim());
        let ext = src
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        if !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif") {
            return Err(error("unsupported image extension"));
        }
        Storage::bounded_read(&src, MAX_EXTERNAL_IMAGE_BYTES)
    }

    /// Read a file OUTSIDE the project root, from a granted directory.
    ///
    /// Enforces `external_directory` permission. Everything inside a
    /// project is scoped by `resolve_at_root`; anything outside is DENIED unless
    /// this project has granted that directory. A read grant is enough here.
    ///
    /// The denial is a distinct, nameable error so the agent can SAY what it
    /// needs ("allow read on ~/reference") instead of reporting a generic
    /// failure — the client can then answer an `ask` prompt to grant access.
    pub fn read_external(&self, project_id: &str, absolute: &str) -> Result<String> {
        let path = self.resolve_external(project_id, absolute, Access::Read)?;
        let bytes = Storage::bounded_read(&path, MAX_WORKSPACE_FILE_BYTES)?;
        String::from_utf8(bytes).map_err(|_| error("external file is not valid UTF-8"))
    }

    /// Read raw bytes of a file OUTSIDE the project root, from a granted directory
    /// (used for native image and PDF reads via `read_file`).
    pub fn read_external_bytes(&self, project_id: &str, absolute: &str) -> Result<Vec<u8>> {
        let path = self.resolve_external(project_id, absolute, Access::Read)?;
        Storage::bounded_read(&path, MAX_WORKSPACE_FILE_BYTES)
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

