use crate::error::{error, Result};
use crate::models::{AgentDefinition, KnowledgeBase, McpManifest, McpTransport, Playbook, Skill};
use crate::storage::{validate_id, Storage, MAX_PRODUCT_BYTES};
use chrono::Utc;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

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

    pub fn skills(&self) -> Result<Vec<Skill>> {
        let directory = self.storage.root().join("skills");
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
        let directory = self.storage.root().join("skills").join(&item.id);
        if item.created_at.is_empty() {
            item.created_at = existing_created_at::<Skill>(&directory.join("metadata.json"))
                .unwrap_or_else(|| item.updated_at.clone());
        }
        write_metadata(&directory.join("metadata.json"), &item)?;
        Storage::atomic_write(&directory.join("SKILL.md"), item.content.as_bytes())?;
        Ok(item)
    }

    pub fn delete_skill(&self, id: &str) -> Result<()> {
        delete_directory(&self.storage.root().join("skills"), id)
    }

    pub fn agents(&self) -> Result<Vec<AgentDefinition>> {
        let mut items = json_files::<AgentDefinition>(&self.storage.root().join("agents"))?;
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
        let path = self
            .storage
            .root()
            .join("agents")
            .join(format!("{}.json", item.id));
        if item.created_at.is_empty() {
            item.created_at = existing_created_at::<AgentDefinition>(&path)
                .unwrap_or_else(|| item.updated_at.clone());
        }
        Storage::write_json(&path, &item)?;
        Ok(item)
    }

    pub fn delete_agent(&self, id: &str) -> Result<()> {
        delete_file(&self.storage.root().join("agents"), id, "json")
    }

    pub fn mcp(&self) -> Result<Vec<McpManifest>> {
        let path = self.storage.root().join("mcp.json");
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
        let path = self.storage.root().join("mcp.json");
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
        let path = self.storage.root().join("mcp.json");
        let mut items = self.mcp()?;
        let old_len = items.len();
        items.retain(|item| item.id != id);
        if items.len() == old_len {
            return Err(error("MCP configuration not found"));
        }
        Storage::write_json(&path, &items)
    }

    pub fn playbooks(&self) -> Result<Vec<Playbook>> {
        let directory = self.storage.root().join("playbooks");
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
        let directory = self.storage.root().join("playbooks");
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
        let directory = self.storage.root().join("playbooks");
        let path = directory.join(format!("{id}.md"));
        if !path.exists() {
            return Err(error("playbook not found"));
        }
        fs::remove_file(path)?;
        let metadata = directory.join(format!("{id}.json"));
        if metadata.exists() {
            fs::remove_file(metadata)?;
        }
        Ok(())
    }

    pub fn knowledge(&self) -> Result<Vec<KnowledgeBase>> {
        let directory = self.storage.root().join("knowledge");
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
        let directory = self.storage.root().join("knowledge").join(&item.id);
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
        delete_directory(&self.storage.root().join("knowledge"), id)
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
                mcp_ids: vec![],
                playbook_ids: vec![],
                tools: None,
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
        let raw = fs::read_to_string(store.storage.root().join("mcp.json")).unwrap();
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
}
