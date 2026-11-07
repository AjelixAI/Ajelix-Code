use crate::error::{error, Result};
use crate::models::{ChatHistory, ChatMessage, ChatSummary, Project, Settings};
use chrono::Utc;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use tempfile::NamedTempFile;
use uuid::Uuid;

pub const MAX_SETTINGS_BYTES: u64 = 1024 * 1024;
pub const MAX_REGISTRY_BYTES: u64 = 4 * 1024 * 1024;
pub const MAX_PRODUCT_BYTES: u64 = 4 * 1024 * 1024;
pub const MAX_CHAT_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Debug)]
pub struct Storage {
    root: PathBuf,
    io_lock: Mutex<()>,
}

impl Storage {
    pub fn new(root: PathBuf) -> Result<Self> {
        fs::create_dir_all(&root)?;
        for directory in ["skills", "agents", "playbooks", "knowledge", "chats"] {
            fs::create_dir_all(root.join(directory))?;
        }
        Ok(Self {
            root,
            io_lock: Mutex::new(()),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn path(&self, relative: impl AsRef<Path>) -> Result<PathBuf> {
        let relative = relative.as_ref();
        if relative.is_absolute()
            || relative.components().any(|part| {
                matches!(
                    part,
                    Component::ParentDir | Component::RootDir | Component::Prefix(_)
                )
            })
        {
            return Err(error("invalid app-data relative path"));
        }
        Ok(self.root.join(relative))
    }

    pub fn bounded_read(path: &Path, limit: u64) -> Result<Vec<u8>> {
        let file = File::open(path)?;
        let actual = file.metadata()?.len();
        if actual > limit {
            return Err(error(format!("file exceeds {limit} byte read limit")));
        }
        let mut bytes = Vec::with_capacity(actual as usize);
        file.take(limit.saturating_add(1)).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > limit {
            return Err(error(format!("file exceeds {limit} byte read limit")));
        }
        Ok(bytes)
    }

    pub fn read_json<T: DeserializeOwned>(path: &Path, limit: u64) -> Result<T> {
        let bytes = Self::bounded_read(path, limit)?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
        let parent = path
            .parent()
            .ok_or_else(|| error("write target has no parent"))?;
        fs::create_dir_all(parent)?;
        let mut temporary = NamedTempFile::new_in(parent)?;
        temporary.write_all(bytes)?;
        temporary.as_file_mut().sync_all()?;
        temporary
            .persist(path)
            .map_err(|e| error(e.error.to_string()))?;
        #[cfg(unix)]
        File::open(parent)?.sync_all()?;
        Ok(())
    }

    pub fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
        let value = serde_json::to_value(value)?;
        reject_credential_fields(&value, None)?;
        let mut bytes = serde_json::to_vec_pretty(&value)?;
        bytes.push(b'\n');
        Self::atomic_write(path, &bytes)
    }

    pub fn load_settings(&self) -> Result<Settings> {
        let path = self.root.join("settings.json");
        if !path.exists() {
            return Ok(Settings::default());
        }
        Self::read_json(&path, MAX_SETTINGS_BYTES)
    }

    pub fn save_settings(&self, settings: &Settings) -> Result<()> {
        let _guard = self.lock()?;
        Self::write_json(&self.root.join("settings.json"), settings)
    }

    pub fn list_projects(&self) -> Result<Vec<Project>> {
        let path = self.root.join("projects.json");
        if !path.exists() {
            return Ok(Vec::new());
        }
        Self::read_json(&path, MAX_REGISTRY_BYTES)
    }

    pub fn get_project(&self, id: &str) -> Result<Project> {
        self.list_projects()?
            .into_iter()
            .find(|project| project.id == id)
            .ok_or_else(|| error("project not found"))
    }

    pub fn save_project(&self, project: &Project) -> Result<()> {
        validate_id(&project.id)?;
        let _guard = self.lock()?;
        let mut projects = self.list_projects()?;
        if let Some(current) = projects.iter_mut().find(|item| item.id == project.id) {
            *current = project.clone();
        } else {
            projects.push(project.clone());
        }
        Self::write_json(&self.root.join("projects.json"), &projects)
    }

    pub fn delete_project(&self, id: &str) -> Result<()> {
        validate_id(id)?;
        let _guard = self.lock()?;
        let mut projects = self.list_projects()?;
        let previous = projects.len();
        projects.retain(|project| project.id != id);
        if projects.len() == previous {
            return Err(error("project not found"));
        }
        Self::write_json(&self.root.join("projects.json"), &projects)?;
        let chats = self.root.join("chats").join(id);
        if chats.exists() {
            fs::remove_dir_all(chats)?;
        }
        Ok(())
    }

    pub fn create_chat(&self, project_id: &str, agent_id: Option<String>) -> Result<ChatSummary> {
        self.get_project(project_id)?;
        let now = Utc::now().to_rfc3339();
        let chat = ChatSummary {
            id: Uuid::new_v4().to_string(),
            project_id: project_id.to_owned(),
            topic: "New chat".to_owned(),
            agent_id,
            starred: false,
            created_at: now.clone(),
            updated_at: now,
            last_message_at: None,
        };
        self.save_chat_summary(&chat)?;
        Ok(chat)
    }

    pub fn list_chats(&self, project_id: &str, query: Option<&str>) -> Result<Vec<ChatSummary>> {
        validate_id(project_id)?;
        let directory = self.root.join("chats").join(project_id);
        if !directory.exists() {
            return Ok(Vec::new());
        }
        let query = query.map(|value| value.to_lowercase());
        let mut chats = Vec::new();
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            if entry.path().extension().and_then(|v| v.to_str()) != Some("jsonl") {
                continue;
            }
            let chat = self.read_chat_summary(&entry.path())?;
            if query
                .as_ref()
                .is_none_or(|q| chat.topic.to_lowercase().contains(q))
            {
                chats.push(chat);
            }
        }
        chats.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        Ok(chats)
    }

    pub fn find_chat(&self, chat_id: &str) -> Result<ChatSummary> {
        validate_id(chat_id)?;
        for project in self.list_projects()? {
            let path = self.chat_path(&project.id, chat_id)?;
            if path.exists() {
                return self.read_chat_summary(&path);
            }
        }
        Err(error("chat not found"))
    }

    pub fn chat_path(&self, project_id: &str, chat_id: &str) -> Result<PathBuf> {
        validate_id(project_id)?;
        validate_id(chat_id)?;
        Ok(self
            .root
            .join("chats")
            .join(project_id)
            .join(format!("{chat_id}.jsonl")))
    }

    pub fn load_chat(&self, chat_id: &str) -> Result<ChatHistory> {
        let summary = self.find_chat(chat_id)?;
        let path = self.chat_path(&summary.project_id, chat_id)?;
        let bytes = Self::bounded_read(&path, MAX_CHAT_BYTES)?;
        let mut messages = Vec::new();
        let mut updates = Vec::new();
        for (index, line) in bytes.split(|byte| *byte == b'\n').enumerate() {
            if line.is_empty() {
                continue;
            }
            let record: ChatRecord = serde_json::from_slice(line)
                .map_err(|e| error(format!("invalid chat history line {}: {e}", index + 1)))?;
            match record {
                ChatRecord::Chat { .. } => {}
                ChatRecord::Message { message } => messages.push(message),
                ChatRecord::Update { value, .. } => updates.push(value),
            }
        }
        Ok(ChatHistory {
            summary,
            messages,
            updates,
        })
    }

    pub fn save_chat_summary(&self, summary: &ChatSummary) -> Result<()> {
        validate_id(&summary.id)?;
        validate_id(&summary.project_id)?;
        let _guard = self.lock()?;
        let path = self.chat_path(&summary.project_id, &summary.id)?;
        let record = ChatRecord::Chat {
            summary: summary.clone(),
        };
        if !path.exists() {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            return Self::atomic_write(&path, &json_line(&record)?);
        }
        let bytes = Self::bounded_read(&path, MAX_CHAT_BYTES)?;
        let mut output = json_line(&record)?;
        if let Some(offset) = bytes.iter().position(|byte| *byte == b'\n') {
            output.extend_from_slice(&bytes[offset + 1..]);
        }
        if output.len() as u64 > MAX_CHAT_BYTES {
            return Err(error("chat history exceeds the 32 MiB storage limit"));
        }
        Self::atomic_write(&path, &output)
    }

    pub fn append_message(&self, chat_id: &str, message: &ChatMessage) -> Result<()> {
        let summary = self.find_chat(chat_id)?;
        if !self.append_record(
            &summary,
            &ChatRecord::Message {
                message: message.clone(),
            },
            Some(&message.id),
        )? {
            return Ok(());
        }
        let mut summary = summary;
        summary.updated_at = message.created_at.clone();
        summary.last_message_at = Some(message.created_at.clone());
        self.save_chat_summary(&summary)
    }

    pub fn append_update(&self, chat_id: &str, value: Value) -> Result<()> {
        let summary = self.find_chat(chat_id)?;
        self.append_record(
            &summary,
            &ChatRecord::Update {
                at: Utc::now().to_rfc3339(),
                value,
            },
            None,
        )
        .map(|_| ())
    }

    pub fn delete_chat(&self, chat_id: &str) -> Result<()> {
        let summary = self.find_chat(chat_id)?;
        let _guard = self.lock()?;
        fs::remove_file(self.chat_path(&summary.project_id, chat_id)?)?;
        Ok(())
    }

    fn append_record(
        &self,
        summary: &ChatSummary,
        record: &ChatRecord,
        dedupe_id: Option<&str>,
    ) -> Result<bool> {
        let _guard = self.lock()?;
        if let Some(id) = dedupe_id {
            if self
                .load_chat(&summary.id)?
                .messages
                .iter()
                .any(|message| message.id == id)
            {
                return Ok(false);
            }
        }
        let path = self.chat_path(&summary.project_id, &summary.id)?;
        let file = OpenOptions::new().append(true).open(path)?;
        let bytes = json_line(record)?;
        let current_len = file.metadata()?.len();
        if current_len.saturating_add(bytes.len() as u64) > MAX_CHAT_BYTES {
            return Err(error("chat history exceeds the 32 MiB storage limit"));
        }
        let mut writer = BufWriter::new(file);
        writer.write_all(&bytes)?;
        writer.flush()?;
        writer
            .into_inner()
            .map_err(|e| error(e.error().to_string()))?
            .sync_data()?;
        Ok(true)
    }

    fn read_chat_summary(&self, path: &Path) -> Result<ChatSummary> {
        let file = File::open(path)?;
        let mut line = String::new();
        BufReader::new(file).take(64 * 1024).read_line(&mut line)?;
        match serde_json::from_str::<ChatRecord>(&line)? {
            ChatRecord::Chat { summary } => Ok(summary),
            _ => Err(error("chat history is missing its metadata record")),
        }
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, ()>> {
        self.io_lock
            .lock()
            .map_err(|_| error("app-data lock is poisoned"))
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum ChatRecord {
    Chat {
        #[serde(flatten)]
        summary: ChatSummary,
    },
    Message {
        #[serde(flatten)]
        message: ChatMessage,
    },
    Update {
        at: String,
        value: Value,
    },
}

fn json_line<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    Ok(bytes)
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

fn reject_credential_fields(value: &Value, key: Option<&str>) -> Result<()> {
    if let Some(key) = key {
        let normalized = key.to_ascii_lowercase().replace(['_', '-'], "");
        if key != "secretRef"
            && matches!(
                normalized.as_str(),
                "secret"
                    | "password"
                    | "token"
                    | "apikey"
                    | "authorization"
                    | "accesstoken"
                    | "refreshtoken"
                    | "clientsecret"
            )
            && !is_secret_ref(value)
        {
            return Err(error(format!("'{key}' must be stored in the OS keyring")));
        }
    }
    match value {
        Value::Object(object) => {
            for (key, value) in object {
                reject_credential_fields(value, Some(key))?;
            }
        }
        Value::Array(values) => {
            for value in values {
                reject_credential_fields(value, None)?;
            }
        }
        _ => {}
    }
    Ok(())
}

pub fn validate_id(id: &str) -> Result<()> {
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return Err(error("id must contain only letters, numbers, '-' or '_'"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_storage_replaces_content_and_bounds_reads() {
        let temp = tempfile::tempdir().unwrap();
        let storage = Storage::new(temp.path().join("app-data")).unwrap();
        let path = storage.root().join("value.json");
        Storage::write_json(&path, &serde_json::json!({"version": 1})).unwrap();
        Storage::write_json(&path, &serde_json::json!({"version": 2})).unwrap();
        let value: Value = Storage::read_json(&path, 1024).unwrap();
        assert_eq!(value["version"], 2);
        assert!(Storage::bounded_read(&path, 2).is_err());
        assert!(fs::read_dir(storage.root()).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains(".tmp")
        }));
    }

    #[test]
    fn chat_history_round_trips_messages_and_updates() {
        let temp = tempfile::tempdir().unwrap();
        let storage = Storage::new(temp.path().join("app-data")).unwrap();
        let now = Utc::now().to_rfc3339();
        storage
            .save_project(&Project {
                id: "project".into(),
                name: "Project".into(),
                path: temp.path().display().to_string(),
                created_at: now.clone(),
                updated_at: now,
            })
            .unwrap();
        let chat = storage.create_chat("project", None).unwrap();
        let message = ChatMessage {
            id: "message".into(),
            role: "user".into(),
            content: "Hello".into(),
            parent_message_id: None,
            created_at: Utc::now().to_rfc3339(),
            reasoning: None,
            metadata: None,
        };
        storage.append_message(&chat.id, &message).unwrap();
        storage.append_message(&chat.id, &message).unwrap();
        storage
            .append_update(&chat.id, serde_json::json!({"event": "content"}))
            .unwrap();
        let history = storage.load_chat(&chat.id).unwrap();
        assert_eq!(history.messages, vec![message]);
        assert_eq!(history.updates.len(), 1);
    }
}
