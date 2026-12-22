use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use ajelix_desktop_lib::auth::{AuthManager, AuthStatus, BillingSummary, ModelSummary};
use ajelix_desktop_lib::engine_host::EngineHost;
use ajelix_desktop_lib::error::{error, Result};
use ajelix_desktop_lib::mcp::McpService;
use ajelix_desktop_lib::models::{AgentDefinition, ChatSummary, Playbook, Project};
use ajelix_desktop_lib::products::ProductStore;
use ajelix_desktop_lib::provider_config::{
    self, ProviderTestResult, ProviderView, UpsertProviderRequest,
};
use ajelix_desktop_lib::secrets::KeyringSecrets;
use ajelix_desktop_lib::storage::Storage;
use ajelix_desktop_lib::workspace::FileTree;
use chrono::Utc;
use uuid::Uuid;

/// Shared headless runtime — identical storage, auth, providers, MCP, and
/// `EngineHost` to AjelixCode Desktop (`com.ajelix.desktop`).
pub struct CliRuntime {
    pub storage: Arc<Storage>,
    pub products: ProductStore,
    pub auth: Arc<AuthManager>,
    pub engine: EngineHost,
}

impl CliRuntime {
    pub fn open(data_dir_override: Option<PathBuf>) -> Result<Self> {
        let data_dir = resolve_data_dir(data_dir_override)?;
        let storage = Arc::new(Storage::new(data_dir)?);
        let _ = storage.reconcile_stale_runs();
        let products = ProductStore::new(storage.clone());
        let workspace = Arc::new(FileTree::new(storage.clone()));
        let mcp = McpService::new(Arc::new(KeyringSecrets));
        let auth = Arc::new(AuthManager::new(storage.root().to_path_buf()));
        let engine = EngineHost::new(
            storage.clone(),
            products.clone(),
            workspace,
            mcp,
            auth.clone(),
        );
        Ok(Self {
            storage,
            products,
            auth,
            engine,
        })
    }

    /// Find an existing AjelixCode project matching `cwd`, or register `cwd` as
    /// a project so CLI and Desktop share the exact same sessions for this folder.
    pub fn ensure_project(&self, cwd: &Path) -> Result<Project> {
        let canonical = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
        let canonical_str = normalize_path_str(&canonical);
        for existing in self.storage.list_projects()? {
            let ex_path = std::fs::canonicalize(&existing.path)
                .map(|p| normalize_path_str(&p))
                .unwrap_or_else(|_| normalize_path_str(Path::new(&existing.path)));
            if paths_equal(&ex_path, &canonical_str) {
                return Ok(existing);
            }
        }
        let name = canonical
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("workspace")
            .to_string();
        let now = Utc::now().to_rfc3339();
        let project = Project {
            id: Uuid::new_v4().to_string(),
            name,
            path: canonical_str,
            created_at: now.clone(),
            updated_at: now,
            extra: Default::default(),
        };
        self.storage.save_project(&project)?;
        Ok(project)
    }

    pub async fn auth_status(&self) -> Result<AuthStatus> {
        provider_config::resolve_auth_status(&self.storage, &self.auth).await
    }

