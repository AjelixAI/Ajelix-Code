use crate::error::{error, Result};
use crate::process::{self, ProcessOutput};
use crate::workspace::{FileTree, SearchMatch};
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub struct LocalTools {
    workspace: Arc<FileTree>,
}

impl LocalTools {
    pub fn new(workspace: Arc<FileTree>) -> Self {
        Self { workspace }
    }

    pub async fn read(&self, project_id: &str, path: &str) -> Result<String> {
        let workspace = self.workspace.clone();
        let project_id = project_id.to_owned();
        let path = path.to_owned();
        run_blocking(move || workspace.read(&project_id, &path)).await
    }

    /// Read an absolute path OUTSIDE the project, if a grant covers it.
    /// Read-only on purpose: a grant lets the agent consult reference material,
    /// never modify it.
    pub async fn read_external(&self, project_id: &str, path: &str) -> Result<String> {
        let workspace = self.workspace.clone();
        let project_id = project_id.to_owned();
        let path = path.to_owned();
        run_blocking(move || workspace.read_external(&project_id, &path)).await
    }

    pub async fn write(
        &self,
        _chat_id: &str,
        project_id: &str,
        path: &str,
        content: &str,
        _cancellation: Option<&CancellationToken>,
    ) -> Result<()> {
        let workspace = self.workspace.clone();
        let project_id = project_id.to_owned();
        let path = path.to_owned();
        let content = content.to_owned();
        run_blocking(move || workspace.write(&project_id, &path, &content)).await
    }

    pub async fn edit(
        &self,
        _chat_id: &str,
        project_id: &str,
        path: &str,
        old_text: &str,
        new_text: &str,
        _cancellation: Option<&CancellationToken>,
    ) -> Result<()> {
        if old_text.is_empty() {
            return Err(error("edit old text cannot be empty"));
        }
        let workspace = self.workspace.clone();
        let project_id = project_id.to_owned();
        let path = path.to_owned();
        let old_text = old_text.to_owned();
        let new_text = new_text.to_owned();
        run_blocking(move || {
            let current = workspace.read(&project_id, &path)?;
            let matches = current.match_indices(&old_text).count();
            if matches != 1 {
                return Err(error(format!(
                    "edit expected exactly one match, found {matches}"
                )));
            }
            let updated = current.replacen(&old_text, &new_text, 1);
            workspace.write(&project_id, &path, &updated)
        })
        .await
    }

    pub async fn search(
        &self,
        project_id: &str,
        query: &str,
        limit: Option<usize>,
    ) -> Result<Vec<SearchMatch>> {
        let workspace = self.workspace.clone();
        let project_id = project_id.to_owned();
        let query = query.to_owned();
        run_blocking(move || workspace.search(&project_id, &query, limit)).await
    }

    /// Find files by glob pattern, scoped to the project root.
    pub async fn glob(
        &self,
        project_id: &str,
        pattern: &str,
        limit: Option<usize>,
    ) -> Result<Vec<crate::workspace::SearchMatch>> {
        let workspace = self.workspace.clone();
        let project_id = project_id.to_owned();
        let pattern = pattern.to_owned();
        run_blocking(move || workspace.glob(&project_id, &pattern, limit)).await
    }

    /// Write an absolute path outside the project, if a WRITE grant covers it.
    pub async fn write_external(
        &self,
        project_id: &str,
        path: &str,
        content: &str,
    ) -> Result<()> {
        let workspace = self.workspace.clone();
        let project_id = project_id.to_owned();
        let path = path.to_owned();
        let content = content.to_owned();
        run_blocking(move || workspace.write_external(&project_id, &path, &content)).await
    }

    /// The project's shell consent level. A failed settings read falls back to
    /// the same default the workspace uses, so a corrupt file cannot trap a
    /// user behind prompts they cannot dismiss.
    pub fn shell_approval_mode(&self, project_id: &str) -> crate::workspace::ShellApprovalMode {
        self.workspace.shell_approval_mode(project_id)
    }

    /// Does a saved approval already cover this command for this project?
    pub async fn shell_is_approved(&self, project_id: &str, command: &str) -> bool {
        let workspace = self.workspace.clone();
        let project_id = project_id.to_owned();
        let command = command.to_owned();
        run_blocking(move || workspace.shell_is_approved(&project_id, &command))
            .await
            .unwrap_or(false)   // fail closed: no read, no approval
    }

    /// Save the pattern a command generalises to (None when it should stay
    /// one-shot).
    pub async fn approve_shell_pattern(
        &self,
        project_id: &str,
        command: &str,
    ) -> Result<Option<String>> {
        let workspace = self.workspace.clone();
        let project_id = project_id.to_owned();
        let command = command.to_owned();
        run_blocking(move || workspace.approve_shell_pattern(&project_id, &command)).await
    }

    pub async fn bash(
        &self,
        _chat_id: &str,
        project_id: &str,
        command: &str,
        timeout: Duration,
        cancellation: Option<CancellationToken>,
    ) -> Result<ProcessOutput> {
        let cwd = self.workspace.project_root(project_id)?;
        process::run_shell(
            command,
            Some(&cwd),
            timeout.min(Duration::from_secs(120)),
            cancellation.unwrap_or_default(),
        )
        .await
    }
}

async fn run_blocking<T, F>(operation: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T> + Send + 'static,
{
    tokio::task::spawn_blocking(operation)
        .await
        .map_err(|e| error(format!("blocking tool failed: {e}")))?
}
