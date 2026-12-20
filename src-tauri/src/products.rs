use crate::error::{error, Result};
use crate::models::{
    AgentDefinition, KnowledgeBase, McpManifest, McpTransport, Playbook, PlaybookRunRecord, Skill,
};
use crate::storage::{validate_id, Storage, MAX_PRODUCT_BYTES};
use chrono::Utc;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

/// The single workspace every product belongs to until multiple workspaces
/// exist. Kept as a constant (not a setting) so the storage layout is stable:
/// `workspaces/<id>/<product>`.
pub const DEFAULT_WORKSPACE_ID: &str = "default";

#[derive(Clone)]
pub struct ProductStore {
    storage: Arc<Storage>,
    registry_lock: Arc<Mutex<()>>,
}

impl ProductStore {
    pub fn new(storage: Arc<Storage>) -> Self {
        Self {
            storage,
            registry_lock: Arc::new(Mutex::new(())),
        }
    }

    /// The root that owns every product (agents, skills, playbooks, knowledge,
    /// MCP). Products are scoped to a WORKSPACE, not to a project folder: a
    /// project is where code lives, a workspace is what the agent knows.
    pub(crate) fn workspace_root(&self) -> PathBuf {
        self.storage
            .root()
            .join("workspaces")
            .join(DEFAULT_WORKSPACE_ID)
    }

    /// The workspace's own record: name + workspace-wide instructions. Stored
    /// beside the products it owns so the two can never drift apart.
    pub fn workspace(&self) -> crate::models::Workspace {
        let path = self.workspace_root().join("workspace.json");
        let now = Utc::now().to_rfc3339();
        let mut item: crate::models::Workspace = Storage::read_json(&path, MAX_PRODUCT_BYTES)
            .unwrap_or_else(|_| crate::models::Workspace {
                id: DEFAULT_WORKSPACE_ID.to_owned(),
                name: "Personal".to_owned(),
                instructions: String::new(),
                created_at: now.clone(),
                updated_at: now,
                extra: Default::default(),
            });
        // A record written before the layout changed must still report the
        // canonical id — the storage path is keyed on it.
        item.id = DEFAULT_WORKSPACE_ID.to_owned();
        item
    }

    pub fn save_workspace(
        &self,
        mut item: crate::models::Workspace,
    ) -> Result<crate::models::Workspace> {
        ensure_content_size(&item.instructions)?;
        let current = self.workspace();
        item.id = DEFAULT_WORKSPACE_ID.to_owned();
        item.name = if item.name.trim().is_empty() {
            current.name
        } else {
            item.name.trim().to_owned()
        };
        item.created_at = if current.created_at.is_empty() {
            Utc::now().to_rfc3339()
        } else {
            current.created_at
        };
        item.updated_at = Utc::now().to_rfc3339();
        Storage::write_json(&self.workspace_root().join("workspace.json"), &item)?;
        Ok(item)
    }

    /// Read a file from the WORKSPACE store by relative path.
    ///
    /// Skills and workspace-scoped files live here, not in a project. The
    /// preview calls `/api/storage/download?scope=workspace`, which previously
    /// ignored the scope and always read the PROJECT — so a skill's SKILL.md
    /// could never be previewed. Paths are confined to the workspace root.
    pub fn read_workspace_file(&self, relative: &str) -> Result<String> {
        let root = self.workspace_root();
        let trimmed = relative.trim_start_matches(['/', '\\']);
        let candidate = root.join(trimmed);
        let resolved = fs::canonicalize(&candidate)
            .map_err(|e| error(format!("cannot read {}: {e}", candidate.display())))?;
        // Compare CANONICAL to CANONICAL. On Windows `canonicalize` returns the
        // `\\?\C:\...` verbatim form while `workspace_root()` is plain, so a
        // raw `starts_with` rejected every legitimate path as "outside the
        // workspace".
        let canonical_root = fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
        if !resolved.starts_with(&canonical_root) {
            return Err(error("path is outside the workspace"));
        }
        fs::read_to_string(&resolved).map_err(|e| error(format!("cannot read {}: {e}", resolved.display())))
    }

