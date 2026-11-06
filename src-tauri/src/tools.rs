use crate::approvals::{ApprovalBroker, ApprovalRequest};
use crate::error::{error, Result};
use crate::process::{self, ProcessOutput};
use crate::workspace::{SearchMatch, Workspace};
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

pub type ApprovalNotifier = Arc<dyn Fn(ApprovalRequest) + Send + Sync>;

#[derive(Clone)]
pub struct LocalTools {
    workspace: Arc<Workspace>,
    approvals: ApprovalBroker,
    notifier: ApprovalNotifier,
}

impl LocalTools {
    pub fn new(
        workspace: Arc<Workspace>,
        approvals: ApprovalBroker,
        notifier: ApprovalNotifier,
    ) -> Self {
        Self {
            workspace,
            approvals,
            notifier,
        }
    }

    pub async fn read(&self, project_id: &str, path: &str) -> Result<String> {
        let workspace = self.workspace.clone();
        let project_id = project_id.to_owned();
        let path = path.to_owned();
        run_blocking(move || workspace.read(&project_id, &path)).await
    }

    pub async fn write(
        &self,
        chat_id: &str,
        project_id: &str,
        path: &str,
        content: &str,
        cancellation: Option<&CancellationToken>,
    ) -> Result<()> {
        self.authorize(chat_id, "write", format!("Write {path}"), cancellation)
            .await?;
        let workspace = self.workspace.clone();
        let project_id = project_id.to_owned();
        let path = path.to_owned();
        let content = content.to_owned();
        run_blocking(move || workspace.write(&project_id, &path, &content)).await
    }

    pub async fn edit(
        &self,
        chat_id: &str,
        project_id: &str,
        path: &str,
        old_text: &str,
        new_text: &str,
        cancellation: Option<&CancellationToken>,
    ) -> Result<()> {
        if old_text.is_empty() {
            return Err(error("edit old text cannot be empty"));
        }
        self.authorize(chat_id, "edit", format!("Edit {path}"), cancellation)
            .await?;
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

    pub async fn bash(
        &self,
        chat_id: &str,
        project_id: &str,
        command: &str,
        timeout: Duration,
        cancellation: Option<CancellationToken>,
    ) -> Result<ProcessOutput> {
        self.authorize(
            chat_id,
            "bash",
            format!("Run shell command: {command}"),
            cancellation.as_ref(),
        )
        .await?;
        let cwd = self.workspace.project_root(project_id)?;
        process::run_shell(
            command,
            Some(&cwd),
            timeout.min(Duration::from_secs(120)),
            cancellation.unwrap_or_default(),
        )
        .await
    }

    async fn authorize(
        &self,
        chat_id: &str,
        tool: &str,
        summary: String,
        cancellation: Option<&CancellationToken>,
    ) -> Result<()> {
        let (request_id, receiver) = self.approvals.register()?;
        let request = ApprovalRequest {
            request_id,
            chat_id: chat_id.to_owned(),
            tool: tool.to_owned(),
            summary,
        };
        (self.notifier)(request.clone());
        self.approvals.wait(request, receiver, cancellation).await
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
