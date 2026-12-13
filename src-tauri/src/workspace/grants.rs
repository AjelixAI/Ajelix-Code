use super::*;

impl FileTree {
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

    pub(super) fn resolved_grants(&self, project_id: &str, access: Access) -> Result<Vec<PathBuf>> {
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

    /// Set a grant's level EXPLICITLY, in either direction.
    ///
    /// `grant_external_directory` is deliberately upgrade-only: re-adding an
    /// existing folder must never silently reduce the access the user already
    /// had. That rule is correct for the ADD path and wrong for a toggle — a
    /// user clicking "read+write" to make a folder read-only got no change at
    /// all, because the write grant refused to be downgraded.
    ///
    /// This is the explicit operation: it sets exactly what was asked, so the
    /// UI can offer a two-way control without weakening the add-path guard.
    pub fn set_external_directory_access(
        &self,
        project_id: &str,
        directory: &str,
        access: Access,
    ) -> Result<PathBuf> {
        let expanded = expand_home(directory.trim());
        let canonical = fs::canonicalize(&expanded)
            .map_err(|e| error(format!("cannot grant {}: {e}", expanded.display())))?;
        let value = canonical.to_string_lossy().into_owned();
        let mut list = self.project_grants(project_id)?;
        match list.iter_mut().find(|grant| grant.path == value) {
            Some(grant) => grant.access = access,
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
    pub(super) fn resolve_external(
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
}

pub(super) fn expand_home(value: &str) -> PathBuf {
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