    pub fn skills(&self) -> Result<Vec<Skill>> {
        let directory = self.workspace_root().join("skills");
        let mut items = Vec::new();
        for path in directories(&directory)? {
            let mut item: Skill = read_metadata(&path.join("metadata.json"))?;
            item.content = read_content(&path.join("SKILL.md"))?;
            items.push(item);
        }
        let mut unique = Vec::new();
        for item in items {
            if let Some(index) = unique
                .iter()
                .position(|existing: &Skill| existing.name.eq_ignore_ascii_case(&item.name))
            {
                if item.updated_at > unique[index].updated_at {
                    unique[index] = item;
                }
            } else {
                unique.push(item);
            }
        }
        unique.sort_by_key(|item| item.name.to_lowercase());
        Ok(unique)
    }

    pub fn save_skill(&self, mut item: Skill) -> Result<Skill> {
        ensure_content_size(&item.content)?;
        let existing = self
            .skills()?
            .into_iter()
            .find(|skill| skill.name.eq_ignore_ascii_case(&item.name));
        if let Some(existing) = existing {
            if item.id.trim().is_empty() {
                item.id = existing.id;
                if item.created_at.is_empty() {
                    item.created_at = existing.created_at;
                }
            } else if item.id != existing.id {
                return Err(error("a skill with this name already exists"));
            }
        }
        prepare(
            &mut item.id,
            &item.name,
            &mut item.created_at,
            &mut item.updated_at,
        )?;
        let directory = self.workspace_root().join("skills").join(&item.id);
        if item.created_at.is_empty() {
            item.created_at = existing_created_at::<Skill>(&directory.join("metadata.json"))
                .unwrap_or_else(|| item.updated_at.clone());
        }
        write_metadata(&directory.join("metadata.json"), &item)?;
        Storage::atomic_write(&directory.join("SKILL.md"), item.content.as_bytes())?;
        Ok(item)
    }

    pub fn delete_skill(&self, id: &str) -> Result<()> {
        delete_directory(&self.workspace_root().join("skills"), id)
    }

    /// Return the clean on-disk directory for a standalone skill (without
    /// Windows' `\\?\` verbatim prefix).
    pub fn skill_dir(&self, skill_id: &str) -> Option<PathBuf> {
        if skill_id.is_empty() || skill_id.contains(['/', '\\']) || skill_id.contains("..") {
            return None;
        }
        let dir = self.workspace_root().join("skills").join(skill_id);
        let canonical = fs::canonicalize(&dir).ok()?;
        if !canonical.is_dir() {
            return None;
        }
        #[cfg(windows)]
        {
            let text = canonical.to_string_lossy();
            if let Some(stripped) = text.strip_prefix(r"\\?\") {
                return Some(PathBuf::from(stripped));
            }
        }
        Some(canonical)
    }

    /// List bundled supporting files (`scripts/*`, `data/*`, `rules/*`, etc.)
    /// stored inside a standalone skill's directory, excluding `SKILL.md` and
    /// `metadata.json`.
    pub fn skill_bundled_files(&self, skill_id: &str) -> Vec<String> {
        let Some(root) = self.skill_dir(skill_id) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for entry in walkdir::WalkDir::new(&root)
            .max_depth(5)
            .sort_by_file_name()
            .into_iter()
            .filter_entry(|entry| {
                if entry.depth() == 0 {
                    return true;
                }
                if entry.file_type().is_dir() {
                    let name = entry.file_name().to_string_lossy();
                    return !matches!(name.as_ref(), ".git" | "node_modules" | "target" | ".venv");
                }
                true
            })
        {
            let Ok(entry) = entry else { continue };
            if !entry.file_type().is_file() {
                continue;
            }
            let fname = entry.file_name().to_string_lossy();
            if fname.eq_ignore_ascii_case("SKILL.md") || fname.eq_ignore_ascii_case("metadata.json") {
                continue;
            }
            if let Ok(rel) = entry.path().strip_prefix(&root) {
                out.push(rel.to_string_lossy().replace('\\', "/"));
                if out.len() >= 100 {
                    break;
                }
            }
        }
        out
    }

