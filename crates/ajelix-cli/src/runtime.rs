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
        // Reconcile stale runs & hydrate chat_index off the critical startup
        // path so `ajelix` renders its first frame immediately.
        let bg_storage = storage.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn_blocking(move || {
                let _ = bg_storage.reconcile_stale_runs();
            });
        } else {
            std::thread::spawn(move || {
                let _ = bg_storage.reconcile_stale_runs();
            });
        }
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

    /// Map of `project_id -> project.name` for displaying folder labels when
    /// viewing conversations across all projects in `/resume`.
    pub fn project_names(&self) -> std::collections::HashMap<String, String> {
        self.storage
            .list_projects()
            .unwrap_or_default()
            .into_iter()
            .map(|p| (p.id, p.name))
            .collect()
    }

    /// Instant in-memory filter over either the current project's chats or
    /// every project's chats on this computer (zero disk I/O).
    pub fn search_chats_scoped(
        &self,
        project_id: &str,
        query: &str,
        all_projects: bool,
    ) -> Vec<ChatSummary> {
        if !all_projects {
            return self.search_chats_fast(project_id, query);
        }
        let all: Vec<ChatSummary> = self
            .storage
            .list_all_chats(None)
            .unwrap_or_default()
            .into_iter()
            .filter(|c| c.parent_chat_id.is_none())
            .collect();
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return all;
        }
        let project_names = self.project_names();
        let terms: Vec<&str> = q.split_whitespace().collect();
        all.into_iter()
            .filter(|c| {
                let topic = c.topic.to_ascii_lowercase();
                let updated = c.updated_at.to_ascii_lowercase();
                let id = c.id.to_ascii_lowercase();
                let proj = project_names
                    .get(&c.project_id)
                    .map(|n| n.to_ascii_lowercase())
                    .unwrap_or_default();
                terms.iter().all(|t| {
                    topic.contains(t)
                        || updated.contains(t)
                        || id.contains(t)
                        || proj.contains(t)
                })
            })
            .collect()
    }

    /// Instant in-memory filter over the project's indexed chat summaries
    /// (zero disk I/O — safe to call on every keystroke in `/resume`).
    pub fn search_chats_fast(&self, project_id: &str, query: &str) -> Vec<ChatSummary> {
        let all = self.recent_chats(project_id);
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return all;
        }
        let terms: Vec<&str> = q.split_whitespace().collect();
        all.into_iter()
            .filter(|c| {
                let topic = c.topic.to_ascii_lowercase();
                let updated = c.updated_at.to_ascii_lowercase();
                let id = c.id.to_ascii_lowercase();
                terms
                    .iter()
                    .all(|t| topic.contains(t) || updated.contains(t) || id.contains(t))
            })
            .collect()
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

pub fn resolve_plan_tier_name(b: &BillingSummary) -> &'static str {
    let max_tier = b
        .seats
        .iter()
        .filter(|s| s.count > 0)
        .map(|s| s.tier)
        .max()
        .unwrap_or(0);
    if max_tier >= 100 {
        "Max"
    } else if max_tier >= 50 {
        "Pro"
    } else if max_tier > 0 {
        "Lite"
    } else if b.billing_mode.eq_ignore_ascii_case("BankTransfer") {
        "Enterprise"
    } else {
        "Plan"
    }
}

pub fn format_billing_badge(b: &BillingSummary) -> String {
    let sym = if b
        .currency
        .as_deref()
        .is_some_and(|c| c.eq_ignore_ascii_case("USD"))
    {
        "$"
    } else {
        "€"
    };
    let credits = b.credit_balance_usd;
    let mode = b.access_mode.as_deref().unwrap_or("").to_ascii_lowercase();
    let status = b.billing_status.to_ascii_lowercase();
    let is_bank_transfer = b.billing_mode.eq_ignore_ascii_case("BankTransfer");

    if mode == "prepaid"
        || (!is_bank_transfer && (status == "pendingsetup" || status == "canceled") && credits > 0.0)
    {
        return format!("Prepaid · {sym}{credits:.2}");
    }

    if status == "trialing" || mode == "trial" {
        let pct = b.allowance_used_pct.unwrap_or(0);
        if pct >= 100 && credits > 0.005 {
            return format!("Trial · {pct}% · {sym}{credits:.2}");
        }
        return format!("Trial · {pct}%");
    }

    if status == "active" || mode == "plan" || mode == "invoice" || is_bank_transfer {
        let plan = resolve_plan_tier_name(b);
        let pct = b.allowance_used_pct.unwrap_or(0);
        if pct >= 100 && credits > 0.005 {
            return format!("{plan} · {pct}% · {sym}{credits:.2}");
        }
        return format!("{plan} · {pct}%");
    }

    match status.as_str() {
        "pastdue" => "Past due".to_string(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use ajelix_desktop_lib::auth::BillingSeatTier;

    fn base_summary() -> BillingSummary {
        BillingSummary {
            needs_subscription_setup: false,
            billing_mode: "Stripe".to_string(),
            billing_status: "Active".to_string(),
            can_manage_billing: Some(true),
            credit_balance_usd: 0.0,
            currency: Some("EUR".to_string()),
            access_mode: Some("plan".to_string()),
            can_use_ai: Some(true),
            has_subscription: Some(true),
            allowance_used_pct: Some(24),
            seats: vec![BillingSeatTier { tier: 50, count: 1 }],
        }
    }

    #[test]
    fn formats_plan_name_and_usage_across_all_tiers() {
        let mut s = base_summary();
        assert_eq!(format_billing_badge(&s), "Pro · 24%");

        s.seats = vec![BillingSeatTier { tier: 25, count: 1 }];
        s.allowance_used_pct = Some(7);
        assert_eq!(format_billing_badge(&s), "Lite · 7%");

        s.seats = vec![BillingSeatTier { tier: 100, count: 2 }];
        s.allowance_used_pct = Some(62);
        assert_eq!(format_billing_badge(&s), "Max · 62%");

        // Trialing shows Trial + percentage
        s.billing_status = "Trialing".to_string();
        s.access_mode = Some("trial".to_string());
        s.allowance_used_pct = Some(40);
        assert_eq!(format_billing_badge(&s), "Trial · 40%");

        // Prepaid credits
        s.billing_status = "PendingSetup".to_string();
        s.access_mode = Some("prepaid".to_string());
        s.credit_balance_usd = 8.92;
        assert_eq!(format_billing_badge(&s), "Prepaid · €8.92");
    }
}