    pub async fn models(&self) -> Vec<ModelSummary> {
        provider_config::resolve_models_list(&self.storage, &self.auth)
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|m| match m.category.as_deref() {
                Some(cat) => cat.eq_ignore_ascii_case("agentic"),
                None => true, // keep local/custom provider models (no platform category)
            })
            .collect()
    }

    pub fn agents(&self) -> Vec<AgentDefinition> {
        self.products.agents().unwrap_or_default()
    }

    pub fn recent_chats(&self, project_id: &str) -> Vec<ChatSummary> {
        self.search_chats(project_id, "")
    }

    pub fn search_chats(&self, project_id: &str, query: &str) -> Vec<ChatSummary> {
        let q = query.trim();
        let opt = if q.is_empty() { None } else { Some(q) };
        self.storage
            .list_chats(project_id, opt)
            .unwrap_or_default()
            .into_iter()
            .filter(|c| c.parent_chat_id.is_none())
            .collect()
    }

    pub async fn billing_label(&self) -> Option<String> {
        let b = self.auth.billing_summary().await?;
        Some(format_billing_badge(&b))
    }

    pub fn list_providers(&self) -> Vec<ProviderView> {
        provider_config::list_providers(&self.storage, &KeyringSecrets)
    }

    pub fn upsert_provider(&self, req: UpsertProviderRequest) -> Result<ProviderView> {
        provider_config::upsert_provider(&self.storage, &KeyringSecrets, req)
    }

    pub fn delete_provider(&self, id: &str) -> Result<()> {
        provider_config::delete_provider(&self.storage, &KeyringSecrets, id)
    }

    pub async fn test_provider(&self, req: UpsertProviderRequest) -> ProviderTestResult {
        provider_config::test_provider(&KeyringSecrets, req).await
    }

    pub fn playbooks(&self) -> Vec<Playbook> {
        self.products.playbooks().unwrap_or_default()
    }
}

/// Fast bounded file list for the `@file` composer picker (skips heavy build/VCS dirs).
pub fn list_workspace_files(root: &Path, limit: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if path.is_dir() {
                if matches!(
                    name_str.as_ref(),
                    ".git"
                        | "node_modules"
                        | "target"
                        | "dist"
                        | "build"
                        | ".next"
                        | ".venv"
                        | "__pycache__"
                        | "bin"
                        | "obj"
                ) {
                    continue;
                }
                stack.push(path);
            } else if let Ok(rel) = path.strip_prefix(root) {
                let s = rel.to_string_lossy().replace('\\', "/");
                out.push(s);
                if out.len() >= limit {
                    out.sort();
                    return out;
                }
            }
        }
    }
    out.sort();
    out
}

pub fn format_billing_badge(b: &BillingSummary) -> String {
    let sym = if b.currency.as_deref() == Some("USD") {
        "$"
    } else {
        "€"
    };
    let credits = b.credit_balance_usd;
    let mode = b.access_mode.as_deref().unwrap_or("").to_ascii_lowercase();
    let status = b.billing_status.to_ascii_lowercase();
    if mode == "prepaid" || ((status == "pendingsetup" || status == "canceled") && credits > 0.0) {
        return format!("Prepaid · {sym}{credits:.2}");
    }
    match status.as_str() {
        "active" => "Plan active".to_string(),
        "trialing" => "7-day trial".to_string(),
        "pastdue" => "Payment past due".to_string(),
        "canceled" => "Canceled".to_string(),
        "pendingsetup" => "No plan".to_string(),
        _ => String::new(),
    }
}

/// Resolves the exact same app data directory as Tauri (`com.ajelix.desktop`),
/// honoring `AJELIX_DATA_DIR` first.
pub fn resolve_data_dir(override_dir: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(dir) = override_dir {
        return Ok(dir);
    }
    if let Ok(raw) = std::env::var("AJELIX_DATA_DIR") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Ok(PathBuf::from(trimmed));
        }
    }
    let base = dirs::data_dir()
        .ok_or_else(|| error("could not determine OS application data directory"))?;
    Ok(base.join("com.ajelix.desktop"))
}

pub fn detect_git_branch(cwd: &Path) -> Option<String> {
    let out = Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(cwd)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let branch = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if branch.is_empty() {
        None
    } else {
        Some(branch)
    }
}

fn normalize_path_str(path: &Path) -> String {
    let s = path.to_string_lossy().to_string();
    #[cfg(windows)]
    {
        s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()
    }
    #[cfg(not(windows))]
    {
        s
    }
}

fn paths_equal(a: &str, b: &str) -> bool {
    #[cfg(windows)]
    {
        a.eq_ignore_ascii_case(b)
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}