    /// Read one bundled supporting file inside a standalone skill's directory.
    pub fn read_skill_bundled_file(&self, skill_id: &str, relative_file: &str) -> Result<String> {
        let trimmed = relative_file.trim().trim_start_matches(['/', '\\']);
        if trimmed.is_empty()
            || trimmed.split(['/', '\\']).any(|part| part == "..")
            || Path::new(trimmed).is_absolute()
        {
            return Err(error("invalid bundled skill file path"));
        }
        let skill_root = self
            .skill_dir(skill_id)
            .ok_or_else(|| error("skill directory not found"))?;
        let candidate = skill_root.join(trimmed);
        let canonical_root = fs::canonicalize(&skill_root).unwrap_or(skill_root);
        let resolved = fs::canonicalize(&candidate)
            .map_err(|_| error(format!("bundled skill file not found: {trimmed}")))?;
        if !resolved.starts_with(&canonical_root) || !resolved.is_file() {
            return Err(error("bundled skill file escapes the skill directory"));
        }
        let bytes = Storage::bounded_read(&resolved, 512 * 1024)?;
        String::from_utf8(bytes)
            .map_err(|_| error(format!("bundled skill file '{trimmed}' is not UTF-8 text")))
    }

    /// Extract sibling files (`scripts/*`, `data/*`, `rules/*`, etc.) into a
    /// standalone skill's directory so helper scripts can execute natively.
    pub fn write_skill_bundled_files(&self, skill_id: &str, files: &[(String, Vec<u8>)]) -> Result<()> {
        if skill_id.is_empty() || skill_id.contains(['/', '\\']) || skill_id.contains("..") {
            return Err(error("invalid skill id"));
        }
        let root = self.workspace_root().join("skills").join(skill_id);
        fs::create_dir_all(&root).map_err(|e| error(format!("cannot create skill dir: {e}")))?;
        for (rel_path, bytes) in files {
            let trimmed = rel_path.trim().trim_start_matches(['/', '\\']);
            if trimmed.is_empty()
                || !Path::new(trimmed)
                    .components()
                    .all(|c| matches!(c, std::path::Component::Normal(_)))
            {
                continue;
            }
            let lower = trimmed.to_ascii_lowercase();
            if lower == "skill.md" || lower == "metadata.json" {
                continue;
            }
            let dest = root.join(trimmed);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| error(format!("cannot create bundled dir {}: {e}", parent.display())))?;
            }
            Storage::atomic_write(&dest, bytes)?;
        }
        Ok(())
    }

    pub fn agents(&self) -> Result<Vec<AgentDefinition>> {
        let mut items = json_files::<AgentDefinition>(&self.workspace_root().join("agents"))?;
        items.sort_by_key(|item| item.name.to_lowercase());
        Ok(items)
    }

    pub fn save_agent(&self, mut item: AgentDefinition) -> Result<AgentDefinition> {
        prepare(
            &mut item.id,
            &item.name,
            &mut item.created_at,
            &mut item.updated_at,
        )?;
        let path = self.workspace_root().join("agents").join(format!("{}.json", item.id));
        if item.created_at.is_empty() {
            item.created_at = existing_created_at::<AgentDefinition>(&path)
                .unwrap_or_else(|| item.updated_at.clone());
        }
        Storage::write_json(&path, &item)?;
        Ok(item)
    }

    pub fn delete_agent(&self, id: &str) -> Result<()> {
        delete_file(&self.workspace_root().join("agents"), id, "json")
    }

    pub fn mcp(&self) -> Result<Vec<McpManifest>> {
        let path = self.workspace_root().join("mcp.json");
        if !path.exists() {
            return Ok(Vec::new());
        }
        Storage::read_json(&path, MAX_PRODUCT_BYTES)
    }

    pub fn save_mcp(&self, mut item: McpManifest) -> Result<McpManifest> {
        let _guard = self
            .registry_lock
            .lock()
            .map_err(|_| error("MCP registry lock is poisoned"))?;
        prepare(
            &mut item.id,
            &item.name,
            &mut item.created_at,
            &mut item.updated_at,
        )?;
        validate_mcp(&item)?;
        let path = self.workspace_root().join("mcp.json");
        let mut items = self.mcp()?;
        if let Some(existing) = items.iter().find(|existing| existing.id == item.id) {
            if item.created_at.is_empty() {
                item.created_at = existing.created_at.clone();
            }
        } else if item.created_at.is_empty() {
            item.created_at = item.updated_at.clone();
        }
        if let Some(existing) = items.iter_mut().find(|existing| existing.id == item.id) {
            *existing = item.clone();
        } else {
            items.push(item.clone());
        }
        Storage::write_json(&path, &items)?;
        Ok(item)
    }

    pub fn delete_mcp(&self, id: &str) -> Result<()> {
        let _guard = self
            .registry_lock
            .lock()
            .map_err(|_| error("MCP registry lock is poisoned"))?;
        validate_id(id)?;
        let path = self.workspace_root().join("mcp.json");
        let mut items = self.mcp()?;
        let old_len = items.len();
        items.retain(|item| item.id != id);
        if items.len() == old_len {
            return Err(error("MCP configuration not found"));
        }
        Storage::write_json(&path, &items)
    }

    pub fn playbooks(&self) -> Result<Vec<Playbook>> {
        let directory = self.workspace_root().join("playbooks");
        let mut items = Vec::new();
        for path in files_with_extension(&directory, "md")? {
            let metadata_path = path.with_extension("json");
            let mut item: Playbook = read_metadata(&metadata_path)?;
            item.content = read_content(&path)?;
            items.push(item);
        }
        items.sort_by_key(|item| item.name.to_lowercase());
        Ok(items)
    }

    pub fn save_playbook(&self, mut item: Playbook) -> Result<Playbook> {
        ensure_content_size(&item.content)?;
        prepare(
            &mut item.id,
            &item.name,
            &mut item.created_at,
            &mut item.updated_at,
        )?;
        let directory = self.workspace_root().join("playbooks");
        let metadata_path = directory.join(format!("{}.json", item.id));
        if item.created_at.is_empty() {
            item.created_at = existing_created_at::<Playbook>(&metadata_path)
                .unwrap_or_else(|| item.updated_at.clone());
        }
        write_metadata(&metadata_path, &item)?;
        Storage::atomic_write(
            &directory.join(format!("{}.md", item.id)),
            item.content.as_bytes(),
        )?;
        Ok(item)
    }

    pub fn delete_playbook(&self, id: &str) -> Result<()> {
        validate_id(id)?;
        let directory = self.workspace_root().join("playbooks");
        let path = directory.join(format!("{id}.md"));
        if !path.exists() {
            return Err(error("playbook not found"));
        }
        fs::remove_file(path)?;
        let metadata = directory.join(format!("{id}.json"));
        if metadata.exists() {
            fs::remove_file(metadata)?;
        }
        let runs = directory.join(format!("{id}.runs.jsonl"));
        if runs.exists() {
            let _ = fs::remove_file(runs);
        }
        Ok(())
    }

    pub fn playbook(&self, id: &str) -> Result<Playbook> {
        validate_id(id)?;
        let directory = self.workspace_root().join("playbooks");
        let md = directory.join(format!("{id}.md"));
        if !md.exists() {
            return Err(error("playbook not found"));
        }
        let mut item: Playbook = read_metadata(&directory.join(format!("{id}.json")))?;
        item.content = read_content(&md)?;
        Ok(item)
    }

    pub fn playbook_runs(&self, id: &str, limit: usize) -> Result<Vec<PlaybookRunRecord>> {
        validate_id(id)?;
        let path = self
            .workspace_root()
            .join("playbooks")
            .join(format!("{id}.runs.jsonl"));
        if !path.exists() {
            return Ok(Vec::new());
        }
        let raw = fs::read_to_string(&path)?;
        let mut records: Vec<PlaybookRunRecord> = raw
            .lines()
            .filter(|line| !line.trim().is_empty())
            .filter_map(|line| serde_json::from_str::<PlaybookRunRecord>(line).ok())
            .collect();
        records.reverse();
        records.truncate(limit.clamp(1, 100));
        Ok(records)
    }

    pub fn append_playbook_run(&self, record: &PlaybookRunRecord) -> Result<()> {
        validate_id(&record.playbook_id)?;
        let _guard = self.registry_lock.lock().unwrap_or_else(|e| e.into_inner());
        let directory = self.workspace_root().join("playbooks");
        fs::create_dir_all(&directory)?;
        let path = directory.join(format!("{}.runs.jsonl", record.playbook_id));
        let mut lines: Vec<String> = if path.exists() {
            fs::read_to_string(&path)
                .unwrap_or_default()
                .lines()
                .filter(|line| !line.trim().is_empty())
                .map(ToOwned::to_owned)
                .collect()
        } else {
            Vec::new()
        };
        lines.push(serde_json::to_string(record)?);
        const MAX_RUN_RECORDS: usize = 50;
        if lines.len() > MAX_RUN_RECORDS {
            lines = lines.split_off(lines.len() - MAX_RUN_RECORDS);
        }
        let mut body = lines.join("\n");
        body.push('\n');
        Storage::atomic_write(&path, body.as_bytes())
    }

    pub fn clear_playbook_runs(&self, id: &str) -> Result<()> {
        validate_id(id)?;
        let _guard = self.registry_lock.lock().unwrap_or_else(|e| e.into_inner());
        let path = self
            .workspace_root()
            .join("playbooks")
            .join(format!("{id}.runs.jsonl"));
        if path.exists() {
            fs::remove_file(path)?;
        }
        Ok(())
    }

    /// Return recent run records across ALL playbooks, sorted newest-first.
    pub fn all_playbook_runs(&self, limit: usize) -> Result<Vec<PlaybookRunRecord>> {
        let directory = self.workspace_root().join("playbooks");
        if !directory.exists() {
            return Ok(Vec::new());
        }
        let mut all = Vec::new();
        for entry in fs::read_dir(&directory)? {
            let path = entry?.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !name.ends_with(".runs.jsonl") {
                continue;
            }
            if let Ok(raw) = fs::read_to_string(&path) {
                for line in raw.lines().filter(|l| !l.trim().is_empty()) {
                    if let Ok(rec) = serde_json::from_str::<PlaybookRunRecord>(line) {
                        all.push(rec);
                    }
                }
            }
        }
        all.sort_by(|a, b| b.started_at.cmp(&a.started_at));
        all.truncate(limit.clamp(1, 200));
        Ok(all)
    }

    pub fn clear_all_playbook_runs(&self) -> Result<()> {
        let _guard = self.registry_lock.lock().unwrap_or_else(|e| e.into_inner());
        let directory = self.workspace_root().join("playbooks");
        if !directory.exists() {
            return Ok(());
        }
        for entry in fs::read_dir(&directory)? {
            let path = entry?.path();
            if path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".runs.jsonl"))
            {
                let _ = fs::remove_file(path);
            }
        }
        Ok(())
    }

    pub fn knowledge(&self) -> Result<Vec<KnowledgeBase>> {
        let directory = self.workspace_root().join("knowledge");
        let mut items = Vec::new();
        for path in directories(&directory)? {
            let mut item: KnowledgeBase = read_metadata(&path.join("metadata.json"))?;
            item.content = read_content(&path.join("content.md"))?;
            items.push(item);
        }
        items.sort_by_key(|item| item.name.to_lowercase());
        Ok(items)
    }

    pub fn save_knowledge(&self, mut item: KnowledgeBase) -> Result<KnowledgeBase> {
        ensure_content_size(&item.content)?;
        prepare(
            &mut item.id,
            &item.name,
            &mut item.created_at,
            &mut item.updated_at,
        )?;
        let directory = self.workspace_root().join("knowledge").join(&item.id);
        if item.created_at.is_empty() {
            item.created_at =
                existing_created_at::<KnowledgeBase>(&directory.join("metadata.json"))
                    .unwrap_or_else(|| item.updated_at.clone());
        }
        write_metadata(&directory.join("metadata.json"), &item)?;
        Storage::atomic_write(&directory.join("content.md"), item.content.as_bytes())?;
        Ok(item)
    }

    pub fn delete_knowledge(&self, id: &str) -> Result<()> {
        delete_directory(&self.workspace_root().join("knowledge"), id)
    }
}

