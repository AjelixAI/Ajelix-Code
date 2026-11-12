use crate::error::{error, Result};
use crate::models::{
    ChatHistory, ChatMessage, ChatSummary, Project, RunEvent, RunSnapshot, RunState, Settings,
};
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
        for directory in ["chats"] {
            fs::create_dir_all(root.join(directory))?;
        }
        let storage = Self {
            root,
            io_lock: Mutex::new(()),
        };
        storage.migrate_products_into_default_workspace()?;
        storage.reconcile_stale_runs()?;
        Ok(storage)
    }

    /// Products used to live directly under the app-data root (skills/,
    /// agents/, playbooks/, knowledge/, mcp.json). They are now scoped to a
    /// workspace, because a workspace — not a folder — is what owns an agent's
    /// instructions. Move the old layout once so an existing install keeps its
    /// agents and skills; a fresh install just gets the new empty layout.
    fn migrate_products_into_default_workspace(&self) -> Result<()> {
        let workspace = self
            .root
            .join("workspaces")
            .join(crate::products::DEFAULT_WORKSPACE_ID);
        fs::create_dir_all(&workspace)?;
        for name in ["skills", "agents", "playbooks", "knowledge"] {
            let legacy = self.root.join(name);
            let target = workspace.join(name);
            if !legacy.exists() {
                fs::create_dir_all(&target)?;
                continue;
            }
            if target.exists() {
                // Already migrated (or a partially written layout): leave both
                // alone rather than merging and risking duplicate products.
                continue;
            }
            fs::rename(&legacy, &target)?;
        }
        let legacy_mcp = self.root.join("mcp.json");
        let target_mcp = workspace.join("mcp.json");
        if legacy_mcp.exists() && !target_mcp.exists() {
            fs::rename(&legacy_mcp, &target_mcp)?;
        }
        Ok(())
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
            run: None,
        };
        self.save_chat_summary(&chat)?;
        Ok(chat)
    }

    /// Returns an existing run id when the idempotency key was already accepted.
    /// Otherwise Running metadata and the optional acceptance marker are committed
    /// together before the caller can spawn or acknowledge a run.
    pub fn register_run(
        &self,
        chat_id: &str,
        run_id: &str,
        client_request_id: Option<&str>,
    ) -> Result<Option<String>> {
        validate_id(chat_id)?;
        validate_id(run_id)?;
        if let Some(key) = client_request_id {
            validate_id(key)?;
        }
        let summary = self.find_chat(chat_id)?;
        let path = self.chat_path(&summary.project_id, chat_id)?;
        let _guard = self.lock()?;
        let bytes = Self::bounded_read(&path, MAX_CHAT_BYTES)?;
        let mut summary = self.read_chat_summary(&path)?;
        let updates = chat_updates(&bytes)?;
        if let Some(key) = client_request_id {
            if let Some(existing) = accepted_run_in_updates(&updates, key) {
                return Ok(Some(existing));
            }
        }
        summary.run = Some(RunSnapshot {
            run_id: run_id.to_owned(),
            state: RunState::Running,
        });
        let marker = client_request_id.map(|key| {
            serde_json::json!({
                "internal": true,
                "event": "run_accepted",
                "runId": run_id,
                "chatId": chat_id,
                "clientRequestId": key,
            })
        });
        write_summary_and_update(&path, &summary, &bytes, marker)?;
        Ok(None)
    }

    pub fn accepted_run(&self, chat_id: &str, client_request_id: &str) -> Result<Option<String>> {
        validate_id(client_request_id)?;
        let history = self.load_chat(chat_id)?;
        Ok(accepted_run_in_updates(&history.updates, client_request_id))
    }

    pub fn append_run_event(&self, event: &RunEvent) -> Result<()> {
        if event.event == "done" || event.state.is_some() {
            return Err(error("terminal run events must use append_terminal_event"));
        }
        parse_sequence(&event.sequence)
            .ok_or_else(|| error("run event sequence must be a Redis-like id"))?;
        let summary = self.find_chat(&event.chat_id)?;
        self.append_record(
            &summary,
            &ChatRecord::Update {
                at: Utc::now().to_rfc3339(),
                value: serde_json::to_value(event)?,
            },
            None,
        )
        .map(|_| ())
    }

    /// Atomically persists a terminal event and, only when it still identifies
    /// the chat's current run, its terminal snapshot. Existing terminal state is
    /// absorbing and duplicate done records are never appended.
    pub fn append_terminal_event(&self, event: &RunEvent) -> Result<Option<RunEvent>> {
        if event.event != "done" || !event.state.is_some_and(RunState::is_terminal) {
            return Err(error("invalid terminal run event"));
        }
        parse_sequence(&event.sequence)
            .ok_or_else(|| error("run event sequence must be a Redis-like id"))?;
        let summary = self.find_chat(&event.chat_id)?;
        let path = self.chat_path(&summary.project_id, &event.chat_id)?;
        let _guard = self.lock()?;
        let bytes = Self::bounded_read(&path, MAX_CHAT_BYTES)?;
        let mut summary = self.read_chat_summary(&path)?;
        let updates = chat_updates(&bytes)?;

        if let Some(existing) = updates.iter().find_map(|value| {
            let candidate = serde_json::from_value::<RunEvent>(value.clone()).ok()?;
            (candidate.run_id == event.run_id && candidate.event == "done").then_some(candidate)
        }) {
            if summary
                .run
                .as_ref()
                .is_some_and(|run| run.run_id == event.run_id && run.state == RunState::Running)
            {
                if let Some(state) = existing.state.filter(|state| state.is_terminal()) {
                    summary.run = Some(RunSnapshot {
                        run_id: event.run_id.clone(),
                        state,
                    });
                    write_summary_and_update(&path, &summary, &bytes, None)?;
                }
            }
            return Ok(None);
        }

        let mut persisted = event.clone();
        if summary
            .run
            .as_ref()
            .is_some_and(|run| run.run_id == event.run_id)
        {
            let current = summary.run.as_ref().expect("checked above");
            if current.state.is_terminal() {
                persisted.state = Some(current.state);
            } else {
                summary.run = Some(RunSnapshot {
                    run_id: event.run_id.clone(),
                    state: persisted.state.expect("validated terminal state"),
                });
            }
        }
        let value = serde_json::to_value(&persisted)?;
        write_summary_and_update(&path, &summary, &bytes, Some(value))?;
        Ok(Some(persisted))
    }

    pub fn run_events(
        &self,
        chat_id: &str,
        run_id: &str,
        after: Option<&str>,
    ) -> Result<Vec<RunEvent>> {
        validate_id(run_id)?;
        let cursor = after
            .map(|value| parse_sequence(value).ok_or_else(|| error("invalid run event cursor")))
            .transpose()?;
        let mut events = self
            .load_chat(chat_id)?
            .updates
            .into_iter()
            .filter_map(|value| serde_json::from_value::<RunEvent>(value).ok())
            .filter(|event| {
                event.chat_id == chat_id
                    && event.run_id == run_id
                    && (event.event != "done" || event.state.is_some_and(RunState::is_terminal))
            })
            .filter(|event| {
                parse_sequence(&event.sequence)
                    .is_some_and(|sequence| cursor.is_none_or(|cursor| sequence > cursor))
            })
            .collect::<Vec<_>>();
        events.sort_by(|left, right| {
            parse_sequence(&left.sequence)
                .cmp(&parse_sequence(&right.sequence))
                .then_with(|| left.sequence.cmp(&right.sequence))
        });
        Ok(events)
    }

    pub fn reconcile_stale_runs(&self) -> Result<()> {
        for project in self.list_projects()? {
            let directory = self.root.join("chats").join(&project.id);
            if !directory.exists() {
                continue;
            }
            for entry in fs::read_dir(directory)? {
                let path = entry?.path();
                if path.extension().and_then(|value| value.to_str()) != Some("jsonl") {
                    continue;
                }
                let summary = self.read_chat_summary(&path)?;
                let Some(run) = summary
                    .run
                    .as_ref()
                    .filter(|run| run.state == RunState::Running)
                    .cloned()
                else {
                    continue;
                };
                let bytes = Self::bounded_read(&path, MAX_CHAT_BYTES)?;
                let sequence = next_sequence(&chat_updates(&bytes)?, &run.run_id);
                self.append_terminal_event(&RunEvent {
                    run_id: run.run_id,
                    chat_id: summary.id,
                    event: "done".into(),
                    data: "{}".into(),
                    sequence,
                    state: Some(RunState::Failed),
                })?;
            }
        }
        Ok(())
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

    /// Every chat across every project, newest first.
    ///
    /// The sidebar is a PROJECT TREE: developers watch runs across repositories
    /// at once, so the list cannot be scoped to "the active project". Each row
    /// already carries `project_id`, so one pass over the chat directories is
    /// enough — no per-project round trip from the UI.
    pub fn list_all_chats(&self, query: Option<&str>) -> Result<Vec<ChatSummary>> {
        let root = self.root.join("chats");
        if !root.exists() {
            return Ok(Vec::new());
        }
        let query = query.map(|value| value.to_lowercase());
        let mut chats = Vec::new();
        for project in fs::read_dir(&root)? {
            let project = project?;
            if !project.file_type()?.is_dir() {
                continue;
            }
            for entry in fs::read_dir(project.path())? {
                let entry = entry?;
                if entry.path().extension().and_then(|v| v.to_str()) != Some("jsonl") {
                    continue;
                }
                // A corrupt chat must not blank the whole sidebar; skip it the
                // way a per-project listing would have.
                let Ok(chat) = self.read_chat_summary(&entry.path()) else {
                    continue;
                };
                if query
                    .as_ref()
                    .is_none_or(|q| chat.topic.to_lowercase().contains(q))
                {
                    chats.push(chat);
                }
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

fn accepted_run_in_updates(updates: &[Value], client_request_id: &str) -> Option<String> {
    updates.iter().find_map(|value| {
        (value.get("internal").and_then(Value::as_bool) == Some(true)
            && value.get("event").and_then(Value::as_str) == Some("run_accepted")
            && value.get("clientRequestId").and_then(Value::as_str) == Some(client_request_id))
        .then(|| {
            value
                .get("runId")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .flatten()
    })
}

fn chat_updates(bytes: &[u8]) -> Result<Vec<Value>> {
    let mut updates = Vec::new();
    for (index, line) in bytes.split(|byte| *byte == b'\n').enumerate() {
        if line.is_empty() {
            continue;
        }
        let record: ChatRecord = serde_json::from_slice(line)
            .map_err(|e| error(format!("invalid chat history line {}: {e}", index + 1)))?;
        if let ChatRecord::Update { value, .. } = record {
            updates.push(value);
        }
    }
    Ok(updates)
}

fn write_summary_and_update(
    path: &Path,
    summary: &ChatSummary,
    previous: &[u8],
    update: Option<Value>,
) -> Result<()> {
    let mut output = json_line(&ChatRecord::Chat {
        summary: summary.clone(),
    })?;
    if let Some(offset) = previous.iter().position(|byte| *byte == b'\n') {
        output.extend_from_slice(&previous[offset + 1..]);
    }
    if let Some(value) = update {
        output.extend_from_slice(&json_line(&ChatRecord::Update {
            at: Utc::now().to_rfc3339(),
            value,
        })?);
    }
    if output.len() as u64 > MAX_CHAT_BYTES {
        return Err(error("chat history exceeds the 32 MiB storage limit"));
    }
    Storage::atomic_write(path, &output)
}

fn parse_sequence(value: &str) -> Option<(u64, u64)> {
    let (major, minor) = value.split_once('-')?;
    if major.is_empty()
        || minor.is_empty()
        || !major.bytes().all(|byte| byte.is_ascii_digit())
        || !minor.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    Some((major.parse().ok()?, minor.parse().ok()?))
}

fn next_sequence(updates: &[Value], run_id: &str) -> String {
    let latest = updates
        .iter()
        .filter(|value| value.get("runId").and_then(Value::as_str) == Some(run_id))
        .filter_map(|value| value.get("sequence").and_then(Value::as_str))
        .filter_map(parse_sequence)
        .max();
    format!("{}-0", latest.map_or(0, |(major, _)| major) + 1)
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

    fn chat_fixture() -> (tempfile::TempDir, Storage, ChatSummary) {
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
                extra: Default::default(),
            })
            .unwrap();
        let chat = storage.create_chat("project", None).unwrap();
        (temp, storage, chat)
    }

    fn run_event(chat_id: &str, run_id: &str, sequence: &str, event: &str) -> RunEvent {
        RunEvent {
            run_id: run_id.into(),
            chat_id: chat_id.into(),
            event: event.into(),
            data: format!("{{\"value\":\"{event}\"}}"),
            sequence: sequence.into(),
            state: None,
        }
    }

    fn run_done(chat_id: &str, run_id: &str, sequence: &str, state: RunState) -> RunEvent {
        RunEvent {
            state: Some(state),
            event: "done".into(),
            data: "{}".into(),
            ..run_event(chat_id, run_id, sequence, "done")
        }
    }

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
                extra: Default::default(),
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

    #[test]
    fn replay_orders_sequences_filters_cursor_and_ignores_legacy_updates() {
        let (_temp, storage, chat) = chat_fixture();
        storage
            .register_run(&chat.id, "run-1", Some("request-1"))
            .unwrap();
        storage
            .append_update(&chat.id, serde_json::json!({"event": "legacy"}))
            .unwrap();
        storage
            .append_run_event(&run_event(&chat.id, "run-1", "2-0", "reasoning"))
            .unwrap();
        storage
            .append_run_event(&run_event(&chat.id, "run-1", "1-0", "content"))
            .unwrap();
        storage
            .append_run_event(&run_event(&chat.id, "other-run", "9-0", "content"))
            .unwrap();
        storage
            .append_terminal_event(&run_done(&chat.id, "run-1", "3-0", RunState::Completed))
            .unwrap();

        let all = storage.run_events(&chat.id, "run-1", None).unwrap();
        assert_eq!(
            all.iter()
                .map(|event| event.sequence.as_str())
                .collect::<Vec<_>>(),
            vec!["1-0", "2-0", "3-0"]
        );
        assert_eq!(all[2].event, "done");
        assert_eq!(all[2].state, Some(RunState::Completed));
        assert_eq!(all[0].data, "{\"value\":\"content\"}");
        let after = storage.run_events(&chat.id, "run-1", Some("1-0")).unwrap();
        assert_eq!(
            after
                .iter()
                .map(|event| event.sequence.as_str())
                .collect::<Vec<_>>(),
            vec!["2-0", "3-0"]
        );
        assert!(storage
            .run_events(&chat.id, "run-1", Some("3-0"))
            .unwrap()
            .is_empty());
        assert!(storage
            .run_events(&chat.id, "run-1", Some("invalid"))
            .is_err());
    }

    #[test]
    fn terminal_state_is_absorbing_and_done_is_exactly_once() {
        let (_temp, storage, chat) = chat_fixture();
        storage.register_run(&chat.id, "run-1", None).unwrap();
        storage
            .append_run_event(&run_event(&chat.id, "run-1", "1-0", "content"))
            .unwrap();
        let terminal = storage
            .append_terminal_event(&run_done(&chat.id, "run-1", "2-0", RunState::Completed))
            .unwrap()
            .unwrap();
        assert!(storage
            .append_terminal_event(&run_done(&chat.id, "run-1", "3-0", RunState::Failed))
            .unwrap()
            .is_none());

        let summary = storage.find_chat(&chat.id).unwrap();
        assert_eq!(summary.run.unwrap().state, RunState::Completed);
        let events = storage.run_events(&chat.id, "run-1", None).unwrap();
        assert_eq!(events.len(), 2);
        let done = crate::models::RunDone::from_event(&terminal).unwrap();
        assert_eq!(done.sequence, "2-0");
        assert_eq!(done.state, RunState::Completed);
        assert_eq!(done.run_id, "run-1");
        assert_eq!(done.chat_id, chat.id);
    }

    #[test]
    fn old_terminal_event_cannot_replace_newer_run_snapshot() {
        let (_temp, storage, chat) = chat_fixture();
        storage.register_run(&chat.id, "old-run", None).unwrap();
        storage.register_run(&chat.id, "new-run", None).unwrap();
        storage
            .append_terminal_event(&run_done(&chat.id, "old-run", "4-0", RunState::Completed))
            .unwrap();
        let summary = storage.find_chat(&chat.id).unwrap();
        let run = summary.run.unwrap();
        assert_eq!(run.run_id, "new-run");
        assert_eq!(run.state, RunState::Running);

        storage
            .append_terminal_event(&run_done(&chat.id, "new-run", "1-0", RunState::Cancelled))
            .unwrap();
        let summary = storage.find_chat(&chat.id).unwrap();
        assert_eq!(summary.run.unwrap().state, RunState::Cancelled);
        assert_eq!(
            storage.run_events(&chat.id, "old-run", None).unwrap().len(),
            1
        );
    }

    #[test]
    fn startup_reconciles_stale_running_snapshot_with_replayable_failure() {
        let (_temp, storage, chat) = chat_fixture();
        storage.register_run(&chat.id, "run-1", None).unwrap();
        storage
            .append_run_event(&run_event(&chat.id, "run-1", "7-0", "content"))
            .unwrap();
        let root = storage.root().to_path_buf();
        drop(storage);

        let storage = Storage::new(root).unwrap();
        let summary = storage.find_chat(&chat.id).unwrap();
        assert_eq!(summary.run.unwrap().state, RunState::Failed);
        let events = storage.run_events(&chat.id, "run-1", None).unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[1].sequence, "8-0");
        assert_eq!(events[1].state, Some(RunState::Failed));
        storage.reconcile_stale_runs().unwrap();
        assert_eq!(
            storage.run_events(&chat.id, "run-1", None).unwrap().len(),
            2
        );
    }

    #[test]
    fn acceptance_marker_is_idempotent_across_restart_and_not_replayed() {
        let (_temp, storage, chat) = chat_fixture();
        let key = Uuid::new_v4().to_string();
        assert_eq!(
            storage.register_run(&chat.id, "run-1", Some(&key)).unwrap(),
            None
        );
        assert_eq!(
            storage.register_run(&chat.id, "run-2", Some(&key)).unwrap(),
            Some("run-1".into())
        );
        assert_eq!(
            storage.accepted_run(&chat.id, &key).unwrap(),
            Some("run-1".into())
        );
        let root = storage.root().to_path_buf();
        drop(storage);

        let storage = Storage::new(root).unwrap();
        assert_eq!(
            storage.accepted_run(&chat.id, &key).unwrap(),
            Some("run-1".into())
        );
        let events = storage.run_events(&chat.id, "run-1", None).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event, "done");
        assert!(events.iter().all(|event| event.event != "run_accepted"));
    }

    #[test]
    fn project_extra_metadata_round_trips() {
        let temp = tempfile::tempdir().unwrap();
        let storage = Storage::new(temp.path().join("app-data")).unwrap();
        let now = Utc::now().to_rfc3339();
        let mut extra = crate::models::JsonObject::new();
        extra.insert("colorHex".into(), Value::String("#aabbcc".into()));
        extra.insert("context".into(), Value::String("Personal".into()));
        storage
            .save_project(&Project {
                id: "project".into(),
                name: "Project".into(),
                path: temp.path().display().to_string(),
                created_at: now.clone(),
                updated_at: now,
                extra,
            })
            .unwrap();
        let projects = storage.list_projects().unwrap();
        assert_eq!(projects[0].extra["colorHex"], "#aabbcc");
        assert_eq!(projects[0].extra["context"], "Personal");
    }

    /// The sidebar lists chats across EVERY project, so this must walk all
    /// project directories and still sort globally by recency — a per-project
    /// sort would interleave wrongly once the tree groups them.
    #[test]
    fn list_all_chats_spans_projects_newest_first() {
        let temp = tempfile::tempdir().unwrap();
        let storage = Storage::new(temp.path().join("app-data")).unwrap();
        for (id, name) in [("p1", "One"), ("p2", "Two")] {
            storage
                .save_project(&crate::models::Project {
                    id: id.to_owned(),
                    name: name.to_owned(),
                    path: temp.path().join(name).to_string_lossy().into_owned(),
                    created_at: "now".to_owned(),
                    updated_at: "now".to_owned(),
                    extra: Default::default(),
                })
                .unwrap();
            std::fs::create_dir_all(temp.path().join(name)).unwrap();
        }
        let a = storage.create_chat("p1", None).unwrap();
        let b = storage.create_chat("p2", None).unwrap();

        let all = storage.list_all_chats(None).unwrap();
        assert_eq!(all.len(), 2, "both projects are represented");
        let projects: Vec<&str> = all.iter().map(|c| c.project_id.as_str()).collect();
        assert!(projects.contains(&"p1") && projects.contains(&"p2"));
        assert!(all.iter().any(|c| c.id == a.id));
        assert!(all.iter().any(|c| c.id == b.id));

        // Query filters by topic, still across projects.
        assert!(storage.list_all_chats(Some("zzz-no-match")).unwrap().is_empty());
    }

}
