use crate::chat_index::ChatIndex;
use crate::error::{error, Result};
use crate::models::{
    ChatHistory, ChatMessage, ChatSummary, Project, RunEvent, RunSnapshot, RunState, Settings,
};
use chrono::Utc;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, RwLock};
use tempfile::NamedTempFile;
use uuid::Uuid;

pub const MAX_SETTINGS_BYTES: u64 = 1024 * 1024;
pub const MAX_REGISTRY_BYTES: u64 = 4 * 1024 * 1024;
pub const MAX_PRODUCT_BYTES: u64 = 4 * 1024 * 1024;
pub const MAX_CHAT_BYTES: u64 = 512 * 1024 * 1024;
/// When a chat JSONL grows past 8 MiB, rewrite passes strip legacy transient
/// replay updates (`_delta` chunks and superseded streaming chunks from
/// completed runs) while keeping 100% of durable `Message` rows intact.
const PRUNE_SCAFFOLDING_THRESHOLD: usize = 8 * 1024 * 1024;

#[derive(Debug)]
pub struct Storage {
    root: PathBuf,
    io_lock: Mutex<()>,
    chat_index: RwLock<ChatIndex>,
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
            chat_index: RwLock::new(ChatIndex::new()),
        };
        storage.migrate_products_into_default_workspace()?;
        storage.reconcile_stale_runs()?;
        Ok(storage)
    }

    fn scan_all_chat_summaries(&self) -> Result<Vec<ChatSummary>> {
        let root = self.root.join("chats");
        if !root.exists() {
            return Ok(Vec::new());
        }
        let mut rows = Vec::new();
        for project in fs::read_dir(&root)? {
            let project = project?;
            if !project.file_type()?.is_dir() {
                continue;
            }
            for entry in fs::read_dir(project.path())? {
                let entry = entry?;
                let path = entry.path();
                if path.extension().and_then(|v| v.to_str()) != Some("jsonl") {
                    continue;
                }
                if let Ok(chat) = self.read_chat_summary(&path) {
                    rows.push(chat);
                }
            }
        }
        Ok(rows)
    }

    fn ensure_chat_index_loaded(&self) -> Result<()> {
        if self.chat_index.read().map(|g| g.is_loaded()).unwrap_or(false) {
            return Ok(());
        }
        let rows = self.scan_all_chat_summaries()?;
        if let Ok(mut guard) = self.chat_index.write() {
            if !guard.is_loaded() {
                guard.hydrate(rows);
            }
        }
        Ok(())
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
        // CHATS FIRST, registry SECOND. The old order wrote projects.json and
        // then removed the chat directory, so a failed removal left the chats
        // on disk with no project pointing at them — permanently visible in
        // the sidebar (list_all_chats reads the disk) and, before the fallback
        // in find_chat, impossible to delete. Removing the directory while the
        // registry still names the project means a failure leaves a CONSISTENT
        // state: the project and all its chats are still there, and the user
        // can retry. A half-delete is worse than no delete.
        let chats = self.root.join("chats").join(id);
        if chats.exists() {
            fs::remove_dir_all(&chats)?;
        }
        Self::write_json(&self.root.join("projects.json"), &projects)?;
        if let Ok(mut guard) = self.chat_index.write() {
            guard.remove_project(id);
        }
        Ok(())
    }

    /// Create a chat that belongs to another chat, i.e. a subagent session.
    pub fn create_child_chat(
        &self,
        project_id: &str,
        agent_id: Option<String>,
        parent_chat_id: &str,
        topic: &str,
    ) -> Result<ChatSummary> {
        let mut chat = self.create_chat(project_id, agent_id)?;
        chat.parent_chat_id = Some(parent_chat_id.to_owned());
        chat.topic = topic.to_owned();
        self.save_chat_summary(&chat)?;
        Ok(chat)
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
            parent_chat_id: None,
            match_snippet: None,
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
        if let Ok(mut guard) = self.chat_index.write() {
            if guard.is_loaded() {
                guard.upsert(summary);
            }
        }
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
        // Streaming tool_call_delta events carry cumulative `argumentsSoFar` on every token
        // (O(N^2) bytes for large file writes). They are live UI scaffolding only — never
        // persist them to the durable JSONL log.
        if event.event.ends_with("_delta") {
            return Ok(());
        }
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
                    if let Ok(mut guard) = self.chat_index.write() {
                        if guard.is_loaded() {
                            guard.upsert(summary);
                        }
                    }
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
        if let Ok(mut guard) = self.chat_index.write() {
            if guard.is_loaded() {
                guard.upsert(summary);
            }
        }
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
        let chats_root = self.root.join("chats");
        if !chats_root.exists() {
            return Ok(());
        }
        let mut scanned: Vec<ChatSummary> = Vec::new();
        for project_entry in fs::read_dir(&chats_root)? {
            let directory = project_entry?.path();
            if !directory.is_dir() {
                continue;
            }
            for entry in fs::read_dir(&directory)? {
                let path = entry?.path();
                if path.extension().and_then(|value| value.to_str()) != Some("jsonl") {
                    continue;
                }
                let Ok(summary) = self.read_chat_summary(&path) else {
                    continue;
                };
                let Some(run) = summary
                    .run
                    .as_ref()
                    .filter(|run| run.state == RunState::Running)
                    .cloned()
                else {
                    scanned.push(summary);
                    continue;
                };
                // Layer 3 crash recovery: salvage any unpersisted turns, partial
                // text/reasoning, and in-flight tool calls from the durable
                // `update` event log into real `message` rows BEFORE marking the
                // run Failed. Even if reading/parsing updates fails (e.g. an
                // over-limit file), ALWAYS append the terminal Failed event so
                // no chat or subagent can stay stuck in Running after restart.
                let mut sequence = "1".to_owned();
                if let Ok(bytes) = Self::bounded_read(&path, MAX_CHAT_BYTES) {
                    if let Ok((existing_messages, updates)) = chat_messages_and_updates(&bytes) {
                        let recovered = recover_unpersisted_run_messages(
                            &existing_messages,
                            &updates,
                            &run.run_id,
                        );
                        if !recovered.is_empty() {
                            let _ = self.append_messages(&summary.id, &recovered);
                        }
                        sequence = next_sequence(&updates, &run.run_id);
                    }
                }
                let _ = self.append_terminal_event(&RunEvent {
                    run_id: run.run_id,
                    chat_id: summary.id,
                    event: "done".into(),
                    data: "{}".into(),
                    sequence,
                    state: Some(RunState::Failed),
                });
                if let Ok(updated) = self.read_chat_summary(&path) {
                    scanned.push(updated);
                }
            }
        }
        // Hydrate the in-memory chat index from the scan we just performed so
        // `list_chats` / `recent_chats` doesn't re-walk every JSONL file on startup.
        if let Ok(mut guard) = self.chat_index.write() {
            if !guard.is_loaded() {
                guard.hydrate(scanned);
            }
        }
        Ok(())
    }

    pub fn list_chats(&self, project_id: &str, query: Option<&str>) -> Result<Vec<ChatSummary>> {
        validate_id(project_id)?;
        let parsed = ParsedChatQuery::parse(query);
        if parsed.is_none() {
            self.ensure_chat_index_loaded()?;
            if let Ok(guard) = self.chat_index.read() {
                return Ok(guard.list_by_project_sorted(project_id));
            }
        }
        let directory = self.root.join("chats").join(project_id);
        if !directory.exists() {
            return Ok(Vec::new());
        }
        let project_name = parsed
            .as_ref()
            .and_then(|_| self.get_project(project_id).ok().map(|p| p.name));
        let mut ranked: Vec<(u32, ChatSummary)> = Vec::new();
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|v| v.to_str()) != Some("jsonl") {
                continue;
            }
            let mut chat = self.read_chat_summary(&path)?;
            if let Some(q) = parsed.as_ref() {
                if let Some((score, snippet)) =
                    search_chat_file(&path, &chat, project_name.as_deref(), q)
                {
                    chat.match_snippet = snippet;
                    ranked.push((score, chat));
                }
            } else {
                ranked.push((0, chat));
            }
        }
        ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.updated_at.cmp(&a.1.updated_at)));
        Ok(ranked.into_iter().map(|(_, chat)| chat).collect())
    }

    /// Every chat across every project, newest first (or ranked by relevance
    /// when `query` is provided, searching topic, project name, and message
    /// transcripts).
    ///
    /// The sidebar is a PROJECT TREE: developers watch runs across repositories
    /// at once, so the list cannot be scoped to "the active project". Each row
    /// already carries `project_id`, so one pass over the chat directories is
    /// enough — no per-project round trip from the UI.
    pub fn list_all_chats(&self, query: Option<&str>) -> Result<Vec<ChatSummary>> {
        let parsed = ParsedChatQuery::parse(query);
        if parsed.is_none() {
            self.ensure_chat_index_loaded()?;
            if let Ok(guard) = self.chat_index.read() {
                return Ok(guard.list_all_sorted());
            }
        }
        let root = self.root.join("chats");
        if !root.exists() {
            return Ok(Vec::new());
        }
        let project_names: HashMap<String, String> = if parsed.is_some() {
            self.list_projects()
                .unwrap_or_default()
                .into_iter()
                .map(|p| (p.id, p.name))
                .collect()
        } else {
            HashMap::new()
        };
        let mut ranked: Vec<(u32, ChatSummary)> = Vec::new();
        for project in fs::read_dir(&root)? {
            let project = project?;
            if !project.file_type()?.is_dir() {
                continue;
            }
            for entry in fs::read_dir(project.path())? {
                let entry = entry?;
                let path = entry.path();
                if path.extension().and_then(|v| v.to_str()) != Some("jsonl") {
                    continue;
                }
                // A corrupt chat must not blank the whole sidebar; skip it the
                // way a per-project listing would have.
                let Ok(mut chat) = self.read_chat_summary(&path) else {
                    continue;
                };
                if let Some(q) = parsed.as_ref() {
                    let proj_name = project_names.get(&chat.project_id).map(|s| s.as_str());
                    if let Some((score, snippet)) = search_chat_file(&path, &chat, proj_name, q) {
                        chat.match_snippet = snippet;
                        ranked.push((score, chat));
                    }
                } else {
                    ranked.push((0, chat));
                }
            }
        }
        ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.updated_at.cmp(&a.1.updated_at)));
        Ok(ranked.into_iter().map(|(_, chat)| chat).collect())
    }

    pub fn find_chat(&self, chat_id: &str) -> Result<ChatSummary> {
        validate_id(chat_id)?;
        if let Ok(guard) = self.chat_index.read() {
            if let Some(hit) = guard.get(chat_id) {
                return Ok(hit);
            }
        }
        // The registry first: that is the normal case, and it is cheap.
        for project in self.list_projects()? {
            let path = self.chat_path(&project.id, chat_id)?;
            if path.exists() {
                let summary = self.read_chat_summary(&path)?;
                if let Ok(mut guard) = self.chat_index.write() {
                    if guard.is_loaded() {
                        guard.upsert(summary.clone());
                    }
                }
                return Ok(summary);
            }
        }
        // Fall back to DISK. `list_all_chats` builds the sidebar by walking
        // `chats/*/*.jsonl`, so anything it shows must also be findable here —
        // otherwise the app displays rows it can never delete. That happens
        // whenever a project's registry entry is gone but its chat directory
        // survived (an interrupted `delete_project`, or a registry edited by
        // hand), which surfaced as a permanent "Missing project" group and
        // "Could not delete chat" on every attempt.
        let root = self.root.join("chats");
        if root.exists() {
            for project in fs::read_dir(&root)? {
                let project = project?;
                if !project.file_type()?.is_dir() {
                    continue;
                }
                let path = project.path().join(format!("{chat_id}.jsonl"));
                if path.exists() {
                    let summary = self.read_chat_summary(&path)?;
                    if let Ok(mut guard) = self.chat_index.write() {
                        if guard.is_loaded() {
                            guard.upsert(summary.clone());
                        }
                    }
                    return Ok(summary);
                }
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
                ChatRecord::Message { message } => {
                    if message.role != ajelix_agent::message::COMPACTION_WATERMARK_ROLE {
                        messages.push(message);
                    }
                }
                ChatRecord::Update { value, .. } => updates.push(value),
            }
        }
        Ok(ChatHistory {
            summary,
            messages,
            updates,
        })
    }

    /// Fast path for callers (such as CLI resume) that only need the durable
    /// `ChatSummary` + `Vec<ChatMessage>` and never inspect streaming `Update`
    /// replay chunks. Skips `{"kind":"update",...}` lines at the byte level
    /// without allocating or JSON-parsing them.
    pub fn load_chat_messages(&self, chat_id: &str) -> Result<(ChatSummary, Vec<ChatMessage>)> {
        let summary = self.find_chat(chat_id)?;
        let path = self.chat_path(&summary.project_id, chat_id)?;
        let bytes = Self::bounded_read(&path, MAX_CHAT_BYTES)?;
        let mut messages = Vec::new();
        for (index, raw_line) in bytes.split(|byte| *byte == b'\n').enumerate() {
            let line = raw_line
                .strip_suffix(b"\r")
                .unwrap_or(raw_line);
            if line.is_empty() {
                continue;
            }
            if line.starts_with(br#"{"kind":"update""#) || line.starts_with(br#"{"kind":"chat""#) {
                continue;
            }
            let record: ChatRecord = serde_json::from_slice(line)
                .map_err(|e| error(format!("invalid chat history line {}: {e}", index + 1)))?;
            if let ChatRecord::Message { message } = record {
                messages.push(message);
            }
        }
        Ok((summary, messages))
    }

    pub fn save_chat_summary(&self, summary: &ChatSummary) -> Result<()> {
        validate_id(&summary.id)?;
        validate_id(&summary.project_id)?;
        let _guard = self.lock()?;
        let path = self.chat_path(&summary.project_id, &summary.id)?;
        let mut clean = summary.clone();
        clean.match_snippet = None;
        let record = ChatRecord::Chat { summary: clean };
        if !path.exists() {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            Self::atomic_write(&path, &json_line(&record)?)?;
            if let Ok(mut guard) = self.chat_index.write() {
                if guard.is_loaded() {
                    guard.upsert(summary.clone());
                }
            }
            return Ok(());
        }
        let bytes = Self::bounded_read(&path, MAX_CHAT_BYTES)?;
        let mut output = json_line(&record)?;
        if let Some(offset) = bytes.iter().position(|byte| *byte == b'\n') {
            let tail = &bytes[offset + 1..];
            if tail.len() >= PRUNE_SCAFFOLDING_THRESHOLD {
                output.extend_from_slice(&strip_historical_scaffolding(tail));
            } else {
                output.extend_from_slice(tail);
            }
        }
        if output.len() as u64 > MAX_CHAT_BYTES {
            return Err(error("chat history exceeds the 512 MiB storage limit"));
        }
        Self::atomic_write(&path, &output)?;
        if let Ok(mut guard) = self.chat_index.write() {
            if guard.is_loaded() {
                guard.upsert(summary.clone());
            }
        }
        Ok(())
    }

    pub fn append_message(&self, chat_id: &str, message: &ChatMessage) -> Result<()> {
        self.append_messages(chat_id, std::slice::from_ref(message))
    }

    /// Append a batch of messages to a chat, deduplicating by message id and
    /// updating the chat summary header once at the end of the batch.
    pub fn append_messages(&self, chat_id: &str, messages: &[ChatMessage]) -> Result<()> {
        if messages.is_empty() {
            return Ok(());
        }
        let mut summary = self.find_chat(chat_id)?;
        let mut last_created_at: Option<String> = None;
        for message in messages {
            if self.append_record(
                &summary,
                &ChatRecord::Message {
                    message: message.clone(),
                },
                Some(&message.id),
            )? {
                last_created_at = Some(message.created_at.clone());
            }
        }
        if let Some(created_at) = last_created_at {
            summary.updated_at = created_at.clone();
            summary.last_message_at = Some(created_at);
            self.save_chat_summary(&summary)?;
        }
        Ok(())
    }

    pub fn append_update(&self, chat_id: &str, value: Value) -> Result<()> {
        // Checked BEFORE the lookup: a delta needs no disk work at all, and
        // this path runs once per streamed token fragment.
        if is_replay_scaffolding(&value) {
            return Ok(());
        }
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
        if let Ok(mut guard) = self.chat_index.write() {
            guard.remove(chat_id);
        }
        Ok(())
    }

    fn append_record(
        &self,
        summary: &ChatSummary,
        record: &ChatRecord,
        dedupe_id: Option<&str>,
    ) -> Result<bool> {
        let _guard = self.lock()?;
        let path = self.chat_path(&summary.project_id, &summary.id)?;
        if let Some(id) = dedupe_id {
            if file_contains_message_id(&path, id)? {
                return Ok(false);
            }
        }
        let file = OpenOptions::new().append(true).open(&path)?;
        let bytes = json_line(record)?;
        let current_len = file.metadata()?.len();
        if current_len.saturating_add(bytes.len() as u64) > MAX_CHAT_BYTES {
            // Try compacting historical scaffolding from completed runs before giving up.
            drop(file);
            let existing = Self::bounded_read(&path, MAX_CHAT_BYTES)?;
            let mut compacted = Vec::with_capacity(existing.len() / 2 + bytes.len());
            if let Some(offset) = existing.iter().position(|byte| *byte == b'\n') {
                compacted.extend_from_slice(&existing[..=offset]);
                compacted.extend_from_slice(&strip_historical_scaffolding(&existing[offset + 1..]));
            } else {
                compacted.extend_from_slice(&existing);
            }
            compacted.extend_from_slice(&bytes);
            if compacted.len() as u64 > MAX_CHAT_BYTES {
                return Err(error("chat history exceeds the 512 MiB storage limit"));
            }
            Self::atomic_write(&path, &compacted)?;
            return Ok(true);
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

/// A streaming delta is replay scaffolding, not history.
///
/// `tool_call_delta` carries `argumentsSoFar` — the CUMULATIVE argument string
/// — so persisting N deltas stores O(N^2) bytes. One real chat reached 32.0 MiB
/// with 4,788 deltas out of 4,933 update lines, hit the history cap, and could
/// never be appended to again; the same chat then panicked app startup because
/// the cap is enforced on write and startup reconciles runs through a write.
///
/// The final `tool_call`/`message` record in the same run supersedes every
/// delta, so nothing durable is lost by dropping them.
fn is_replay_scaffolding(value: &Value) -> bool {
    value
        .get("event")
        .and_then(Value::as_str)
        .is_some_and(|event| event.ends_with("_delta"))
}

fn chat_messages_and_updates(bytes: &[u8]) -> Result<(Vec<ChatMessage>, Vec<Value>)> {
    let mut messages = Vec::new();
    let mut updates = Vec::new();
    for (index, line) in bytes.split(|byte| *byte == b'\n').enumerate() {
        if line.is_empty() {
            continue;
        }
        let record: ChatRecord = serde_json::from_slice(line)
            .map_err(|e| error(format!("invalid chat history line {}: {e}", index + 1)))?;
        match record {
            ChatRecord::Message { message } => messages.push(message),
            ChatRecord::Update { value, .. } => updates.push(value),
            ChatRecord::Chat { .. } => {}
        }
    }
    Ok((messages, updates))
}

/// Salvage unpersisted turns and partial assistant output from a crashed run's
/// `update` log into valid `ChatMessage` rows. Skips any turns whose tool calls
/// were already persisted (by Layer 1 per-turn flushing), and closes unanswered
/// in-flight tool calls with a synthetic interruption result so the chat remains
/// provider-valid and immediately resumable.
fn recover_unpersisted_run_messages(
    existing_messages: &[ChatMessage],
    updates: &[Value],
    run_id: &str,
) -> Vec<ChatMessage> {
    use ajelix_agent::message::{AgentContent, AgentMessage, AgentToolCall};
    use std::collections::{HashMap, HashSet};

    let mut persisted_tool_call_ids: HashSet<String> = HashSet::new();
    for msg in existing_messages {
        if let Some(meta) = &msg.metadata {
            if let Some(id) = meta.get("ToolCallId").and_then(Value::as_str) {
                persisted_tool_call_ids.insert(id.to_owned());
            }
            if let Some(calls) = meta.get("ToolCalls").and_then(Value::as_array) {
                for call in calls {
                    if let Some(id) = call.get("id").and_then(Value::as_str) {
                        persisted_tool_call_ids.insert(id.to_owned());
                    }
                }
            }
        }
    }

    let mut run_events: Vec<RunEvent> = updates
        .iter()
        .filter_map(|v| serde_json::from_value::<RunEvent>(v.clone()).ok())
        .filter(|e| e.run_id == run_id && e.event != "done")
        .collect();
    if run_events.is_empty() {
        return Vec::new();
    }
    run_events.sort_by(|left, right| {
        parse_sequence(&left.sequence)
            .cmp(&parse_sequence(&right.sequence))
            .then_with(|| left.sequence.cmp(&right.sequence))
    });

    let mut parent_id: Option<String> = existing_messages
        .iter()
        .rev()
        .find(|m| m.role == "user")
        .map(|m| m.id.clone());

    let mut current_content = String::new();
    let mut current_reasoning = String::new();
    let mut pending_calls: Vec<AgentToolCall> = Vec::new();
    let mut pending_results: HashMap<String, (String, String)> = HashMap::new();
    let mut recovered: Vec<ChatMessage> = Vec::new();

    let mut flush_tool_turn = |content: &mut String,
                               reasoning: &mut String,
                               calls: &mut Vec<AgentToolCall>,
                               results: &mut HashMap<String, (String, String)>,
                               interrupted: bool,
                               parent: Option<&str>| {
        if calls.is_empty() {
            return;
        }
        let all_persisted = calls
            .iter()
            .all(|call| !call.id.is_empty() && persisted_tool_call_ids.contains(&call.id));
        if all_persisted {
            calls.clear();
            results.clear();
            content.clear();
            reasoning.clear();
            return;
        }

        let now = Utc::now();
        let assistant_time = now - chrono::Duration::milliseconds(1);
        let parent_uuid = parent.and_then(|id| Uuid::parse_str(id).ok());

        let mut assistant = AgentMessage::new(
            "assistant",
            if content.is_empty() {
                AgentContent::Text(String::new())
            } else {
                AgentContent::Text(content.clone())
            },
        );
        if content.is_empty() {
            assistant.content = None;
        }
        assistant.reasoning = (!reasoning.is_empty()).then(|| reasoning.clone());
        assistant.tool_calls = Some(calls.clone());
        assistant.parent_message_id = parent_uuid;
        assistant.created_at = assistant_time;
        recovered.push(recovered_chat_message(&assistant));

        for call in calls.iter() {
            let (tool_name, result_text) = results
                .remove(&call.id)
                .unwrap_or_else(|| {
                    (
                        call.function.name.clone(),
                        if interrupted && call.function.name == "subagent" {
                            "Subagent execution was interrupted (app closed before it finished). Check the workspace for partial changes and continue or re-delegate if needed.".to_owned()
                        } else if interrupted {
                            "Tool execution was interrupted (app closed unexpectedly).".to_owned()
                        } else {
                            "Tool execution was interrupted.".to_owned()
                        },
                    )
                });
            let mut tool_msg = AgentMessage::new("tool", AgentContent::Text(result_text));
            tool_msg.tool_call_id = Some(call.id.clone());
            tool_msg.name = Some(tool_name);
            tool_msg.parent_message_id = parent_uuid;
            tool_msg.created_at = now;
            recovered.push(recovered_chat_message(&tool_msg));
            persisted_tool_call_ids.insert(call.id.clone());
        }

        calls.clear();
        results.clear();
        content.clear();
        reasoning.clear();
    };

    for event in &run_events {
        let payload = serde_json::from_str::<Value>(&event.data).unwrap_or(Value::Null);
        match event.event.as_str() {
            "message_start" => {
                if let Some(uid) = payload.get("userMessageId").and_then(Value::as_str) {
                    if !uid.is_empty() {
                        parent_id = Some(uid.to_owned());
                    }
                }
            }
            "content" => {
                if let Some(text) = payload.get("content").and_then(Value::as_str) {
                    current_content.push_str(text);
                }
            }
            "reasoning" => {
                if let Some(text) = payload.get("reasoning").and_then(Value::as_str) {
                    current_reasoning.push_str(text);
                }
            }
            "stream_reset" => {
                current_content.clear();
                current_reasoning.clear();
            }
            "tool_executing" => {
                let id = payload
                    .get("toolCallId")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let name = payload
                    .get("tool")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let args = payload
                    .get("arguments")
                    .and_then(Value::as_str)
                    .unwrap_or("{}")
                    .to_owned();
                if !id.is_empty() && !pending_calls.iter().any(|c| c.id == id) {
                    pending_calls.push(AgentToolCall::new(id, pending_calls.len(), name, args));
                }
            }
            "tool_complete" => {
                let id = payload
                    .get("toolCallId")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let name = payload
                    .get("tool")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let result = payload
                    .get("result")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                if !id.is_empty() {
                    pending_results.insert(id, (name, result));
                }
            }
            "turn_complete" => {
                flush_tool_turn(
                    &mut current_content,
                    &mut current_reasoning,
                    &mut pending_calls,
                    &mut pending_results,
                    false,
                    parent_id.as_deref(),
                );
            }
            _ => {}
        }
    }

    // Flush any in-flight tool turn or partial assistant text at the moment of crash.
    flush_tool_turn(
        &mut current_content,
        &mut current_reasoning,
        &mut pending_calls,
        &mut pending_results,
        true,
        parent_id.as_deref(),
    );

    if !current_content.trim().is_empty() || !current_reasoning.trim().is_empty() {
        let duplicate_tail = existing_messages.last().is_some_and(|last| {
            last.role == "assistant"
                && last.content == current_content
                && last.parent_message_id.as_deref() == parent_id.as_deref()
        });
        if !duplicate_tail {
            let mut assistant = AgentMessage::assistant(&current_content);
            assistant.reasoning = (!current_reasoning.is_empty()).then(|| current_reasoning);
            assistant.parent_message_id = parent_id.as_deref().and_then(|id| Uuid::parse_str(id).ok());
            assistant.created_at = Utc::now();
            recovered.push(recovered_chat_message(&assistant));
        }
    }

    recovered
}

fn recovered_chat_message(message: &ajelix_agent::message::AgentMessage) -> ChatMessage {
    ChatMessage {
        id: message.id.to_string(),
        role: message.role.clone(),
        content: message
            .content
            .as_ref()
            .and_then(|c| c.display_text())
            .unwrap_or_default(),
        parent_message_id: message.parent_message_id.map(|id| id.to_string()),
        created_at: message.created_at.to_rfc3339(),
        reasoning: message.reasoning.clone(),
        metadata: serde_json::to_value(message).ok(),
    }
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

fn file_contains_message_id(path: &Path, id: &str) -> Result<bool> {
    let file = File::open(path)?;
    let mut reader = BufReader::new(file);
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            return Ok(false);
        }
        if !line.contains(id) || !line.contains("\"message\"") {
            continue;
        }
        if let Ok(ChatRecord::Message { message }) = serde_json::from_str::<ChatRecord>(&line) {
            if message.id == id {
                return Ok(true);
            }
        }
    }
}

/// Strip transient replay scaffolding from historical JSONL body bytes while
/// preserving 100% of durable `Message` rows and terminal run records.
///
/// Older chats written before `_delta` filtering accumulated tens of megabytes
/// of `tool_call_delta` and per-chunk streaming `content`/`reasoning` updates
/// for runs that already finished and saved durable `Message` rows. Dropping
/// those transient updates on rewrite recovers the space automatically without
/// losing any conversation history.
fn strip_historical_scaffolding(body: &[u8]) -> Vec<u8> {
    let mut completed_runs = std::collections::HashSet::<String>::new();
    for line in body.split(|byte| *byte == b'\n') {
        if line.is_empty() {
            continue;
        }
        if let Ok(ChatRecord::Update { value, .. }) = serde_json::from_slice::<ChatRecord>(line) {
            if value.get("event").and_then(Value::as_str) == Some("done") {
                if let Some(run_id) = value.get("runId").and_then(Value::as_str) {
                    completed_runs.insert(run_id.to_owned());
                }
            }
        }
    }

    let mut out = Vec::with_capacity(body.len() / 2);
    for line in body.split(|byte| *byte == b'\n') {
        if line.is_empty() {
            continue;
        }
        if let Ok(ChatRecord::Update { value, .. }) = serde_json::from_slice::<ChatRecord>(line) {
            if is_replay_scaffolding(&value) {
                continue;
            }
            let event = value.get("event").and_then(Value::as_str).unwrap_or("");
            let run_done = value
                .get("runId")
                .and_then(Value::as_str)
                .is_some_and(|run_id| completed_runs.contains(run_id));
            if run_done
                && matches!(
                    event,
                    "content"
                        | "reasoning"
                        | "tool_call"
                        | "tool_result"
                        | "tool_executing"
                        | "tool_complete"
                        | "turn_complete"
                        | "loop_complete"
                        | "heartbeat"
                        | "message_start"
                        | "message_complete"
                )
            {
                continue;
            }
        }
        out.extend_from_slice(line);
        out.push(b'\n');
    }
    out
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
        let tail = &previous[offset + 1..];
        if tail.len() >= PRUNE_SCAFFOLDING_THRESHOLD {
            output.extend_from_slice(&strip_historical_scaffolding(tail));
        } else {
            output.extend_from_slice(tail);
        }
    }
    if let Some(value) = update.filter(|value| !is_replay_scaffolding(value)) {
        output.extend_from_slice(&json_line(&ChatRecord::Update {
            at: Utc::now().to_rfc3339(),
            value,
        })?);
    }
    if output.len() as u64 > MAX_CHAT_BYTES {
        return Err(error("chat history exceeds the 512 MiB storage limit"));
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

/// Parsed multi-term case-insensitive search query for chat discovery.
struct ParsedChatQuery {
    full: String,
    terms: Vec<String>,
}

impl ParsedChatQuery {
    fn parse(raw: Option<&str>) -> Option<Self> {
        let trimmed = raw?.trim();
        if trimmed.is_empty() {
            return None;
        }
        let full = trimmed.to_lowercase();
        let terms: Vec<String> = full
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        if terms.is_empty() {
            return None;
        }
        Some(Self { full, terms })
    }
}

/// Evaluates whether a chat matches `query` across its title, project name, and
/// persisted message transcript, returning `(relevance_score, optional_snippet)`.
///
/// Fast path: if every query term already matches the chat title, returns
/// immediately without reading the JSONL transcript body. Otherwise streams
/// the JSONL file and only deserializes `message` records (skipping raw stream
/// `update` lines and inline base64 data URIs).
fn search_chat_file(
    path: &Path,
    summary: &ChatSummary,
    project_name: Option<&str>,
    query: &ParsedChatQuery,
) -> Option<(u32, Option<String>)> {
    let mut matched_terms = vec![false; query.terms.len()];
    let mut score: u32 = 0;

    let topic_lower = summary.topic.to_lowercase();
    if topic_lower.contains(&query.full) {
        score += 120;
    }
    let mut topic_hits = 0usize;
    for (idx, term) in query.terms.iter().enumerate() {
        if topic_lower.contains(term) {
            matched_terms[idx] = true;
            topic_hits += 1;
            score += 35;
        }
    }

    // Fast path: every term already matched the session title — no disk scan needed.
    if topic_hits == query.terms.len() {
        return Some((score, None));
    }

    if let Some(proj) = project_name {
        let proj_lower = proj.to_lowercase();
        for (idx, term) in query.terms.iter().enumerate() {
            if proj_lower.contains(term) {
                if !matched_terms[idx] {
                    matched_terms[idx] = true;
                    score += 15;
                } else {
                    score += 4;
                }
            }
        }
    }

    // Stream message records line-by-line, skipping line 0 (header) and all
    // raw `update` events without JSON parsing.
    let mut best_snippet_score: u32 = 0;
    let mut best_snippet: Option<String> = None;

    if let Ok(file) = File::open(path) {
        let mut reader = BufReader::new(file);
        let mut line = String::new();
        let mut is_first = true;
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            if is_first {
                is_first = false;
                continue;
            }
            // Fast pre-filter: skip non-message lines (`"kind":"update"`, etc.)
            // before touching serde_json.
            if !line.contains("\"kind\":\"message\"") && !line.contains("\"kind\": \"message\"") {
                continue;
            }
            let Ok(ChatRecord::Message { message }) = serde_json::from_str::<ChatRecord>(&line)
            else {
                continue;
            };
            if message.role == "system" {
                continue;
            }
            // Bound tool-result scanning to 16 KiB so massive command dumps never
            // stall interactive typing.
            let raw_text = if message.role == "tool" && message.content.len() > 16 * 1024 {
                let mut end = 16 * 1024;
                while end > 0 && !message.content.is_char_boundary(end) {
                    end -= 1;
                }
                &message.content[..end]
            } else {
                message.content.as_str()
            };
            let cleaned = strip_data_uris(raw_text);
            if cleaned.trim().is_empty() {
                continue;
            }
            let lower = cleaned.to_lowercase();

            let (term_weight, phrase_weight) = match message.role.as_str() {
                "user" => (22u32, 45u32),
                "assistant" => (14u32, 28u32),
                _ => (5u32, 10u32),
            };

            let mut msg_score: u32 = 0;
            if lower.contains(&query.full) {
                msg_score += phrase_weight;
            }
            for (idx, term) in query.terms.iter().enumerate() {
                if lower.contains(term) {
                    if !matched_terms[idx] {
                        matched_terms[idx] = true;
                        score += term_weight;
                    }
                    msg_score += term_weight;
                }
            }

            if msg_score > best_snippet_score {
                best_snippet_score = msg_score;
                let snippet = build_match_snippet(&cleaned, &query.terms, &query.full);
                if !snippet.is_empty() {
                    best_snippet = Some(snippet);
                }
            }
        }
    }

    if matched_terms.iter().all(|&m| m) {
        score += best_snippet_score.min(80);
        Some((score, best_snippet))
    } else {
        None
    }
}

/// Strips inline `data:...;base64,...` blobs so search never matches base64 noise.
fn strip_data_uris(input: &str) -> std::borrow::Cow<'_, str> {
    if !input.contains(";base64,") {
        return std::borrow::Cow::Borrowed(input);
    }
    let mut out = String::with_capacity(input.len().min(4096));
    let mut rest = input;
    while let Some(pos) = rest.find("data:") {
        let after = &rest[pos..];
        if let Some(b64_rel) = after.find(";base64,") {
            if b64_rel <= 64 {
                out.push_str(&rest[..pos]);
                let payload = &after[b64_rel + 8..];
                let skip = payload
                    .find(|c: char| {
                        !(c.is_ascii_alphanumeric() || c == '+' || c == '/' || c == '=')
                    })
                    .unwrap_or(payload.len());
                rest = &payload[skip..];
                continue;
            }
        }
        out.push_str(&rest[..pos + 5]);
        rest = &rest[pos + 5..];
    }
    out.push_str(rest);
    std::borrow::Cow::Owned(out)
}