fn ensure_content_size(content: &str) -> Result<()> {
    if content.len() as u64 > MAX_PRODUCT_BYTES {
        Err(error("product content exceeds the 4 MiB storage limit"))
    } else {
        Ok(())
    }
}

fn prepare(id: &mut String, name: &str, _created: &mut String, updated: &mut String) -> Result<()> {
    if name.trim().is_empty() {
        return Err(error("name cannot be empty"));
    }
    if id.is_empty() {
        *id = Uuid::new_v4().to_string();
    }
    validate_id(id)?;
    *updated = Utc::now().to_rfc3339();
    Ok(())
}

fn validate_mcp(item: &McpManifest) -> Result<()> {
    match item.transport {
        McpTransport::Stdio => {
            if item
                .command
                .as_deref()
                .is_none_or(|value| value.trim().is_empty())
            {
                return Err(error("stdio MCP requires a command"));
            }
        }
        McpTransport::StreamableHttp => {
            let url = item
                .url
                .as_deref()
                .ok_or_else(|| error("HTTP MCP requires a URL"))?;
            let parsed =
                reqwest::Url::parse(url).map_err(|e| error(format!("invalid MCP URL: {e}")))?;
            if !matches!(parsed.scheme(), "http" | "https") {
                return Err(error("MCP URL must use HTTP or HTTPS"));
            }
            if !parsed.username().is_empty() || parsed.password().is_some() {
                return Err(error(
                    "MCP URL cannot contain credentials; use secretRef headers",
                ));
            }
        }
    }
    let value = serde_json::to_value(item)?;
    reject_inline_secrets(&value, None)?;
    Ok(())
}

