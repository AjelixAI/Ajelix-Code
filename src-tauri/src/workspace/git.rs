use super::*;

impl FileTree {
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
            root.clone(),
            vec!["switch".to_owned(), "--".to_owned(), branch.to_owned()],
        )
        .await?;
        self.invalidate_path_arena(&root);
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

    /// The current branch name, or `None` on a detached HEAD.
    pub async fn git_current_branch(&self, project_id: &str) -> Result<Option<String>> {
        let root = self.project_root(project_id)?;
        let branch = self
            .run_git(
                root,
                vec!["rev-parse".into(), "--abbrev-ref".into(), "HEAD".into()],
            )
            .await?;
        let branch = branch.trim();
        if branch.is_empty() || branch == "HEAD" {
            Ok(None)
        } else {
            Ok(Some(branch.to_owned()))
        }
    }

    /// Create and switch to a branch, refusing to clobber an existing one.
    ///
    /// Refusing matters: silently reusing a branch name would mix this change
    /// with unrelated work already on that branch, and the diff a reviewer sees
    /// would no longer be this change.
    pub async fn git_create_branch(&self, project_id: &str, branch: &str) -> Result<String> {
        let root = self.project_root(project_id)?;
        let branch = valid_branch_name(branch)?;
        self.run_git(
            root,
            vec!["switch".into(), "-c".into(), branch.clone()],
        )
        .await?;
        Ok(branch)
    }

    /// Stage everything and commit. Returns the short hash and subject.
    ///
    /// An empty working tree is a USER error, not a silent success: reporting
    /// "committed" when nothing changed would let an agent claim progress it did
    /// not make.
    pub async fn git_commit_all(&self, project_id: &str, message: &str) -> Result<String> {
        let root = self.project_root(project_id)?;
        let message = message.trim();
        if message.is_empty() {
            return Err(error("a commit message is required"));
        }
        self.run_git(root.clone(), vec!["add".into(), "-A".into()])
            .await?;
        let staged = self
            .run_git(
                root.clone(),
                vec!["diff".into(), "--cached".into(), "--name-only".into()],
            )
            .await?;
        if staged.trim().is_empty() {
            return Err(error(
                "nothing to commit: the working tree has no staged changes",
            ));
        }
        // `-F -` would need stdin; an argument is enough and avoids a heredoc.
        self.run_git(
            root.clone(),
            vec!["commit".into(), "-m".into(), message.to_owned()],
        )
        .await?;
        let summary = self
            .run_git(
                root,
                vec!["log".into(), "-1".into(), "--pretty=%h %s".into()],
            )
            .await?;
        Ok(summary.trim().to_owned())
    }

    /// What a reviewer needs: the branch, the commit count over `base`, and the
    /// full diff. Kept read-only so it can be shown before anything is pushed.
    pub async fn git_review(&self, project_id: &str, base: &str) -> Result<String> {
        let root = self.project_root(project_id)?;
        let base = base.trim();
        if base.is_empty() {
            return Err(error("a base branch is required"));
        }
        let branch = self.git_current_branch(project_id).await?;
        let branch = branch.unwrap_or_else(|| "(detached HEAD)".to_owned());

        let commits = self
            .run_git(
                root.clone(),
                vec![
                    "log".into(),
                    "--oneline".into(),
                    format!("{base}..HEAD"),
                ],
            )
            .await
            .unwrap_or_default();
        if commits.trim().is_empty() {
            return Err(error(format!(
                "no commits on {branch} that are not already on {base}"
            )));
        }
        let stat = self
            .run_git(
                root.clone(),
                vec![
                    "diff".into(),
                    "--stat".into(),
                    format!("{base}...HEAD"),
                ],
            )
            .await
            .unwrap_or_default();
        let patch = self
            .run_git(
                root,
                vec!["diff".into(), format!("{base}...HEAD")],
            )
            .await
            .unwrap_or_default();

        Ok(format!(
            "branch: {branch}\nbase: {base}\n\ncommits:\n{}\nfiles:\n{}\ndiff:\n{}",
            commits.trim(),
            stat.trim(),
            patch
        ))
    }

    /// Create an isolated detached `git worktree` outside the user's repository
    /// (under `<app_data>/worktrees/<project_id>/<label>-<short_id>`) so
    /// parallel subagents can edit and test code concurrently without colliding
    /// on the main working tree.
    pub async fn create_worktree(&self, project_id: &str, label: &str) -> Result<PathBuf> {
        let root = self.project_root(project_id)?;
        let clean_label: String = label
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' })
            .take(24)
            .collect();
        let short_id = &uuid::Uuid::new_v4().simple().to_string()[..8];
        let wt_dir = self
            .storage
            .root()
            .join("worktrees")
            .join(project_id)
            .join(format!("{}-{short_id}", if clean_label.is_empty() { "agent" } else { &clean_label }));
        if let Some(parent) = wt_dir.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let target = wt_dir.to_string_lossy().into_owned();
        self.run_git(
            root,
            vec![
                "worktree".into(),
                "add".into(),
                "--detach".into(),
                target,
                "HEAD".into(),
            ],
        )
        .await?;
        Ok(wt_dir)
    }

    /// Summarize changes made inside an isolated worktree (`status` + `diff`).
    pub async fn worktree_diff(&self, worktree_path: &Path) -> Result<String> {
        let status = self
            .run_git(
                worktree_path.to_path_buf(),
                vec!["status".into(), "--short".into()],
            )
            .await
            .unwrap_or_default();
        let diff = self
            .run_git(worktree_path.to_path_buf(), vec!["diff".into()])
            .await
            .unwrap_or_default();
        if status.trim().is_empty() && diff.trim().is_empty() {
            return Ok(String::new());
        }
        Ok(format!(
            "files:\n{}\n\ndiff:\n{}",
            status.trim(),
            diff.chars().take(12_000).collect::<String>()
        ))
    }

    /// Cleanly remove an isolated git worktree created via `create_worktree`.
    pub async fn remove_worktree(&self, project_id: &str, worktree_path: &Path) -> Result<()> {
        let root = self.project_root(project_id)?;
        let target = worktree_path.to_string_lossy().into_owned();
        let _ = self
            .run_git(
                root,
                vec![
                    "worktree".into(),
                    "remove".into(),
                    "--force".into(),
                    target,
                ],
            )
            .await;
        if worktree_path.exists() {
            let _ = std::fs::remove_dir_all(worktree_path);
        }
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

/// Reject a branch name git would refuse, BEFORE switching — and reject the
/// shell metacharacters that would make it a command fragment rather than an
/// argument.
fn valid_branch_name(branch: &str) -> Result<String> {
    let branch = branch.trim();
    if branch.is_empty() {
        return Err(error("a branch name is required"));
    }
    if branch.len() > 100 {
        return Err(error("branch name is too long"));
    }
    let bad = branch
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\'));
    if bad
        || branch.contains("..")
        || branch.starts_with('-')
        || branch.ends_with('/')
        || branch.ends_with(".lock")
    {
        return Err(error(format!("invalid branch name: {branch}")));
    }
    Ok(branch.to_owned())
}

pub(super) fn parse_porcelain(raw: &str) -> Vec<GitChange> {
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