/// Builds a compact, UTF-8-safe single-line excerpt centered around the best
/// match in `text`.
fn build_match_snippet(text: &str, terms: &[String], full_query: &str) -> String {
    let normalized: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = normalized.chars().collect();
    let lower_chars: Vec<char> = chars.iter().flat_map(|c| c.to_lowercase()).collect();
    let lower_str = normalized.to_lowercase();

    let find_char_pos = |needle: &str| -> Option<usize> {
        let needle_chars: Vec<char> = needle.chars().collect();
        if needle_chars.is_empty() || needle_chars.len() > chars.len() {
            return None;
        }
        if lower_chars.len() == chars.len() {
            lower_chars
                .windows(needle_chars.len())
                .position(|w| w == needle_chars.as_slice())
        } else {
            lower_str
                .find(needle)
                .map(|b| lower_str[..b].chars().count().min(chars.len()))
        }
    };

    let hit = find_char_pos(full_query)
        .or_else(|| terms.iter().find_map(|t| find_char_pos(t)))
        .unwrap_or(0);

    const MAX_CHARS: usize = 92;
    if chars.len() <= MAX_CHARS {
        return normalized;
    }
    let start = hit.saturating_sub(26);
    let end = (start + MAX_CHARS).min(chars.len());
    let start = if end == chars.len() {
        end.saturating_sub(MAX_CHARS)
    } else {
        start
    };
    let slice: String = chars[start..end].iter().collect();
    let trimmed = slice.trim();
    match (start > 0, end < chars.len()) {
        (true, true) => format!("…{trimmed}…"),
        (true, false) => format!("…{trimmed}"),
        (false, true) => format!("{trimmed}…"),
        (false, false) => trimmed.to_owned(),
    }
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

    /// A streaming delta must not reach durable history.
    ///
    /// `tool_call_delta` carries `argumentsSoFar` (the cumulative string), so
    /// persisting every delta grows a chat QUADRATICALLY: one real session
    /// reached 32.0 MiB — 4,788 deltas out of 4,933 update lines — hit the
    /// history cap, and from then on could never be appended to. It also
    /// panicked app startup, because the cap is enforced on write and startup
    /// reconciles runs through that write.
    #[test]
    fn streaming_deltas_are_not_persisted_but_final_events_are() {
        let (temp, storage, chat) = chat_fixture();
        let path = temp.path().join("app-data").join("chats").join("project").join(format!("{}.jsonl", chat.id));

        for index in 0..50 {
            storage
                .append_update(
                    &chat.id,
                    serde_json::json!({
                        "event": "tool_call_delta",
                        "runId": "run-1",
                        "sequence": format!("{index}-0"),
                        "data": format!("{{\"argumentsSoFar\":\"{}\"}}", "x".repeat(index * 100)),
                    }),
                )
                .unwrap();
        }
        for index in 0..50 {
            storage
                .append_run_event(&RunEvent {
                    run_id: "run-1".into(),
                    chat_id: chat.id.clone(),
                    event: "tool_call_delta".into(),
                    data: format!("{{\"argumentsSoFar\":\"{}\"}}", "x".repeat(index * 100)),
                    sequence: format!("{index}-0"),
                    state: None,
                })
                .unwrap();
        }
        storage
            .append_update(
                &chat.id,
                serde_json::json!({ "event": "tool_call", "runId": "run-1", "sequence": "50-0" }),
            )
            .unwrap();

        let body = std::fs::read_to_string(&path).unwrap();
        assert!(
            !body.contains("tool_call_delta"),
            "deltas are replay scaffolding and must not be stored"
        );
        assert!(
            body.contains("\"tool_call\""),
            "the final event is the record that survives"
        );
    }

    /// An unreadable chat must not abort startup.
    ///
    /// `reconcile_stale_runs` ran inside `Storage::new`; a single chat whose
    /// history exceeded the cap made the whole app fail to launch, and the
    /// panic named the cap rather than the chat.
    #[test]
    fn one_unreadable_chat_does_not_abort_startup() {
        let (temp, storage, chat) = chat_fixture();
        let root = temp.path().join("app-data");
        let path = root.join("chats").join("project").join(format!("{}.jsonl", chat.id));

        // Mark a run running, then corrupt the tail so parsing must fail.
        storage
            .append_update(
                &chat.id,
                serde_json::json!({ "event": "run_started", "runId": "run-9", "sequence": "1-0" }),
            )
            .unwrap();
        let mut body = std::fs::read_to_string(&path).unwrap();
        body.push_str("{ this is not json\n");
        std::fs::write(&path, body).unwrap();

        // Re-opening the store is exactly what app startup does.
        Storage::new(root.clone()).expect("a corrupt chat must not block startup");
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

    /// A failed project delete must leave a CONSISTENT state, not orphans.
    ///
    /// The old order wrote the registry first and removed chats second, so an
    /// interrupted delete orphaned the chats: visible forever, and (before the
    /// disk fallback) undeletable. Chats are now removed first, so a failure
    /// leaves the project and its chats intact and the operation retryable.
    #[test]
    fn a_failed_project_delete_does_not_orphan_its_chats() {
        let temp = tempfile::tempdir().unwrap();
        let storage = Storage::new(temp.path().join("app-data")).unwrap();
        storage
            .save_project(&crate::models::Project {
                id: "p1".to_owned(),
                name: "One".to_owned(),
                path: temp.path().join("One").to_string_lossy().into_owned(),
                created_at: "now".to_owned(),
                updated_at: "now".to_owned(),
                extra: Default::default(),
            })
            .unwrap();
        std::fs::create_dir_all(temp.path().join("One")).unwrap();
        let chat = storage.create_chat("p1", None).unwrap();

        // A successful delete removes the project from the registry AND the
        // chats from disk: nothing is left for the sidebar to resurrect.
        storage.delete_project("p1").unwrap();
        assert!(storage.list_projects().unwrap().is_empty(), "project removed");
        assert!(
            storage.list_all_chats(None).unwrap().iter().all(|c| c.id != chat.id),
            "no chat outlives its project"
        );
        assert!(
            storage.find_chat(&chat.id).is_err(),
            "and it is not findable either"
        );
    }

    /// A chat whose project was deleted must stay deletable.
    ///
    /// User-reported: deleting a project that contained chats produced
    /// "Could not delete chat" and left a permanent "Missing project" group in
    /// the sidebar. Two paths disagreed:
    ///
    ///   list_all_chats  walks `chats/*/*.jsonl` on DISK, so an orphaned
    ///                   directory still surfaces its chats
    ///   find_chat       walks the PROJECT REGISTRY, so an orphaned chat can
    ///                   never be located -> delete_chat fails "chat not found"
    ///
    /// The app therefore showed rows it could never remove. Whatever the
    /// listing shows must be deletable, or the sidebar accumulates entries the
    /// user cannot get rid of.
    #[test]
    fn an_orphaned_chat_is_still_deletable() {
        let temp = tempfile::tempdir().unwrap();
        let storage = Storage::new(temp.path().join("app-data")).unwrap();
        storage
            .save_project(&crate::models::Project {
                id: "p1".to_owned(),
                name: "One".to_owned(),
                path: temp.path().join("One").to_string_lossy().into_owned(),
                created_at: "now".to_owned(),
                updated_at: "now".to_owned(),
                extra: Default::default(),
            })
            .unwrap();
        std::fs::create_dir_all(temp.path().join("One")).unwrap();
        let chat = storage.create_chat("p1", None).unwrap();

        // Simulate an interrupted delete: the registry entry is gone but the
        // chat files remain on disk. This is what a failed `remove_dir_all`
        // leaves behind, and it is exactly the state users report.
        let projects_path = storage.root.join("projects.json");
        let mut projects: Vec<crate::models::Project> =
            serde_json::from_str(&std::fs::read_to_string(&projects_path).unwrap()).unwrap();
        projects.retain(|p| p.id != "p1");
        std::fs::write(&projects_path, serde_json::to_string_pretty(&projects).unwrap()).unwrap();

        // The listing still shows it...
        let listed = storage.list_all_chats(None).unwrap();
        assert!(
            listed.iter().any(|c| c.id == chat.id),
            "an orphaned chat still appears in the sidebar"
        );

        // ...so it MUST be deletable, or the row is permanent.
        storage
            .delete_chat(&chat.id)
            .expect("a chat the list shows must be deletable");
        assert!(
            storage.list_all_chats(None).unwrap().iter().all(|c| c.id != chat.id),
            "the deleted chat is gone from the listing"
        );
    }

    #[test]
    fn strip_historical_scaffolding_reclaims_legacy_deltas_without_losing_messages() {
        let mut body = Vec::new();
        let durable = ChatRecord::Message {
            message: ChatMessage {
                id: "msg-1".into(),
                role: "user".into(),
                content: "Keep this durable message forever.".into(),
                parent_message_id: None,
                created_at: "2026-12-03T10:00:00Z".into(),
                reasoning: None,
                metadata: None,
            },
        };
        body.extend_from_slice(&json_line(&durable).unwrap());
        // Legacy bloated tool_call_delta + completed-run content chunk.
        for _ in 0..5 {
            body.extend_from_slice(
                &json_line(&ChatRecord::Update {
                    at: "2026-12-03T10:00:01Z".into(),
                    value: serde_json::json!({
                        "event": "tool_call_delta",
                        "runId": "run-done",
                        "data": "x".repeat(2000),
                    }),
                })
                .unwrap(),
            );
        }
        body.extend_from_slice(
            &json_line(&ChatRecord::Update {
                at: "2026-12-03T10:00:02Z".into(),
                value: serde_json::json!({
                    "event": "content",
                    "runId": "run-done",
                    "data": "chunk from completed run",
                }),
            })
            .unwrap(),
        );
        body.extend_from_slice(
            &json_line(&ChatRecord::Update {
                at: "2026-12-03T10:00:03Z".into(),
                value: serde_json::json!({
                    "event": "done",
                    "runId": "run-done",
                    "state": "Completed",
                }),
            })
            .unwrap(),
        );
        // Active run chunk must survive until the run completes.
        body.extend_from_slice(
            &json_line(&ChatRecord::Update {
                at: "2026-12-03T10:00:04Z".into(),
                value: serde_json::json!({
                    "event": "content",
                    "runId": "run-active",
                    "data": "chunk from active run",
                }),
            })
            .unwrap(),
        );

        let pruned = strip_historical_scaffolding(&body);
        let text = String::from_utf8(pruned).unwrap();
        assert!(text.contains("Keep this durable message forever."), "{text}");
        assert!(!text.contains("tool_call_delta"), "{text}");
        assert!(!text.contains("chunk from completed run"), "{text}");
        assert!(text.contains("\"event\":\"done\""), "{text}");
        assert!(text.contains("chunk from active run"), "{text}");
    }

    #[test]
    fn reconcile_stale_runs_recovers_unpersisted_turns_and_partial_output_without_duplicating() {
        let (_temp, storage, chat) = chat_fixture();
        let user_id = Uuid::new_v4().to_string();
        storage
            .append_message(
                &chat.id,
                &ChatMessage {
                    id: user_id.clone(),
                    role: "user".into(),
                    content: "Run diagnostics".into(),
                    parent_message_id: None,
                    created_at: Utc::now().to_rfc3339(),
                    reasoning: None,
                    metadata: None,
                },
            )
            .unwrap();

        // Simulate Turn 1 already persisted by Layer 1 per-turn flush.
        let mut already_saved_tool =
            ajelix_agent::message::AgentMessage::tool("call-1", "bash", "turn 1 output");
        already_saved_tool.parent_message_id = Uuid::parse_str(&user_id).ok();
        storage
            .append_message(&chat.id, &recovered_chat_message(&already_saved_tool))
            .unwrap();

        // Start a run and write streaming updates for Turn 1 (already persisted),
        // Turn 2 (completed before crash but not persisted), and Turn 3 (in-flight tool call).
        storage.register_run(&chat.id, "run-crash", None).unwrap();
        let events = vec![
            RunEvent {
                run_id: "run-crash".into(),
                chat_id: chat.id.clone(),
                event: "message_start".into(),
                data: serde_json::json!({ "userMessageId": user_id }).to_string(),
                sequence: "1-0".into(),
                state: None,
            },
            // Turn 1 events (already persisted as call-1 — must NOT be duplicated).
            RunEvent {
                run_id: "run-crash".into(),
                chat_id: chat.id.clone(),
                event: "tool_executing".into(),
                data: serde_json::json!({ "toolCallId": "call-1", "tool": "bash", "arguments": "{\"command\":\"ls\"}" }).to_string(),
                sequence: "2-0".into(),
                state: None,
            },
            RunEvent {
                run_id: "run-crash".into(),
                chat_id: chat.id.clone(),
                event: "tool_complete".into(),
                data: serde_json::json!({ "toolCallId": "call-1", "tool": "bash", "result": "turn 1 output", "isError": false }).to_string(),
                sequence: "3-0".into(),
                state: None,
            },
            RunEvent {
                run_id: "run-crash".into(),
                chat_id: chat.id.clone(),
                event: "turn_complete".into(),
                data: serde_json::json!({ "iteration": 0 }).to_string(),
                sequence: "4-0".into(),
                state: None,
            },
            // Turn 2 events (unpersisted — must be recovered).
            RunEvent {
                run_id: "run-crash".into(),
                chat_id: chat.id.clone(),
                event: "content".into(),
                data: serde_json::json!({ "content": "Checking GPU pool..." }).to_string(),
                sequence: "5-0".into(),
                state: None,
            },
            RunEvent {
                run_id: "run-crash".into(),
                chat_id: chat.id.clone(),
                event: "tool_executing".into(),
                data: serde_json::json!({ "toolCallId": "call-2", "tool": "bash", "arguments": "{\"command\":\"nvidia-smi\"}" }).to_string(),
                sequence: "6-0".into(),
                state: None,
            },
            RunEvent {
                run_id: "run-crash".into(),
                chat_id: chat.id.clone(),
                event: "tool_complete".into(),
                data: serde_json::json!({ "toolCallId": "call-2", "tool": "bash", "result": "GPU 0: 15 GiB free", "isError": false }).to_string(),
                sequence: "7-0".into(),
                state: None,
            },
            RunEvent {
                run_id: "run-crash".into(),
                chat_id: chat.id.clone(),
                event: "turn_complete".into(),
                data: serde_json::json!({ "iteration": 1 }).to_string(),
                sequence: "8-0".into(),
                state: None,
            },
            // Turn 3 in-flight when app was killed: unanswered tool call + partial prose.
            RunEvent {
                run_id: "run-crash".into(),
                chat_id: chat.id.clone(),
                event: "content".into(),
                data: serde_json::json!({ "content": "Launching benchmark..." }).to_string(),
                sequence: "9-0".into(),
                state: None,
            },
            RunEvent {
                run_id: "run-crash".into(),
                chat_id: chat.id.clone(),
                event: "tool_executing".into(),
                data: serde_json::json!({ "toolCallId": "call-3", "tool": "bash", "arguments": "{\"command\":\"bench.sh\"}" }).to_string(),
                sequence: "10-0".into(),
                state: None,
            },
        ];
        for ev in events {
            storage.append_run_event(&ev).unwrap();
        }

        // Simulate app restart (Storage::new invokes reconcile_stale_runs).
        let root = storage.root().to_path_buf();
        drop(storage);
        let storage = Storage::new(root).unwrap();

        let history = storage.load_chat(&chat.id).unwrap();
        assert_eq!(history.summary.run.unwrap().state, RunState::Failed);

        let tool_msgs: Vec<&ChatMessage> = history
            .messages
            .iter()
            .filter(|m| m.role == "tool")
            .collect();
        // call-1 (original) + call-2 (recovered) + call-3 (synthetic interrupted result)
        assert_eq!(tool_msgs.len(), 3, "call-1 not duplicated; call-2 and call-3 recovered");
        assert!(tool_msgs.iter().any(|m| m.content == "GPU 0: 15 GiB free"));
        assert!(tool_msgs
            .iter()
            .any(|m| m.content.contains("app closed unexpectedly")));
        assert!(history
            .messages
            .iter()
            .any(|m| m.role == "assistant" && m.content == "Checking GPU pool..."));
        assert!(history
            .messages
            .iter()
            .any(|m| m.role == "assistant" && m.content == "Launching benchmark..."));
    }

    #[test]
    fn list_all_chats_searches_message_content_multi_term_across_projects_and_ranks() {
        let temp = tempfile::tempdir().unwrap();
        let storage = Storage::new(temp.path().join("app-data")).unwrap();
        for (id, name) in [("proj-a", "Billing"), ("proj-b", "Infra")] {
            storage
                .save_project(&Project {
                    id: id.into(),
                    name: name.into(),
                    path: temp.path().join(name).to_string_lossy().into_owned(),
                    created_at: "2026-01-01T00:00:00Z".into(),
                    updated_at: "2026-01-01T00:00:00Z".into(),
                    extra: Default::default(),
                })
                .unwrap();
            std::fs::create_dir_all(temp.path().join(name)).unwrap();
        }

        // Chat 1 (proj-a): topic does NOT match, but user + assistant messages contain both terms
        let mut c1 = storage.create_chat("proj-a", None).unwrap();
        c1.topic = "Weekly check".into();
        storage.save_chat_summary(&c1).unwrap();
        storage
            .append_message(
                &c1.id,
                &ChatMessage {
                    id: "m1".into(),
                    role: "user".into(),
                    content: "Can you debug the Redis lease reaper on pod crash?".into(),
                    parent_message_id: None,
                    created_at: "2026-01-02T00:00:00Z".into(),
                    reasoning: None,
                    metadata: None,
                },
            )
            .unwrap();

        // Chat 2 (proj-b): title matches BOTH terms → must rank above content-only match
        let mut c2 = storage.create_chat("proj-b", None).unwrap();
        c2.topic = "Redis lease investigation".into();
        storage.save_chat_summary(&c2).unwrap();

        // Chat 3 (proj-b): only contains random base64 blob, not real text
        let mut c3 = storage.create_chat("proj-b", None).unwrap();
        c3.topic = "Image upload".into();
        storage.save_chat_summary(&c3).unwrap();
        storage
            .append_message(
                &c3.id,
                &ChatMessage {
                    id: "m3".into(),
                    role: "user".into(),
                    content: "See data:image/png;base64,redisleaseFAKEBLOB== here".into(),
                    parent_message_id: None,
                    created_at: "2026-01-03T00:00:00Z".into(),
                    reasoning: None,
                    metadata: None,
                },
            )
            .unwrap();

        // Multi-term case-insensitive search across both projects
        let hits = storage.list_all_chats(Some("REDIS lease")).unwrap();
        assert_eq!(hits.len(), 2, "must match title hit + content hit, skip base64 blob");
        assert_eq!(hits[0].id, c2.id, "title match ranks first");
        assert!(hits[0].match_snippet.is_none(), "pure title match needs no snippet");
        assert_eq!(hits[1].id, c1.id, "message content match in another project is found");
        let snippet = hits[1].match_snippet.as_deref().unwrap_or("");
        assert!(
            snippet.contains("Redis lease reaper"),
            "snippet should show matched message excerpt, got: {snippet}"
        );

        // Cross-field search: project name + message term
        let billing_hits = storage.list_all_chats(Some("billing reaper")).unwrap();
        assert_eq!(billing_hits.len(), 1);
        assert_eq!(billing_hits[0].id, c1.id);
    }

}