fn is_secret_ref(value: &Value) -> bool {
    value.as_object().is_some_and(|object| {
        object.len() == 1
            && object
                .get("secretRef")
                .and_then(Value::as_str)
                .is_some_and(|reference| !reference.trim().is_empty())
    })
}

fn reject_inline_secrets(value: &Value, key: Option<&str>) -> Result<()> {
    if let Some(key) = key {
        let normalized = key.to_ascii_lowercase().replace(['_', '-'], "");
        if key != "secretRef"
            && (normalized == "secret"
                || normalized == "password"
                || normalized == "token"
                || normalized == "apikey"
                || normalized == "authorization")
            && !is_secret_ref(value)
        {
            return Err(error(format!(
                "'{key}' must be stored as an OS keyring secretRef"
            )));
        }
    }
    match value {
        Value::Object(object) => {
            for (key, value) in object {
                reject_inline_secrets(value, Some(key))?;
            }
        }
        Value::Array(values) => {
            for value in values {
                reject_inline_secrets(value, None)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn read_metadata<T: DeserializeOwned>(path: &Path) -> Result<T> {
    Storage::read_json(path, MAX_PRODUCT_BYTES)
}

fn existing_created_at<T: DeserializeOwned + CreatedAt>(path: &Path) -> Option<String> {
    if !path.exists() {
        return None;
    }
    read_metadata::<T>(path)
        .ok()
        .map(|value| value.created_at().to_owned())
}

trait CreatedAt {
    fn created_at(&self) -> &str;
}

macro_rules! created_at {
    ($($kind:ty),+ $(,)?) => {$(
        impl CreatedAt for $kind {
            fn created_at(&self) -> &str { &self.created_at }
        }
    )+};
}
created_at!(Skill, AgentDefinition, Playbook, KnowledgeBase);

fn write_metadata<T: Serialize>(path: &Path, item: &T) -> Result<()> {
    let mut value = serde_json::to_value(item)?;
    if let Some(object) = value.as_object_mut() {
        object.remove("content");
    }
    Storage::write_json(path, &value)
}

fn read_content(path: &Path) -> Result<String> {
    String::from_utf8(Storage::bounded_read(path, MAX_PRODUCT_BYTES)?)
        .map_err(|_| error(format!("{} is not UTF-8", path.display())))
}

fn directories(path: &Path) -> Result<Vec<PathBuf>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let mut paths = Vec::new();
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            paths.push(entry.path());
        }
    }
    Ok(paths)
}

fn files_with_extension(path: &Path, extension: &str) -> Result<Vec<PathBuf>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let mut paths = Vec::new();
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if entry.file_type()?.is_file()
            && entry.path().extension().and_then(|value| value.to_str()) == Some(extension)
        {
            paths.push(entry.path());
        }
    }
    Ok(paths)
}

