//! Shadow git checkpoints and one-click turn rewind.
//!
//! Captures the complete working-tree state (tracked + untracked non-ignored
//! files) before mutating tool calls using a temporary `GIT_INDEX_FILE` and
//! `git write-tree`, stored under `refs/ajelix/checkpoints/<chat_id>/<turn_id>`.
//!
//! Key invariant: **never touches `HEAD`, the user's staging index, `git log`,
//! or `git stash`**. Non-git directories degrade cleanly to `Ok(None)`.

use crate::error::{error, Result};
use crate::process::{run_process, DEFAULT_PROCESS_TIMEOUT};
use serde::{Deserialize, Serialize};
use std::path::Path;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckpointInfo {
    pub chat_id: String,
    pub turn_id: String,
    pub tree_sha: String,
    pub git_ref: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RewindResult {
    pub turn_id: String,
    pub tree_sha: String,
    pub restored: bool,
}

fn sanitize_ref_part(part: &str) -> String {
    let clean: String = part
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if clean.is_empty() {
        "turn".to_owned()
    } else {
        clean
    }
}

pub fn checkpoint_ref(chat_id: &str, turn_id: &str) -> String {
    format!(
        "refs/ajelix/checkpoints/{}/{}",
        sanitize_ref_part(chat_id),
        sanitize_ref_part(turn_id)
    )
}

async fn is_git_repo(repo_root: &Path) -> bool {
    let args = vec![
        "rev-parse".to_owned(),
        "--is-inside-work-tree".to_owned(),
    ];
    run_process(
        "git",
        &args,
        Some(repo_root),
        DEFAULT_PROCESS_TIMEOUT,
        CancellationToken::new(),
    )
    .await
    .map(|o| o.success && o.stdout.trim() == "true")
    .unwrap_or(false)
}

async fn run_git_with_index(
    repo_root: &Path,
    index_file: &Path,
    args: &[&str],
) -> Result<String> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.args(args)
        .current_dir(repo_root)
        .env("GIT_INDEX_FILE", index_file)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.as_std_mut().creation_flags(0x0800_0000);
    }
    let output = cmd
        .output()
        .await
        .map_err(|e| error(format!("git {} failed: {e}", args.join(" "))))?;
    if !output.status.success() {
        return Err(error(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Snapshot the entire working tree into a shadow git tree ref without touching
/// the user's real index or branch history. Returns `Ok(None)` outside git repos.
pub async fn create_checkpoint(
    repo_root: &Path,
    chat_id: &str,
    turn_id: &str,
) -> Result<Option<CheckpointInfo>> {
    if !is_git_repo(repo_root).await {
        return Ok(None);
    }
    let temp = tempfile::tempdir()?;
    let shadow_index = temp.path().join("shadow.index");

    // Stage all non-ignored tracked + untracked files into the temporary index.
    run_git_with_index(repo_root, &shadow_index, &["add", "-A"]).await?;
    let tree_sha = run_git_with_index(repo_root, &shadow_index, &["write-tree"]).await?;
    if tree_sha.is_empty() {
        return Ok(None);
    }

    let git_ref = checkpoint_ref(chat_id, turn_id);
    let update_args = vec![
        "update-ref".to_owned(),
        git_ref.clone(),
        tree_sha.clone(),
    ];
    let res = run_process(
        "git",
        &update_args,
        Some(repo_root),
        DEFAULT_PROCESS_TIMEOUT,
        CancellationToken::new(),
    )
    .await?;
    if !res.success {
        return Err(error(format!(
            "failed to store checkpoint ref: {}",
            res.stderr.trim()
        )));
    }

    Ok(Some(CheckpointInfo {
        chat_id: chat_id.to_owned(),
        turn_id: turn_id.to_owned(),
        tree_sha,
        git_ref,
    }))
}

/// List all shadow checkpoints captured for `chat_id`.
pub async fn list_checkpoints(repo_root: &Path, chat_id: &str) -> Result<Vec<CheckpointInfo>> {
    if !is_git_repo(repo_root).await {
        return Ok(Vec::new());
    }
    let prefix = format!("refs/ajelix/checkpoints/{}/", sanitize_ref_part(chat_id));
    let args = vec![
        "for-each-ref".to_owned(),
        "--format=%(refname) %(objectname)".to_owned(),
        prefix.clone(),
    ];
    let res = run_process(
        "git",
        &args,
        Some(repo_root),
        DEFAULT_PROCESS_TIMEOUT,
        CancellationToken::new(),
    )
    .await?;
    if !res.success {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for line in res.stdout.lines() {
        let mut parts = line.split_whitespace();
        let (Some(git_ref), Some(tree_sha)) = (parts.next(), parts.next()) else {
            continue;
        };
        let turn_id = git_ref
            .strip_prefix(&prefix)
            .unwrap_or(git_ref)
            .to_owned();
        out.push(CheckpointInfo {
            chat_id: chat_id.to_owned(),
            turn_id,
            tree_sha: tree_sha.to_owned(),
            git_ref: git_ref.to_owned(),
        });
    }
    Ok(out)
}

/// Rewind the working tree to the exact state stored in `turn_id`'s shadow tree
/// without modifying `HEAD` or the user's real staging index.
pub async fn restore_checkpoint(
    repo_root: &Path,
    chat_id: &str,
    turn_id: &str,
) -> Result<RewindResult> {
    if !is_git_repo(repo_root).await {
        return Err(error("project folder is not a git repository"));
    }
    let git_ref = checkpoint_ref(chat_id, turn_id);
    let resolve_args = vec![
        "rev-parse".to_owned(),
        "--verify".to_owned(),
        git_ref.clone(),
    ];
    let resolved = run_process(
        "git",
        &resolve_args,
        Some(repo_root),
        DEFAULT_PROCESS_TIMEOUT,
        CancellationToken::new(),
    )
    .await?;
    if !resolved.success {
        return Err(error(format!("checkpoint '{turn_id}' not found")));
    }
    let tree_sha = resolved.stdout.trim().to_owned();

    // Capture current working tree into a temporary index, then diff against
    // the checkpoint tree to remove any files created after the checkpoint,
    // and checkout all files from the checkpoint tree using the shadow index.
    let temp = tempfile::tempdir()?;
    let shadow_index = temp.path().join("restore.index");
    run_git_with_index(repo_root, &shadow_index, &["add", "-A"]).await?;

    // Find files present now that did NOT exist in the checkpoint tree.
    let current_files = run_git_with_index(repo_root, &shadow_index, &["ls-files"]).await?;
    let cp_files_out = run_process(
        "git",
        &[
            "ls-tree".to_owned(),
            "-r".to_owned(),
            "--name-only".to_owned(),
            tree_sha.clone(),
        ],
        Some(repo_root),
        DEFAULT_PROCESS_TIMEOUT,
        CancellationToken::new(),
    )
    .await?;
    let cp_set: std::collections::HashSet<&str> = cp_files_out.stdout.lines().collect();
    for path in current_files.lines() {
        let trimmed = path.trim();
        if !trimmed.is_empty() && !cp_set.contains(trimmed) {
            let full = repo_root.join(trimmed);
            let _ = std::fs::remove_file(&full);
        }
    }

    // Load the checkpoint tree into the shadow index and force-checkout all files
    // into the working tree — leaves the real `.git/index` and `HEAD` untouched!
    run_git_with_index(repo_root, &shadow_index, &["read-tree", "--empty"]).await?;
    run_git_with_index(repo_root, &shadow_index, &["read-tree", &tree_sha]).await?;
    run_git_with_index(repo_root, &shadow_index, &["checkout-index", "-a", "-f"]).await?;

    Ok(RewindResult {
        turn_id: turn_id.to_owned(),
        tree_sha,
        restored: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn git(dir: &Path, args: &[&str]) {
        let owned: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
        let out = run_process(
            "git",
            &owned,
            Some(dir),
            DEFAULT_PROCESS_TIMEOUT,
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert!(out.success, "git {:?} failed: {}", args, out.stderr);
    }

    #[tokio::test]
    async fn checkpoint_and_rewind_restore_files_without_polluting_git_log() {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init"]).await;
        git(dir.path(), &["config", "user.email", "test@ajelix.test"]).await;
        git(dir.path(), &["config", "user.name", "Test"]).await;
        git(dir.path(), &["config", "core.autocrlf", "false"]).await;
        std::fs::write(dir.path().join("app.txt"), "v1\n").unwrap();
        git(dir.path(), &["add", "app.txt"]).await;
        git(dir.path(), &["commit", "-m", "initial"]).await;

        let head_before = run_process(
            "git",
            &["rev-parse".into(), "HEAD".into()],
            Some(dir.path()),
            DEFAULT_PROCESS_TIMEOUT,
            CancellationToken::new(),
        )
        .await
        .unwrap()
        .stdout;

        // Capture checkpoint before agent mutations.
        let cp = create_checkpoint(dir.path(), "chat-1", "turn-1")
            .await
            .unwrap()
            .expect("checkpoint should be created in git repo");
        assert!(!cp.tree_sha.is_empty());

        // Simulate agent editing tracked file + creating a new untracked file.
        std::fs::write(dir.path().join("app.txt"), "mutated\n").unwrap();
        std::fs::write(dir.path().join("extra.txt"), "untracked\n").unwrap();

        let listed = list_checkpoints(dir.path(), "chat-1").await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].turn_id, "turn-1");

        // Rewind to checkpoint.
        let rewound = restore_checkpoint(dir.path(), "chat-1", "turn-1")
            .await
            .unwrap();
        assert!(rewound.restored);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("app.txt")).unwrap(),
            "v1\n"
        );
        assert!(
            !dir.path().join("extra.txt").exists(),
            "untracked file created after checkpoint must be removed on rewind"
        );

        let head_after = run_process(
            "git",
            &["rev-parse".into(), "HEAD".into()],
            Some(dir.path()),
            DEFAULT_PROCESS_TIMEOUT,
            CancellationToken::new(),
        )
        .await
        .unwrap()
        .stdout;
        assert_eq!(head_before, head_after, "HEAD must never move on checkpoint/rewind");
    }
}