fn json_files<T: DeserializeOwned>(path: &Path) -> Result<Vec<T>> {
    files_with_extension(path, "json")?
        .iter()
        .map(|path| read_metadata(path))
        .collect()
}

fn delete_directory(parent: &Path, id: &str) -> Result<()> {
    validate_id(id)?;
    let path = parent.join(id);
    if !path.is_dir() {
        return Err(error("product item not found"));
    }
    fs::remove_dir_all(path)?;
    Ok(())
}

fn delete_file(parent: &Path, id: &str, extension: &str) -> Result<()> {
    validate_id(id)?;
    let path = parent.join(format!("{id}.{extension}"));
    if !path.is_file() {
        return Err(error("product item not found"));
    }
    fs::remove_file(path)?;
    Ok(())
}


    #[test]
    fn workspace_file_reads_are_scoped_and_resolve_real_files() {
        let temp = tempfile::tempdir().unwrap();
        let storage = std::sync::Arc::new(crate::storage::Storage::new(temp.path().join("app-data")).unwrap());
        let products = ProductStore::new(storage);
        let root = products.workspace_root();
        std::fs::create_dir_all(root.join("skills/demo")).unwrap();
        std::fs::write(root.join("skills/demo/SKILL.md"), "# Demo\n\nbody").unwrap();

        // A real file inside the workspace resolves.
        let text = products
            .read_workspace_file("skills/demo/SKILL.md")
            .expect("a workspace file must be readable");
        assert!(text.contains("# Demo"));

        // Escaping the root is refused. This is the case the canonical-vs-plain
        // comparison used to get wrong on Windows: it rejected EVERY path.
        let escaped = products.read_workspace_file("../../../etc/passwd");
        assert!(escaped.is_err(), "a path outside the workspace must be refused");
    }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::JsonObject;
    use std::collections::BTreeMap;

    fn store() -> (tempfile::TempDir, ProductStore) {
        let temp = tempfile::tempdir().unwrap();
        let storage = Arc::new(Storage::new(temp.path().join("app-data")).unwrap());
        (temp, ProductStore::new(storage))
    }

    #[test]
    fn skill_agent_playbook_and_knowledge_crud_is_persistent() {
        let (_temp, store) = store();
        let skill = store
            .save_skill(Skill {
                id: String::new(),
                name: "Rust".into(),
                description: "Rust help".into(),
                content: "# Rust\nUse Cargo.".into(),
                enabled: true,
                created_at: String::new(),
                updated_at: String::new(),
                extra: JsonObject::new(),
            })
            .unwrap();
        assert_eq!(store.skills().unwrap()[0].content, "# Rust\nUse Cargo.");
        store.delete_skill(&skill.id).unwrap();
        assert!(store.skills().unwrap().is_empty());

        let agent = store
            .save_agent(AgentDefinition {
                id: String::new(),
                name: "Builder".into(),
                description: String::new(),
                instructions: "Build carefully".into(),
                model: None,
                skill_ids: vec![],
                plugin_ids: Vec::new(),
                mcp_ids: vec![],
                playbook_ids: vec![],
                tools: None,
                disabled_tools: Vec::new(),
                enabled: true,
                created_at: String::new(),
                updated_at: String::new(),
                extra: JsonObject::new(),
            })
            .unwrap();
        assert_eq!(store.agents().unwrap()[0].instructions, "Build carefully");
        store.delete_agent(&agent.id).unwrap();

        let playbook = store
            .save_playbook(Playbook {
                id: String::new(),
                name: "Release".into(),
                description: String::new(),
                content: "1. Test\n2. Release".into(),
                tags: vec!["release".into()],
                schedule: None,
                created_at: String::new(),
                updated_at: String::new(),
                extra: JsonObject::new(),
            })
            .unwrap();
        assert_eq!(store.playbooks().unwrap()[0].tags, vec!["release"]);
        store.delete_playbook(&playbook.id).unwrap();

        let knowledge = store
            .save_knowledge(KnowledgeBase {
                id: String::new(),
                name: "Domain".into(),
                description: String::new(),
                content: "Facts".into(),
                created_at: String::new(),
                updated_at: String::new(),
                extra: JsonObject::new(),
            })
            .unwrap();
        assert_eq!(store.knowledge().unwrap()[0].content, "Facts");
        store.delete_knowledge(&knowledge.id).unwrap();
        assert!(store.knowledge().unwrap().is_empty());
    }

    #[test]
    fn saving_the_same_skill_name_updates_instead_of_duplicating() {
        let (_temp, store) = store();
        let make = |content: &str| Skill {
            id: String::new(),
            name: "Rust review".into(),
            description: "Review Rust changes".into(),
            content: content.into(),
            enabled: true,
            created_at: String::new(),
            updated_at: String::new(),
            extra: JsonObject::new(),
        };
        let first = store.save_skill(make("# first")).unwrap();
        let second = store.save_skill(make("# second")).unwrap();
        assert_eq!(first.id, second.id);
        let skills = store.skills().unwrap();
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].content, "# second");
    }

    #[test]
    fn mcp_manifest_persists_secret_references_not_secrets() {
        let (_temp, store) = store();
        let mut env = BTreeMap::new();
        env.insert(
            "API_KEY".into(),
            crate::models::SecretRef {
                secret_ref: "mcp/test/key".into(),
            },
        );
        let item = store
            .save_mcp(McpManifest {
                id: "local".into(),
                name: "Local".into(),
                transport: McpTransport::Stdio,
                command: Some("server".into()),
                args: vec![],
                env,
                cwd: None,
                url: None,
                headers: BTreeMap::new(),
                created_at: String::new(),
                updated_at: String::new(),
                extra: JsonObject::new(),
            })
            .unwrap();
        assert_eq!(store.mcp().unwrap(), vec![item]);
        let raw = fs::read_to_string(store.workspace_root().join("mcp.json")).unwrap();
        assert!(raw.contains("secretRef"));
        assert!(!raw.contains("actual-secret"));
        store.delete_mcp("local").unwrap();
        assert!(store.mcp().unwrap().is_empty());

        let mut extra = JsonObject::new();
        extra.insert("apiKey".into(), serde_json::json!("actual-secret"));
        let rejected = store.save_mcp(McpManifest {
            id: "unsafe".into(),
            name: "Unsafe".into(),
            transport: McpTransport::Stdio,
            command: Some("server".into()),
            args: vec![],
            env: BTreeMap::new(),
            cwd: None,
            url: None,
            headers: BTreeMap::new(),
            created_at: String::new(),
            updated_at: String::new(),
            extra,
        });
        assert!(
            rejected.is_err(),
            "an inline credential must still be rejected"
        );
    }

    /// Products belong to the WORKSPACE, not to the app-data root. If they ever
    /// drift back to the root, a second workspace would silently share the
    /// first one's agents — and the migration below would re-run on top of a
    /// live layout.
    #[test]
    fn products_live_under_the_workspace_root() {
        let (temp, store) = store();
        let workspace = temp
            .path()
            .join("app-data")
            .join("workspaces")
            .join(DEFAULT_WORKSPACE_ID);
        assert_eq!(store.workspace_root(), workspace);

        store
            .save_agent(AgentDefinition {
                id: String::new(),
                name: "Scoped".into(),
                description: String::new(),
                instructions: String::new(),
                model: None,
                skill_ids: vec![],
                plugin_ids: Vec::new(),
                mcp_ids: vec![],
                playbook_ids: vec![],
                tools: None,
                disabled_tools: Vec::new(),
                enabled: true,
                created_at: String::new(),
                updated_at: String::new(),
                extra: JsonObject::new(),
            })
            .unwrap();
        assert!(workspace.join("agents").is_dir());
        assert!(!temp.path().join("app-data").join("agents").exists());
    }

    /// An install from before the workspace split keeps its products: the old
    /// flat folders are moved into the default workspace exactly once.
    #[test]
    fn legacy_flat_products_migrate_into_the_default_workspace() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("app-data");
        let legacy_agents = root.join("agents");
        std::fs::create_dir_all(&legacy_agents).unwrap();
        std::fs::write(
            legacy_agents.join("kept.json"),
            r#"{"id":"kept","name":"Kept","createdAt":"2026-01-01T00:00:00Z","updatedAt":"2026-01-01T00:00:00Z"}"#,
        )
        .unwrap();
        std::fs::create_dir_all(root.join("skills")).unwrap();
        std::fs::write(root.join("mcp.json"), "[]").unwrap();

        let storage = Arc::new(Storage::new(root.clone()).unwrap());
        let store = ProductStore::new(storage);

        let agents = store.agents().unwrap();
        assert_eq!(agents.len(), 1, "the pre-split agent must survive");
        assert_eq!(agents[0].name, "Kept");
        assert!(store.workspace_root().join("mcp.json").exists());
        assert!(!root.join("agents").exists(), "the flat layout is gone");
    }

    #[test]
    fn workspace_record_keeps_its_id_and_name() {
        let (_temp, store) = store();
        let saved = store
            .save_workspace(crate::models::Workspace {
                id: "ignored".into(),
                name: "  Engineering  ".into(),
                instructions: "Prefer Rust.".into(),
                created_at: String::new(),
                updated_at: String::new(),
                extra: Default::default(),
            })
            .unwrap();
        assert_eq!(saved.id, DEFAULT_WORKSPACE_ID, "the storage path is keyed on the id");
        assert_eq!(saved.name, "Engineering");

        let reloaded = store.workspace();
        assert_eq!(reloaded.name, "Engineering");
        assert_eq!(reloaded.instructions, "Prefer Rust.");
    }
}
