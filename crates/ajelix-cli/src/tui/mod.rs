mod render;
mod unix_input;

use std::io::{self, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use ajelix_desktop_lib::auth::{Account, ModelSummary};
use ajelix_desktop_lib::engine_host::{
    CompactChatOutcome, EngineStreamEvent, SendMessageRequest, ToolResultRequest,
};
use ajelix_desktop_lib::error::Result;
use ajelix_desktop_lib::hooks::{
    is_workspace_hooks_trusted, set_workspace_hooks_trusted, HookRule, HooksConfig,
};
use ajelix_desktop_lib::models::{
    AgentDefinition, ChatMessage, ChatSummary, McpManifest, McpTransport, Playbook,
    PlaybookRunRecord, PlaybookSchedule, Project, RunState, SecretRef, Skill, TodoItem,
};
use ajelix_desktop_lib::plugins::{CatalogPlugin, InstalledPlugin};
use ajelix_desktop_lib::provider_config::{ProviderView, UpsertProviderRequest};
use ajelix_desktop_lib::secrets::{KeyringSecrets, SecretStore};
use crossterm::cursor::SetCursorStyle;
#[cfg(unix)]
use crossterm::event::{DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste};
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEventKind,
};
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, BeginSynchronizedUpdate, EndSynchronizedUpdate,
    EnterAlternateScreen, LeaveAlternateScreen,
};
use crossterm::{execute, queue};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::features::{
    build_attachment_for_path, capture_clipboard_image, ensure_git_worktree,
    extract_prompt_attachments, list_git_worktrees, load_custom_commands, remove_git_worktree,
    CustomSlashCommand, PendingAttachment, WorktreeEntry,
};
use crate::runtime::{detect_git_branch, list_workspace_files, CliRuntime};

pub struct TuiOptions {
    pub cwd: PathBuf,
    pub model: Option<String>,
    pub agent: Option<String>,
    pub mode: String,
    pub chat_id: Option<String>,
    pub open_resume_picker: bool,
}

#[derive(Debug, Clone)]
pub enum TranscriptItem {
    User {
        text: String,
    },
    Assistant {
        reasoning: String,
        content: String,
    },
    Tool {
        call_id: String,
        name: String,
        summary: String,
        output: String,
        added: Option<u64>,
        removed: Option<u64>,
        started_at: Instant,
        duration_ms: Option<u64>,
        running: bool,
        is_error: bool,
    },
    Receipt {
        elapsed_secs: f32,
        tool_count: usize,
        added: u64,
        removed: u64,
    },
    Checkpoint {
        label: String,
        summary: String,
    },
    System {
        text: String,
        is_error: bool,
    },
}

#[derive(Debug, Clone)]
pub struct PendingApproval {
    pub request_id: String,
    pub tool: String,
    pub prompt: String,
}

#[derive(Debug, Clone)]
pub struct QuestionOption {
    pub label: String,
    pub description: String,
}

#[derive(Debug, Clone)]
pub struct QuestionItem {
    pub header: String,
    pub prompt: String,
    pub options: Vec<QuestionOption>,
    pub multiple: bool,
}

#[derive(Debug, Clone)]
pub struct PendingQuestion {
    pub request_id: String,
    pub items: Vec<QuestionItem>,
    pub current_idx: usize,
    pub cursor_opt: usize, // 0..options.len() = predefined options, options.len() = custom "Other…"
    pub selections: Vec<Vec<String>>,
    pub custom_text: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Overlay {
    None,
    SlashCommands { selected: usize },
    FilePicker { at_char_idx: usize, selected: usize },
    ModelPicker { selected: usize },
    AgentPicker { selected: usize },
    AgentEdit {
        editing_id: Option<String>,
        field: usize, // 0=name, 1=desc, 2=model, 3=prompt_mode, 4=temperature, 5=top_p, 6=instructions
        name: String,
        description: String,
        model_idx: usize, // 0 = Workspace default, 1.. = app.models[idx - 1]
        custom_prompt: bool,
        temperature: String,
        top_p: String,
        instructions: String,
    },
    Settings {
        field: usize, // 0=default_model, 1=reasoning_effort, 2=mode, 3=auto_compact, 4=git_co_author, 5=expand_tools, 6=expand_reasoning
        model_idx: usize,
        effort_idx: usize,
        is_plan: bool,
        auto_compact_pct: usize,
        git_co_author: bool,
        expand_tools: bool,
        expand_reasoning: bool,
    },
    ResumePicker {
        selected: usize,
        query: String,
        all_projects: bool,
    },
    RenameChat {
        chat_id: String,
        title: String,
        return_to_resume: Option<(usize, String, bool)>,
    },
    ProviderManager { selected: usize },
    ProviderAdd {
        preset_idx: usize,
        field: usize, // 0=preset, 1=name, 2=url, 3=api_key
        name: String,
        url: String,
        api_key: String,
    },
    PlaybooksPicker { selected: usize },
    PlaybookCreate {
        field: usize, // 0=name, 1=description, 2=prompt
        name: String,
        description: String,
        content: String,
    },
    PlaybookSchedule {
        playbook_id: String,
        playbook_name: String,
        preset_idx: usize,
        field: usize, // 0=preset, 1=cron, 2=mode, 3=script, 4=enabled
        cron: String,
        mode_idx: usize, // 0=AI Agent, 1=Hybrid (Script -> AI), 2=Script only
        script: String,
        enabled: bool,
    },
    PlaybookRuns {
        playbook_id: String,
        playbook_name: String,
        selected: usize,
    },
    SkillsPicker { selected: usize },
    SkillCreate {
        field: usize, // 0=name, 1=description, 2=instructions
        name: String,
        description: String,
        content: String,
    },
    SkillImportGitHub {
        field: usize, // 0=url, 1=name (optional)
        url: String,
        name: String,
    },
    McpManager { selected: usize },
    McpAdd {
        is_http: bool,
        field: usize, // 0=transport, 1=name, 2=url/command, 3=auth_token (optional)
        name: String,
        target: String,
        auth_token: String,
    },
    PluginsManager { selected: usize },
    PluginCatalog { selected: usize },
    HooksManager { selected: usize },
    HookAdd {
        event_idx: usize, // 0=PreToolUse, 1=PostToolUse, 2=Stop
        field: usize,     // 0=event, 1=matcher, 2=command
        matcher: String,
        command: String,
    },
    WorktreeManager { selected: usize },
    WorktreeCreate { name: String },
    DeviceLogin {
        verification_uri: String,
        user_code: String,
    },
}

pub const HOOK_EVENTS: &[&str] = &[
    "After edits",
    "Before action",
    "Before finish",
];

pub const SCHEDULE_PRESETS: &[(&str, &str)] = &[
    ("Every 5 min", "*/5 * * * *"),
    ("Every 15 min", "*/15 * * * *"),
    ("Hourly", "0 * * * *"),
    ("Every 6 hours", "0 */6 * * *"),
    ("Daily 09:00", "0 9 * * *"),
    ("Weekdays 09:00", "0 9 * * 1-5"),
    ("Weekly Mon 09:00", "0 9 * * 1"),
    ("Custom", ""),
];

pub const SCHEDULE_MODES: &[&str] = &[
    "AI",
    "Script then AI",
    "Script",
];

pub const PROVIDER_PRESETS: &[(&str, &str, &str)] = &[
    ("ollama", "Ollama", "http://localhost:11434/v1"),
    ("lmstudio", "LM Studio", "http://localhost:1234/v1"),
    ("vllm", "vLLM", "http://localhost:8000/v1"),
    ("llamacpp", "llama.cpp", "http://localhost:8080/v1"),
    ("custom", "Custom", "https://"),
];

pub const REASONING_EFFORTS: &[(&str, Option<&str>)] = &[
    ("Auto", None),
    ("Off", Some("off")),
    ("Low", Some("low")),
    ("Medium", Some("medium")),
    ("High", Some("high")),
    ("Max", Some("max")),
];

pub const SLASH_COMMANDS: &[(&str, &str)] = &[
    ("/model", "Switch model"),
    ("/agent", "Manage agents"),
    ("/settings", "Preferences"),
    ("/providers", "Local & custom models"),
    ("/playbooks", "Scheduled tasks"),
    ("/skills", "Reusable skills"),
    ("/mcp", "Connected tools"),
    ("/plugins", "Plugins"),
    ("/hooks", "Automated checks"),
    ("/worktree", "Parallel branches"),
    ("/attach", "Attach file or image"),
    ("/editor", "Open in editor"),
    ("/commit", "Commit changes"),
    ("/review", "Review changes"),
    ("/fork", "Branch conversation"),
    ("/search", "Search conversations"),
    ("/diff", "View changes"),
    ("/undo", "Undo last edit"),
    ("/copy", "Copy reply"),
    ("/init", "Project instructions"),
    ("/update", "Update CLI"),
    ("/mode", "Code / Plan"),
    ("/compact", "Summarize context"),
    ("/rename", "Rename conversation"),
    ("/new", "New conversation"),
    ("/resume", "Recent conversations"),
    ("/tools", "Toggle tool output"),
    ("/thinking", "Toggle thinking"),
    ("/login", "Sign in"),
    ("/logout", "Sign out"),
    ("/clear", "Clear screen"),
    ("/help", "Shortcuts"),
    ("/quit", "Quit"),
];

#[derive(Clone, Debug)]
pub struct RetryStatus {
    pub attempt: u32,
    pub max_attempts: u32,
    pub delay_ms: u64,
    pub reason: String,
    pub started_at: Instant,
}

pub struct App {
    pub project: Project,
    pub git_branch: Option<String>,
    pub chat: ChatSummary,
    pub models: Vec<ModelSummary>,
    pub agents: Vec<AgentDefinition>,
    pub providers: Vec<ProviderView>,
    pub playbooks: Vec<Playbook>,
    pub playbook_runs: Vec<PlaybookRunRecord>,
    pub skills: Vec<Skill>,
    pub mcp_servers: Vec<McpManifest>,
    pub discovered_mcps: Vec<ajelix_desktop_lib::mcp_discovery::DiscoveredMcpServer>,
    pub plugins: Vec<InstalledPlugin>,
    pub plugin_catalog: Vec<CatalogPlugin>,
    pub hooks_config: HooksConfig,
    pub hooks_trusted: bool,
    pub worktrees: Vec<WorktreeEntry>,
    pub custom_commands: Vec<CustomSlashCommand>,
    pub pending_attachments: Vec<PendingAttachment>,
    pub todos: Vec<TodoItem>,
    pub daemon_service_active: bool,
    pub recent_chats: Vec<ChatSummary>,
    pub project_names: std::collections::HashMap<String, String>,
    pub workspace_files: Vec<String>,
    pub workspace_default_model: Option<String>,
    pub chat_model_override: Option<String>,
    pub active_model: Option<String>,
    pub active_agent_id: Option<String>,
    pub active_agent_name: String,
    pub reasoning_effort: Option<String>,
    pub mode: String, // "code" | "plan"
    pub billing_badge: String,
    pub account_label: String,
    pub signed_in: bool,

    pub context_tokens: u64,
    pub context_window: usize,
    pub update_available: Option<String>,

    pub items: Vec<TranscriptItem>,
    pub pending_content: String,
    pub input: String,
    pub cursor: usize, // char index in `input`
    pub history: Vec<String>,
    pub history_idx: Option<usize>,

    pub is_running: bool,
    pub run_started_at: Option<Instant>,
    pub retry_status: Option<RetryStatus>,
    pub is_compacting: bool,
    pub compact_started_at: Option<Instant>,
    pub compact_before_tokens: u64,
    pub compact_tx:
        Option<mpsc::UnboundedSender<std::result::Result<CompactChatOutcome, String>>>,
    pub topic_tx: Option<mpsc::UnboundedSender<ChatSummary>>,
    pub turn_tool_count: usize,
    pub turn_added: u64,
    pub turn_removed: u64,
    pub spinner_tick: usize,
    pub shader_phase: f32,
    pub expand_tools: bool,
    pub expand_reasoning: bool,
    pub scroll_from_bottom: u16,
    pub last_max_scroll: std::cell::Cell<u16>,
    pub transcript_rev: u64,
    pub transcript_cache: std::cell::RefCell<render::TranscriptCache>,
    pub status_notice: Option<String>,
    pub status_notice_at: Option<Instant>,
    pub pending_approval: Option<PendingApproval>,
    pub pending_question: Option<PendingQuestion>,
    pub overlay: Overlay,
    pub open_external_editor: bool,
    pub should_quit: bool,
}

impl App {
    pub fn filtered_slash_commands(&self) -> Vec<(String, String)> {
        let q = self.input.trim().to_ascii_lowercase();
        let mut out: Vec<(String, String)> = SLASH_COMMANDS
            .iter()
            .filter(|(cmd, _)| q.is_empty() || cmd.starts_with(&q))
            .map(|(c, d)| ((*c).to_string(), (*d).to_string()))
            .collect();
        for custom in &self.custom_commands {
            if (q.is_empty() || custom.trigger.starts_with(&q))
                && !out.iter().any(|(c, _)| c == &custom.trigger)
            {
                out.push((custom.trigger.clone(), custom.description.clone()));
            }
        }
        out
    }

    pub fn flattened_hooks(&self) -> Vec<(&'static str, usize, HookRule)> {
        let mut out = Vec::new();
        for (i, r) in self.hooks_config.pre_tool_use.iter().cloned().enumerate() {
            out.push(("PreToolUse", i, r));
        }
        for (i, r) in self.hooks_config.post_tool_use.iter().cloned().enumerate() {
            out.push(("PostToolUse", i, r));
        }
        for (i, r) in self.hooks_config.stop.iter().cloned().enumerate() {
            out.push(("Stop", i, r));
        }
        out
    }

    pub fn ensure_chat_persisted(&mut self, rt: &CliRuntime) -> Result<()> {
        if !self.chat.id.is_empty() {
            return Ok(());
        }
        let custom_topic = (!is_default_chat_topic(&self.chat.topic))
            .then(|| self.chat.topic.clone());
        let mut created = rt
            .storage
            .create_chat(&self.project.id, self.active_agent_id.clone())?;
        if let Some(topic) = custom_topic {
            created.topic = topic;
            let _ = rt.storage.save_chat_summary(&created);
        }
        self.chat = created;
        Ok(())
    }

    pub fn switch_workspace(&mut self, rt: &CliRuntime, new_cwd: &std::path::Path) -> Result<()> {
        let project = rt.ensure_project(new_cwd)?;
        let new_chat = draft_chat_summary(&project.id, self.active_agent_id.clone());
        self.git_branch = detect_git_branch(new_cwd);
        self.workspace_files = list_workspace_files(new_cwd, 2000);
        self.custom_commands = load_custom_commands(new_cwd, rt.storage.root());
        self.hooks_config = HooksConfig::load_untrusted(new_cwd);
        self.hooks_trusted = is_workspace_hooks_trusted(Some(rt.storage.root()), new_cwd);
        self.worktrees = list_git_worktrees(new_cwd);
        self.recent_chats = rt.recent_chats(&project.id);
        self.project = project;
        self.chat = new_chat;
        self.chat_model_override = None;
        self.active_model = self.resolve_model_for_agent(self.active_agent_id.as_deref());
        self.refresh_context_window();
        self.items.clear();
        self.pending_content.clear();
        self.todos.clear();
        self.context_tokens = 0;
        self.scroll_from_bottom = 0;
        self.transcript_rev = self.transcript_rev.wrapping_add(1);
        Ok(())
    }

    pub fn filtered_workspace_files(&self, at_char_idx: usize) -> Vec<String> {
        let start_b = char_to_byte_idx(&self.input, at_char_idx + 1);
        let end_b = char_to_byte_idx(&self.input, self.cursor);
        let query = if start_b <= end_b && end_b <= self.input.len() {
            self.input[start_b..end_b].to_ascii_lowercase()
        } else {
            String::new()
        };
        self.workspace_files
            .iter()
            .filter(|p| query.is_empty() || fuzzy_match(&p.to_ascii_lowercase(), &query))
            .take(12)
            .cloned()
            .collect()
    }

    pub fn active_model_label(&self) -> String {
        if let Some(id) = &self.active_model {
            if let Some(m) = self.models.iter().find(|m| m.id == *id) {
                return m.name.clone().unwrap_or_else(|| m.id.clone());
            }
            return id.clone();
        }
        self.models
            .first()
            .map(|m| m.name.clone().unwrap_or_else(|| m.id.clone()))
            .unwrap_or_else(|| "default".to_string())
    }

    pub fn model_label_for(&self, id: &str) -> String {
        self.models
            .iter()
            .find(|m| m.id == id)
            .and_then(|m| m.name.clone())
            .unwrap_or_else(|| id.to_string())
    }

    pub fn resolve_model_for_agent(&self, agent_id: Option<&str>) -> Option<String> {
        if let Some(aid) = agent_id {
            if let Some(m) = self
                .agents
                .iter()
                .find(|a| a.id == aid)
                .and_then(|a| a.model.as_deref())
                .map(str::trim)
                .filter(|m| !m.is_empty())
            {
                return Some(m.to_string());
            }
        }
        self.workspace_default_model
            .clone()
            .or_else(|| self.models.first().map(|m| m.id.clone()))
    }

    pub fn activate_agent(&mut self, rt: &CliRuntime, agent_id: Option<String>) {
        let (resolved_id, resolved_name) = match agent_id {
            Some(id) => match self.agents.iter().find(|a| a.id == id) {
                Some(found) => (Some(found.id.clone()), found.name.clone()),
                None => (None, "General".to_string()),
            },
            None => (None, "General".to_string()),
        };
        self.active_agent_id = resolved_id.clone();
        self.active_agent_name = resolved_name;
        self.chat_model_override = None;
        self.active_model = self.resolve_model_for_agent(self.active_agent_id.as_deref());
        self.refresh_context_window();

        if !self.chat.id.is_empty() && self.chat.agent_id != resolved_id {
            self.chat.agent_id = resolved_id.clone();
            let _ = rt.storage.save_chat_summary(&self.chat);
        }
        if let Ok(mut settings) = rt.storage.load_settings() {
            if settings.default_agent_id != resolved_id {
                settings.default_agent_id = resolved_id;
                let _ = rt.storage.save_settings(&settings);
            }
        }
    }

    pub fn active_model_index(&self) -> usize {
        self.active_model
            .as_deref()
            .and_then(|id| self.models.iter().position(|m| m.id == id))
            .unwrap_or(0)
    }

    pub fn active_agent_picker_index(&self) -> usize {
        self.active_agent_id
            .as_deref()
            .and_then(|id| self.agents.iter().position(|a| a.id == id))
            .map(|i| i + 2)
            .unwrap_or(1)
    }

    pub fn refresh_context_window(&mut self) {
        if let Some(id) = &self.active_model {
            if let Some(cw) = self
                .models
                .iter()
                .find(|m| m.id == *id)
                .and_then(|m| m.context_window)
            {
                if cw > 0 {
                    self.context_window = cw;
                    return;
                }
            }
        }
        self.context_window =
            ajelix_agent::defaults::model_context_windows::resolve(self.active_model.as_deref());
    }

    pub fn context_pct(&self) -> Option<u8> {
        if self.context_tokens == 0 || self.context_window == 0 {
            return None;
        }
        let pct = ((self.context_tokens as f64 / self.context_window as f64) * 100.0).round();
        Some(pct.clamp(1.0, 100.0) as u8)
    }

    pub fn set_notice(&mut self, msg: impl Into<String>) {
        self.status_notice = Some(msg.into());
        self.status_notice_at = Some(Instant::now());
    }

    fn drain_smooth_stream(&mut self, flush_all: bool) -> bool {
        if self.pending_content.is_empty() {
            return false;
        }
        let chunk = if flush_all {
            std::mem::take(&mut self.pending_content)
        } else {
            let total_chars = self.pending_content.chars().count();
            let take_chars = if total_chars <= 24 {
                4
            } else if total_chars <= 120 {
                (total_chars / 6).max(6)
            } else {
                total_chars / 3
            }
            .min(total_chars);
            let split_byte = char_to_byte_idx(&self.pending_content, take_chars);
            let rest = self.pending_content.split_off(split_byte);
            std::mem::replace(&mut self.pending_content, rest)
        };

        if let Some(TranscriptItem::Assistant { content, .. }) = self.items.last_mut() {
            content.push_str(&chunk);
        } else {
            self.items.push(TranscriptItem::Assistant {
                reasoning: String::new(),
                content: chunk,
            });
        }
        true
    }

    fn insert_char(&mut self, c: char) {
        let byte_idx = char_to_byte_idx(&self.input, self.cursor);
        self.input.insert(byte_idx, c);
        self.cursor += 1;
        self.sync_inline_overlays();
    }

    fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let end = char_to_byte_idx(&self.input, self.cursor);
        let start = char_to_byte_idx(&self.input, self.cursor - 1);
        self.input.replace_range(start..end, "");
        self.cursor -= 1;
        self.sync_inline_overlays();
    }

    fn delete_char(&mut self) {
        let len = self.input.chars().count();
        if self.cursor >= len {
            return;
        }
        let start = char_to_byte_idx(&self.input, self.cursor);
        let end = char_to_byte_idx(&self.input, self.cursor + 1);
        self.input.replace_range(start..end, "");
        self.sync_inline_overlays();
    }

    fn char_before_cursor(&self) -> Option<char> {
        if self.cursor == 0 {
            return None;
        }
        self.input.chars().nth(self.cursor - 1)
    }

    fn move_cursor_up_line(&mut self) -> bool {
        let lines = line_char_spans(&self.input);
        let Some((row, col)) = find_cursor_row_col(&lines, self.cursor) else {
            return false;
        };
        if row == 0 {
            return false;
        }
        let (prev_start, prev_len) = lines[row - 1];
        self.cursor = prev_start + col.min(prev_len);
        self.sync_inline_overlays();
        true
    }

    fn move_cursor_down_line(&mut self) -> bool {
        let lines = line_char_spans(&self.input);
        let Some((row, col)) = find_cursor_row_col(&lines, self.cursor) else {
            return false;
        };
        if row + 1 >= lines.len() {
            return false;
        }
        let (next_start, next_len) = lines[row + 1];
        self.cursor = next_start + col.min(next_len);
        self.sync_inline_overlays();
        true
    }

    fn sync_inline_overlays(&mut self) {
        // 1. Slash command palette when composer starts with `/`
        if self.input.starts_with('/') && !self.input.contains('\n') && !self.input.contains(' ') {
            let count = self.filtered_slash_commands().len();
            if !matches!(self.overlay, Overlay::SlashCommands { .. }) {
                self.overlay = Overlay::SlashCommands { selected: 0 };
            } else if let Overlay::SlashCommands { selected } = &mut self.overlay {
                if count == 0 {
                    *selected = 0;
                } else if *selected >= count {
                    *selected = count - 1;
                }
            }
            return;
        } else if matches!(self.overlay, Overlay::SlashCommands { .. }) {
            self.overlay = Overlay::None;
        }

        // 2. `@file` fuzzy picker when typing `@...` token at cursor
        if let Some(at_idx) = find_active_at_token(&self.input, self.cursor) {
            let count = self.filtered_workspace_files(at_idx).len();
            if let Overlay::FilePicker {
                at_char_idx,
                selected,
            } = &mut self.overlay
            {
                *at_char_idx = at_idx;
                if count == 0 {
                    *selected = 0;
                } else if *selected >= count {
                    *selected = count - 1;
                }
            } else {
                self.overlay = Overlay::FilePicker {
                    at_char_idx: at_idx,
                    selected: 0,
                };
            }
        } else if matches!(self.overlay, Overlay::FilePicker { .. }) {
            self.overlay = Overlay::None;
        }
    }

    fn load_chat_history(&mut self, rt: &CliRuntime, chat_id: &str) {
        self.items.clear();
        self.pending_content.clear();
        self.retry_status = None;
        self.context_tokens = 0;
        self.transcript_rev = self.transcript_rev.wrapping_add(1);
        let tasks_path = rt
            .storage
            .root()
            .join("tasks")
            .join(format!("{chat_id}.json"));
        self.todos = std::fs::read_to_string(tasks_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Vec<TodoItem>>(&raw).ok())
            .unwrap_or_default();
        if let Ok((summary, mut messages)) = rt.storage.load_chat_messages(chat_id) {
            messages.retain(|m| m.role != ajelix_agent::message::COMPACTION_WATERMARK_ROLE);
            self.chat = summary;
            if let Some(aid) = self.chat.agent_id.clone() {
                if let Some(found) = self.agents.iter().find(|a| a.id == aid) {
                    self.active_agent_id = Some(found.id.clone());
                    self.active_agent_name = found.name.clone();
                } else {
                    self.active_agent_id = None;
                    self.active_agent_name = "General".to_string();
                }
            }
            self.chat_model_override = None;
            self.active_model = self.resolve_model_for_agent(self.active_agent_id.as_deref());
            self.refresh_context_window();
            let ws_root = self.project.path.clone();
            let mut last_checkpoint_idx: Option<usize> = None;
            let mut msg_char_counts: Vec<usize> = Vec::with_capacity(messages.len());
            let mut tool_idx_by_call_id: std::collections::HashMap<String, usize> =
                std::collections::HashMap::new();

            for (idx, msg) in messages.into_iter().enumerate() {
                let meta = msg.metadata.as_ref();
                let tool_calls_val = meta
                    .and_then(|m| m.get("ToolCalls"))
                    .and_then(Value::as_array);
                let tool_calls_chars: usize = tool_calls_val
                    .map(|arr| {
                        arr.iter()
                            .map(|c| {
                                let f = c.get("function");
                                f.and_then(|f| f.get("name"))
                                    .and_then(Value::as_str)
                                    .map_or(0, str::len)
                                    + f.and_then(|f| f.get("arguments"))
                                        .and_then(Value::as_str)
                                        .map_or(0, str::len)
                            })
                            .sum()
                    })
                    .unwrap_or(0);
                let char_len = msg.content.len()
                    + msg.reasoning.as_deref().map_or(0, str::len)
                    + tool_calls_chars;
                msg_char_counts.push(char_len);

                let is_checkpoint = meta
                    .and_then(|m| m.get("IsCheckpoint"))
                    .and_then(Value::as_bool)
                    == Some(true)
                    || msg.content.trim_start().starts_with("[CONVERSATION SUMMARY]")
                    || msg.content.contains("===ARCHIVED_OBSERVATIONS===");
                if is_checkpoint {
                    last_checkpoint_idx = Some(idx);
                    let (archived_count, summary) = parse_checkpoint_display(&msg.content);
                    let label = if archived_count > 0 {
                        let noun = if archived_count == 1 { "step" } else { "steps" };
                        format!("Context compacted · {archived_count} {noun} archived")
                    } else {
                        "Context compacted".to_string()
                    };
                    self.items.push(TranscriptItem::Checkpoint { label, summary });
                    continue;
                }

                if msg.role == "user" {
                    let is_job_notice = meta
                        .and_then(|m| m.get("ToolName"))
                        .and_then(Value::as_str)
                        .is_some_and(|n| n == "JobNotice");
                    if is_job_notice
                        || msg.content.starts_with("[Subagent ")
                        || msg.content.starts_with("[Job ")
                        || msg.content.starts_with("[Background ")
                    {
                        if let Some(headline) = msg.content.lines().next() {
                            self.items.push(TranscriptItem::System {
                                text: headline
                                    .trim_start_matches('[')
                                    .trim_end_matches(']')
                                    .to_string(),
                                is_error: headline.contains("failed") || headline.contains("timed out"),
                            });
                        }
                    } else {
                        self.items.push(TranscriptItem::User { text: msg.content });
                    }
                } else if msg.role == "assistant" {
                    let reasoning = msg
                        .reasoning
                        .or_else(|| {
                            meta.and_then(|m| {
                                m.get("Reasoning")
                                    .or_else(|| m.get("ReasoningContent"))
                                    .and_then(Value::as_str)
                                    .map(str::to_string)
                            })
                        })
                        .unwrap_or_default();
                    let has_tool_calls = tool_calls_val.is_some_and(|a| !a.is_empty());
                    if !msg.content.trim().is_empty() || (!reasoning.is_empty() && !has_tool_calls) {
                        self.items.push(TranscriptItem::Assistant {
                            reasoning,
                            content: msg.content,
                        });
                    }
                    if let Some(calls) = tool_calls_val {
                        for call in calls {
                            let call_id = call
                                .get("id")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_string();
                            let func = call.get("function");
                            let name = func
                                .and_then(|f| f.get("name"))
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_string();
                            let args_str = func
                                .and_then(|f| f.get("arguments"))
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            let parsed_args = if args_str.is_empty() {
                                None
                            } else {
                                serde_json::from_str::<Value>(args_str).ok()
                            };
                            let summary =
                                summarize_tool_args(&name, parsed_args.as_ref(), &ws_root);
                            let item_idx = self.items.len();
                            if !call_id.is_empty() {
                                tool_idx_by_call_id.insert(call_id.clone(), item_idx);
                            }
                            self.items.push(TranscriptItem::Tool {
                                call_id,
                                name,
                                summary,
                                output: String::new(),
                                added: None,
                                removed: None,
                                started_at: Instant::now(),
                                duration_ms: None,
                                running: false,
                                is_error: false,
                            });
                        }
                    }
                } else if msg.role == "tool" {
                    let call_id = meta
                        .and_then(|m| m.get("ToolCallId"))
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let trimmed = msg.content.trim_start();
                    let is_err = trimmed.starts_with("Tool execution was interrupted")
                        || trimmed.starts_with("Subagent execution was interrupted")
                        || trimmed.starts_with("Blocked by PreToolUse hook:");
                    if !call_id.is_empty() {
                        if let Some(&item_idx) = tool_idx_by_call_id.get(call_id) {
                            if let Some(TranscriptItem::Tool {
                                output, is_error, ..
                            }) = self.items.get_mut(item_idx)
                            {
                                *output = msg.content;
                                *is_error = is_err;
                            }
                        }
                    }
                }
            }

            let start_idx = last_checkpoint_idx.unwrap_or(0);
            let active_chars: usize = msg_char_counts[start_idx..].iter().sum();
            if active_chars > 0 {
                // Include ~1,200 baseline system+schema tokens when active messages exist
                self.context_tokens = ((active_chars / 4) as u64).saturating_add(1_200);
            }
        }
        self.scroll_from_bottom = 0;
    }

    fn apply_stream_event(&mut self, rt: &CliRuntime, ev: EngineStreamEvent) {
        match ev {
            EngineStreamEvent::Event(run_ev) => {
                if !self.is_running {
                    // Woken asynchronously by a completed background subagent or job
                    self.is_running = true;
                    self.run_started_at = Some(Instant::now());
                    self.turn_tool_count = 0;
                    self.turn_added = 0;
                    self.turn_removed = 0;
                }
                let data: Value = serde_json::from_str(&run_ev.data).unwrap_or(Value::Null);
                match run_ev.event.as_str() {
                    "content" => {
                        self.retry_status = None;
                        if let Some(delta) = data.get("content").and_then(Value::as_str) {
                            self.pending_content.push_str(delta);
                        }
                    }
                    "reasoning" => {
                        self.retry_status = None;
                        if let Some(delta) = data.get("reasoning").and_then(Value::as_str) {
                            if let Some(TranscriptItem::Assistant { reasoning, .. }) =
                                self.items.last_mut()
                            {
                                reasoning.push_str(delta);
                            } else {
                                self.items.push(TranscriptItem::Assistant {
                                    reasoning: delta.to_string(),
                                    content: String::new(),
                                });
                            }
                        }
                    }
                    "tool_start" => {
                        self.retry_status = None;
                        self.drain_smooth_stream(true);
                        let call_id = data
                            .get("toolCallId")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let name = data
                            .get("tool")
                            .and_then(Value::as_str)
                            .unwrap_or("tool")
                            .to_string();
                        self.turn_tool_count += 1;
                        self.items.push(TranscriptItem::Tool {
                            call_id,
                            name,
                            summary: String::new(),
                            output: String::new(),
                            added: None,
                            removed: None,
                            started_at: Instant::now(),
                            duration_ms: None,
                            running: true,
                            is_error: false,
                        });
                    }
                    "tool_executing" => {
                        self.drain_smooth_stream(true);
                        let call_id = data
                            .get("toolCallId")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let name = data.get("tool").and_then(Value::as_str).unwrap_or("tool");
                        let summary =
                            summarize_tool_args(name, data.get("arguments"), &self.project.path);
                        if let Some(TranscriptItem::Tool {
                            summary: s,
                            running,
                            ..
                        }) = self.items.iter_mut().rev().find(|it| {
                            matches!(it, TranscriptItem::Tool { call_id: id, .. } if id == call_id)
                        }) {
                            *s = summary;
                            *running = true;
                        } else {
                            self.turn_tool_count += 1;
                            self.items.push(TranscriptItem::Tool {
                                call_id: call_id.to_string(),
                                name: name.to_string(),
                                summary,
                                output: String::new(),
                                added: None,
                                removed: None,
                                started_at: Instant::now(),
                                duration_ms: None,
                                running: true,
                                is_error: false,
                            });
                        }
                    }
                    "tool_complete" => {
                        let call_id = data
                            .get("toolCallId")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let is_err = data
                            .get("isError")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let result = data
                            .get("result")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let meta = data.get("metadata");
                        let added = meta
                            .and_then(|m| {
                                m.get("added")
                                    .or_else(|| m.get("addedLines"))
                                    .or_else(|| m.get("linesAdded"))
                                    .and_then(Value::as_u64)
                            });
                        let removed = meta
                            .and_then(|m| {
                                m.get("removed")
                                    .or_else(|| m.get("removedLines"))
                                    .or_else(|| m.get("linesRemoved"))
                                    .and_then(Value::as_u64)
                            });
                        if let Some(a) = added {
                            self.turn_added += a;
                        }
                        if let Some(r) = removed {
                            self.turn_removed += r;
                        }
                        if let Some(TranscriptItem::Tool {
                            output,
                            added: a,
                            removed: r,
                            started_at,
                            duration_ms,
                            running,
                            is_error,
                            ..
                        }) = self.items.iter_mut().rev().find(|it| {
                            matches!(it, TranscriptItem::Tool { call_id: id, .. } if id == call_id)
                        }) {
                            *output = result;
                            *a = added;
                            *r = removed;
                            *duration_ms = Some(started_at.elapsed().as_millis() as u64);
                            *running = false;
                            *is_error = is_err;
                        }
                    }
                    "turn_complete" => {
                        // Only `turn_complete` carries the single-iteration
                        // context window size; `loop_complete` reports the
                        // cumulative sum across all tool iterations.
                        if let Some(toks) = data
                            .pointer("/usage/promptTokens")
                            .or_else(|| data.get("iterationPromptTokens"))
                            .or_else(|| data.get("promptTokens"))
                            .and_then(Value::as_u64)
                        {
                            if toks > 0 {
                                self.context_tokens = toks;
                            }
                        }
                    }
                    "tool_request" => {
                        self.drain_smooth_stream(true);
                        if let Some(req_id) = data.get("requestId").and_then(Value::as_str) {
                            let tool = data
                                .get("tool")
                                .or_else(|| data.get("Tool"))
                                .and_then(Value::as_str)
                                .unwrap_or("tool")
                                .to_string();
                            if tool == "question" {
                                if let Some(q) = parse_question_request(req_id, &data) {
                                    self.pending_question = Some(q);
                                } else {
                                    let _ = rt.engine.submit_tool_result(ToolResultRequest {
                                        request_id: req_id.to_string(),
                                        result: None,
                                        error: Some("Empty question payload".to_string()),
                                    });
                                }
                                return;
                            }
                            if tool == "shell_approval" {
                                let prompt = data
                                    .pointer("/args/command")
                                    .or_else(|| data.pointer("/arguments/command"))
                                    .or_else(|| data.pointer("/Args/command"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("Run shell command")
                                    .to_string();
                                self.pending_approval = Some(PendingApproval {
                                    request_id: req_id.to_string(),
                                    tool,
                                    prompt,
                                });
                                return;
                            }
                            // Any unknown proxy tool must be rejected cleanly rather than
                            // falling into `pending_approval` and returning `approve_once`.
                            let _ = rt.engine.submit_tool_result(ToolResultRequest {
                                request_id: req_id.to_string(),
                                result: None,
                                error: Some(format!("Tool '{tool}' is not supported by this client")),
                            });
                        }
                    }
                    "error" => {
                        self.retry_status = None;
                        self.drain_smooth_stream(true);
                        for it in self.items.iter_mut() {
                            if let TranscriptItem::Tool {
                                started_at,
                                duration_ms,
                                running,
                                is_error,
                                ..
                            } = it
                            {
                                if *running {
                                    *running = false;
                                    *is_error = true;
                                    if duration_ms.is_none() {
                                        *duration_ms = Some(started_at.elapsed().as_millis() as u64);
                                    }
                                }
                            }
                        }
                        let msg = data
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("Run failed")
                            .to_string();
                        self.items.push(TranscriptItem::System {
                            text: msg,
                            is_error: true,
                        });
                    }
                    "cancelled" => {
                        self.retry_status = None;
                        self.drain_smooth_stream(true);
                        for it in self.items.iter_mut() {
                            if let TranscriptItem::Tool {
                                started_at,
                                duration_ms,
                                running,
                                ..
                            } = it
                            {
                                if *running {
                                    *running = false;
                                    if duration_ms.is_none() {
                                        *duration_ms = Some(started_at.elapsed().as_millis() as u64);
                                    }
                                }
                            }
                        }
                        self.items.push(TranscriptItem::System {
                            text: "Run stopped.".to_string(),
                            is_error: false,
                        });
                    }
                    "todo_updated" => {
                        if let Ok(list) = serde_json::from_value::<Vec<TodoItem>>(data) {
                            self.todos = list;
                        }
                    }
                    "stream_reset" => {
                        self.pending_content.clear();
                        self.transcript_rev = self.transcript_rev.wrapping_add(1);
                        if let Some(TranscriptItem::Assistant {
                            reasoning, content, ..
                        }) = self.items.last_mut()
                        {
                            reasoning.clear();
                            content.clear();
                        }
                    }
                    "retrying" => {
                        let attempt = data
                            .get("attempt")
                            .or_else(|| data.pointer("/metadata/attempt"))
                            .and_then(Value::as_u64)
                            .unwrap_or(1) as u32;
                        let max_attempts = data
                            .get("maxAttempts")
                            .or_else(|| data.pointer("/metadata/maxAttempts"))
                            .and_then(Value::as_u64)
                            .unwrap_or(0) as u32;
                        let delay_ms = data
                            .get("delayMs")
                            .or_else(|| data.pointer("/metadata/delayMs"))
                            .and_then(Value::as_u64)
                            .unwrap_or(0);
                        let reason = data
                            .get("reason")
                            .or_else(|| data.pointer("/metadata/reason"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        let label = if max_attempts > 0 {
                            format!("Retrying {attempt}/{max_attempts}…")
                        } else {
                            format!("Retrying attempt {attempt}…")
                        };
                        self.retry_status = Some(RetryStatus {
                            attempt,
                            max_attempts,
                            delay_ms,
                            reason,
                            started_at: Instant::now(),
                        });
                        self.set_notice(label);
                    }
                    "checkpoint" => {
                        let phase = data
                            .pointer("/metadata/phase")
                            .and_then(Value::as_str)
                            .unwrap_or("done");
                        if phase == "start" {
                            self.is_compacting = true;
                            self.compact_started_at = Some(Instant::now());
                            self.compact_before_tokens = data
                                .pointer("/metadata/beforeTokens")
                                .and_then(Value::as_u64)
                                .unwrap_or(self.context_tokens);
                            self.set_notice("Compacting context…");
                        } else {
                            let elapsed = self
                                .compact_started_at
                                .map(|t| t.elapsed().as_secs_f32());
                            self.is_compacting = false;
                            self.compact_started_at = None;
                            let compacted = data
                                .pointer("/metadata/compacted")
                                .and_then(Value::as_bool)
                                .unwrap_or(true);
                            let before = data
                                .pointer("/metadata/beforeTokens")
                                .and_then(Value::as_u64)
                                .unwrap_or(self.compact_before_tokens);
                            let after = data
                                .pointer("/metadata/afterTokens")
                                .and_then(Value::as_u64)
                                .unwrap_or(0);
                            if compacted {
                                self.drain_smooth_stream(true);
                                self.context_tokens = after;
                                let (line, notice) =
                                    format_compaction_summary(0, before, after, elapsed);
                                self.items.push(TranscriptItem::Checkpoint {
                                    label: line.trim_end_matches('.').to_string(),
                                    summary: String::new(),
                                });
                                self.set_notice(notice);
                            }
                        }
                    }
                    _ => {}
                }
            }
            EngineStreamEvent::Done(done) => {
                self.drain_smooth_stream(true);
                let elapsed = self
                    .run_started_at
                    .map(|t| t.elapsed().as_secs_f32())
                    .unwrap_or(0.0);
                self.is_running = false;
                self.run_started_at = None;
                self.retry_status = None;
                self.is_compacting = false;
                self.compact_started_at = None;
                self.pending_approval = None;
                self.pending_question = None;
                if done.state == RunState::Failed {
                    self.set_notice("Run ended with error");
                } else if done.state == RunState::Cancelled {
                    self.set_notice("Stopped");
                } else if self.turn_tool_count > 0 || elapsed >= 6.0 {
                    self.items.push(TranscriptItem::Receipt {
                        elapsed_secs: elapsed,
                        tool_count: self.turn_tool_count,
                        added: self.turn_added,
                        removed: self.turn_removed,
                    });
                }
            }
        }
    }
}

enum StartupHydration {
    Local {
        git_branch: Option<String>,
        worktrees: Vec<WorktreeEntry>,
        daemon_service_active: bool,
        workspace_files: Vec<String>,
        recent_chats: Vec<ChatSummary>,
        project_names: std::collections::HashMap<String, String>,
    },
    Remote {
        auth_status: ajelix_desktop_lib::auth::AuthStatus,
        billing_badge: String,
        models: Vec<ModelSummary>,
    },
}

pub async fn run_tui(rt: CliRuntime, opts: TuiOptions) -> Result<()> {
    rt.engine.start_headless_job_supervisor();
    let project = rt.ensure_project(&opts.cwd)?;
    let agents = rt.agents();
    let providers = rt.list_providers();
    let playbooks = rt.playbooks();
    let skills = rt.products.skills().unwrap_or_default();
    let mcp_servers = rt.products.mcp().unwrap_or_default();
    let plugins = rt.products.plugins().unwrap_or_default();
    let custom_commands = load_custom_commands(&opts.cwd, rt.storage.root());
    let hooks_config = HooksConfig::load_untrusted(&opts.cwd);
    let hooks_trusted = is_workspace_hooks_trusted(Some(rt.storage.root()), &opts.cwd);

    let settings = rt.storage.load_settings().unwrap_or_default();
    let (active_agent_id, active_agent_name) = resolve_initial_agent(
        &agents,
        opts.agent
            .as_deref()
            .or(settings.default_agent_id.as_deref()),
    );
    let workspace_default_model = settings.default_model.clone();
    let cli_model_override = opts.model.clone();
    let initial_agent_model = active_agent_id
        .as_deref()
        .and_then(|aid| agents.iter().find(|a| a.id == aid))
        .and_then(|a| a.model.as_deref())
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .map(str::to_string);
    let active_model = cli_model_override
        .clone()
        .or(initial_agent_model)
        .or_else(|| workspace_default_model.clone());

    let chat = if let Some(id) = opts.chat_id {
        rt.storage
            .find_chat(&id)
            .unwrap_or_else(|_| draft_chat_summary(&project.id, active_agent_id.clone()))
    } else {
        draft_chat_summary(&project.id, active_agent_id.clone())
    };

    // Hydrate slow OS subprocesses, 2000-file workspace walk, chat index, and
    // HTTPS auth/billing/models in the background so frame #1 draws in <50ms.
    let (hydration_tx, mut hydration_rx) = mpsc::unbounded_channel::<StartupHydration>();
    {
        let tx = hydration_tx.clone();
        let cwd = opts.cwd.clone();
        let storage = rt.storage.clone();
        let proj_id = project.id.clone();
        tokio::task::spawn_blocking(move || {
            let git_branch = detect_git_branch(&cwd);
            let worktrees = list_git_worktrees(&cwd);
            let daemon_service_active = crate::service::query_status().active;
            let workspace_files = list_workspace_files(&cwd, 2000);
            let recent_chats = storage
                .list_chats(&proj_id, None)
                .unwrap_or_default()
                .into_iter()
                .filter(|c| c.parent_chat_id.is_none())
                .collect();
            let project_names = storage
                .list_projects()
                .unwrap_or_default()
                .into_iter()
                .map(|p| (p.id, p.name))
                .collect();
            let _ = tx.send(StartupHydration::Local {
                git_branch,
                worktrees,
                daemon_service_active,
                workspace_files,
                recent_chats,
                project_names,
            });
        });
    }
    {
        let tx = hydration_tx.clone();
        let storage = rt.storage.clone();
        let auth = rt.auth.clone();
        tokio::spawn(async move {
            let (auth_res, billing_opt, models_res) = tokio::join!(
                ajelix_desktop_lib::provider_config::resolve_auth_status(&storage, &auth),
                auth.billing_summary(),
                ajelix_desktop_lib::provider_config::resolve_models_list(&storage, &auth),
            );
            let auth_status = auth_res.unwrap_or_else(|_| {
                ajelix_desktop_lib::auth::AuthStatus {
                    signed_in: false,
                    account: None,
                }
            });
            let billing_badge = billing_opt
                .map(|b| crate::runtime::format_billing_badge(&b))
                .unwrap_or_default();
            let models: Vec<ModelSummary> = models_res
                .unwrap_or_default()
                .into_iter()
                .filter(|m| match m.category.as_deref() {
                    Some(cat) => cat.eq_ignore_ascii_case("agentic"),
                    None => true,
                })
                .collect();
            let _ = tx.send(StartupHydration::Remote {
                auth_status,
                billing_badge,
                models,
            });
        });
    }

    let mut app = App {
        project,
        git_branch: None,
        chat: chat.clone(),
        models: Vec::new(),
        agents,
        providers,
        playbooks,
        playbook_runs: Vec::new(),
        skills,
        mcp_servers,
        discovered_mcps: Vec::new(),
        plugins,
        plugin_catalog: Vec::new(),
        hooks_config,
        hooks_trusted,
        worktrees: Vec::new(),
        custom_commands,
        pending_attachments: Vec::new(),
        todos: Vec::new(),
        daemon_service_active: false,
        recent_chats: Vec::new(),
        project_names: std::collections::HashMap::new(),
        workspace_files: Vec::new(),
        workspace_default_model,
        chat_model_override: cli_model_override.clone(),
        active_model,
        active_agent_id,
        active_agent_name,
        reasoning_effort: None,
        mode: opts.mode,
        billing_badge: String::new(),
        account_label: String::new(),
        signed_in: true,
        context_tokens: 0,
        context_window: 200_000,
        update_available: None,
        items: Vec::new(),
        pending_content: String::new(),
        input: String::new(),
        cursor: 0,
        history: Vec::new(),
        history_idx: None,
        is_running: false,
        run_started_at: None,
        retry_status: None,
        is_compacting: false,
        compact_started_at: None,
        compact_before_tokens: 0,
        compact_tx: None,
        topic_tx: None,
        turn_tool_count: 0,
        turn_added: 0,
        turn_removed: 0,
        spinner_tick: 0,
        shader_phase: 0.0,
        expand_tools: false,
        expand_reasoning: false,
        scroll_from_bottom: 0,
        last_max_scroll: std::cell::Cell::new(0),
        transcript_rev: 0,
        transcript_cache: std::cell::RefCell::new(render::TranscriptCache::default()),
        status_notice: None,
        status_notice_at: None,
        pending_approval: None,
        pending_question: None,
        overlay: if opts.open_resume_picker {
            Overlay::ResumePicker {
                selected: 0,
                query: String::new(),
                all_projects: false,
            }
        } else {
            Overlay::None
        },
        open_external_editor: false,
        should_quit: false,
    };
    app.refresh_context_window();

    if !app.chat.id.is_empty() {
        let id = app.chat.id.clone();
        app.load_chat_history(&rt, &id);
        if let Some(m) = cli_model_override {
            app.chat_model_override = Some(m.clone());
            app.active_model = Some(m);
            app.refresh_context_window();
        }
    }

    let (term_tx, mut term_rx) = mpsc::unbounded_channel::<Event>();
    let input_stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let input_paused = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));

    #[cfg(unix)]
    unix_input::spawn_unix_input_thread(term_tx, input_stop.clone(), input_paused.clone());

    #[cfg(not(unix))]
    spawn_windows_input_thread(term_tx, input_stop.clone(), input_paused.clone());

    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let mut out = io::stdout();
        let _ = out.write_all(b"\x1b[<u\x1b[>4;0m\x1b[?1007l\x1b[?2004l");
        let _ = execute!(out, SetCursorStyle::DefaultUserShape, LeaveAlternateScreen);
        let _ = out.flush();
        prev_hook(info);
    }));

    enable_raw_mode()?;
    let hold_flush = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut stdout = AtomicFrameStdout::new(io::stdout(), hold_flush.clone());
    #[cfg(unix)]
    {
        // Unix / SSH: `UnixInputParser` decodes Bracketed Paste (`?2004h`),
        // DEC Alternate Scroll (`?1007h`), xterm `modifyOtherKeys=1` (`>4;1m`),
        // and Kitty `CSI u` (`>1u`) directly from raw TTY bytes.
        execute!(
            stdout,
            EnterAlternateScreen,
            EnableBracketedPaste,
            SetCursorStyle::SteadyBar
        )?;
        stdout.write_all(b"\x1b[?1007h\x1b[>4;1m\x1b[>1u")?;
    }
    #[cfg(not(unix))]
    {
        // Windows: `crossterm` reads Win32 `ReadConsoleInputW` (`KEY_EVENT_RECORD`),
        // which already delivers native `Esc`, `Shift+Enter`, `Ctrl+Enter`, `Alt+Enter`,
        // and modifiers without ANSI input protocols — whereas enabling `>1u` / `?2004h`
        // causes Windows Terminal (ConPTY) to inject raw `[27;129u` / `[200~` sequences
        // as literal typed characters. Reset those modes on startup to heal any polluted
        // tab, while enabling DEC Alternate Scroll (`?1007h`) for mouse-wheel scrolling.
        execute!(stdout, EnterAlternateScreen, SetCursorStyle::SteadyBar)?;
        stdout.write_all(b"\x1b[<u\x1b[>4;0m\x1b[?2004l\x1b[?1007h")?;
    }
    stdout.flush()?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    terminal.clear()?;
    let _ = terminal.hide_cursor();

    let (engine_tx, mut engine_rx) = mpsc::unbounded_channel::<EngineStreamEvent>();
    let (device_tx, mut device_rx) =
        mpsc::unbounded_channel::<std::result::Result<Account, String>>();
    let (compact_tx, mut compact_rx) =
        mpsc::unbounded_channel::<std::result::Result<CompactChatOutcome, String>>();
    app.compact_tx = Some(compact_tx);
    let (update_tx, mut update_rx) = mpsc::unbounded_channel::<String>();
    let (billing_tx, mut billing_rx) = mpsc::unbounded_channel::<String>();
    let (topic_tx, mut topic_rx) = mpsc::unbounded_channel::<ChatSummary>();
    app.topic_tx = Some(topic_tx.clone());
    tokio::spawn(async move {
        if let Some(ver) = crate::updater::check_latest_cli_version().await {
            let _ = update_tx.send(ver);
        }
    });
    let mut frame_tick = tokio::time::interval(Duration::from_millis(16));
    frame_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_spinner_at = Instant::now();
    let mut needs_draw = true;

    let res = loop {
        if app.open_external_editor {
            app.open_external_editor = false;
            input_paused.store(true, std::sync::atomic::Ordering::Release);
            std::thread::sleep(Duration::from_millis(65));
            while term_rx.try_recv().is_ok() {}

            let _ = disable_raw_mode();
            #[cfg(unix)]
            {
                let _ = terminal
                    .backend_mut()
                    .write_all(b"\x1b[<u\x1b[>4;0m\x1b[?1007l");
                let _ = execute!(
                    terminal.backend_mut(),
                    DisableBracketedPaste,
                    SetCursorStyle::DefaultUserShape,
                    LeaveAlternateScreen
                );
            }
            #[cfg(not(unix))]
            {
                let _ = terminal
                    .backend_mut()
                    .write_all(b"\x1b[<u\x1b[>4;0m\x1b[?1007l\x1b[?2004l");
                let _ = execute!(
                    terminal.backend_mut(),
                    SetCursorStyle::DefaultUserShape,
                    LeaveAlternateScreen
                );
            }
            let _ = terminal.show_cursor();
            let _ = terminal.backend_mut().flush();

            let edited = edit_in_external_editor(&app.input);

            let _ = enable_raw_mode();
            #[cfg(unix)]
            {
                let _ = execute!(
                    terminal.backend_mut(),
                    EnterAlternateScreen,
                    EnableBracketedPaste,
                    SetCursorStyle::SteadyBar
                );
                let _ = terminal
                    .backend_mut()
                    .write_all(b"\x1b[?1007h\x1b[>4;1m\x1b[>1u");
            }
            #[cfg(not(unix))]
            {
                let _ = execute!(
                    terminal.backend_mut(),
                    EnterAlternateScreen,
                    SetCursorStyle::SteadyBar
                );
                let _ = terminal
                    .backend_mut()
                    .write_all(b"\x1b[<u\x1b[>4;0m\x1b[?2004l\x1b[?1007h");
            }
            let _ = terminal.backend_mut().flush();
            let _ = terminal.clear();
            let _ = terminal.hide_cursor();
            while term_rx.try_recv().is_ok() {}
            input_paused.store(false, std::sync::atomic::Ordering::Release);

            match edited {
                Ok(Some(updated)) => {
                    app.input = updated;
                    app.cursor = app.input.chars().count();
                    app.sync_inline_overlays();
                }
                Ok(None) => {}
                Err(e) => app.set_notice(e),
            }
            needs_draw = true;
        }

        if needs_draw {
            hold_flush.store(true, std::sync::atomic::Ordering::Relaxed);
            let _ = queue!(terminal.backend_mut(), BeginSynchronizedUpdate);
            let draw_res = terminal.draw(|f| render::draw(f, &app)).map(|_| ());
            let _ = queue!(terminal.backend_mut(), EndSynchronizedUpdate);
            hold_flush.store(false, std::sync::atomic::Ordering::Relaxed);
            let _ = terminal.backend_mut().flush();
            draw_res?;
            needs_draw = false;
        }
        if app.should_quit {
            break Ok(());
        }

        tokio::select! {
            Some(ev) = term_rx.recv() => {
                if handle_term_event(&rt, &mut app, ev, &engine_tx, &device_tx).await {
                    needs_draw = true;
                }
                while let Ok(more) = term_rx.try_recv() {
                    if handle_term_event(&rt, &mut app, more, &engine_tx, &device_tx).await {
                        needs_draw = true;
                    }
                }
            }
            Some(dev_res) = device_rx.recv() => {
                if matches!(app.overlay, Overlay::DeviceLogin { .. }) {
                    app.overlay = Overlay::None;
                    match dev_res {
                        Ok(acc) => {
                            app.signed_in = true;
                            app.account_label = acc.email.or(acc.name).unwrap_or(acc.subject);
                            app.billing_badge = rt.billing_label().await.unwrap_or_default();
                            app.models = rt.models().await;
                            if app.workspace_default_model.is_none() {
                                app.workspace_default_model =
                                    app.models.first().map(|m| m.id.clone());
                            }
                            if app.active_model.is_none() {
                                app.active_model =
                                    app.resolve_model_for_agent(app.active_agent_id.as_deref());
                            }
                            app.refresh_context_window();
                            app.items.push(TranscriptItem::System {
                                text: format!("Signed in as {}.", app.account_label),
                                is_error: false,
                            });
                            app.set_notice(format!("Signed in as {}", app.account_label));
                        }
                        Err(e) => {
                            app.items.push(TranscriptItem::System {
                                text: format!("Sign-in failed: {e}"),
                                is_error: true,
                            });
                            app.set_notice("Sign-in failed");
                        }
                    }
                    needs_draw = true;
                }
            }
            Some(stream_ev) = engine_rx.recv() => {
                let was_running = app.is_running;
                app.apply_stream_event(&rt, stream_ev);
                while let Ok(more) = engine_rx.try_recv() {
                    app.apply_stream_event(&rt, more);
                }
                if was_running && !app.is_running {
                    if let Ok(updated) = rt.storage.find_chat(&app.chat.id) {
                        app.chat = updated;
                    }
                    // Also re-check after detached `generate_topic` finishes (~2.5s)
                    let storage = rt.storage.clone();
                    let cid = app.chat.id.clone();
                    let t_tx = topic_tx.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(2600)).await;
                        if let Ok(updated) = storage.find_chat(&cid) {
                            let _ = t_tx.send(updated);
                        }
                    });
                    if app.signed_in {
                        let auth = rt.auth.clone();
                        let b_tx = billing_tx.clone();
                        tokio::spawn(async move {
                            if let Some(summary) = auth.billing_summary().await {
                                let _ = b_tx.send(crate::runtime::format_billing_badge(&summary));
                            }
                        });
                    }
                }
                needs_draw = true;
            }
            Some(h) = hydration_rx.recv() => {
                match h {
                    StartupHydration::Local {
                        git_branch,
                        worktrees,
                        daemon_service_active,
                        workspace_files,
                        recent_chats,
                        project_names,
                    } => {
                        app.git_branch = git_branch;
                        app.worktrees = worktrees;
                        app.daemon_service_active = daemon_service_active;
                        app.workspace_files = workspace_files;
                        app.project_names = project_names;
                        if let Overlay::ResumePicker {
                            ref query,
                            all_projects,
                            ..
                        } = app.overlay
                        {
                            app.recent_chats = rt.search_chats_scoped(
                                &app.project.id,
                                query,
                                all_projects,
                            );
                        } else if app.recent_chats.is_empty() {
                            app.recent_chats = recent_chats;
                        }
                    }
                    StartupHydration::Remote {
                        auth_status,
                        billing_badge,
                        models,
                    } => {
                        app.signed_in = auth_status.signed_in;
                        app.account_label = auth_status
                            .account
                            .as_ref()
                            .and_then(|a| a.email.clone().or_else(|| a.name.clone()))
                            .unwrap_or_default();
                        if !billing_badge.is_empty() {
                            app.billing_badge = billing_badge;
                        }
                        app.models = models;
                        if app.workspace_default_model.is_none() {
                            app.workspace_default_model =
                                app.models.first().map(|m| m.id.clone());
                        }
                        if app.active_model.is_none() {
                            app.active_model =
                                app.resolve_model_for_agent(app.active_agent_id.as_deref());
                        }
                        app.refresh_context_window();
                    }
                }
                needs_draw = true;
            }
            Some(updated_chat) = topic_rx.recv() => {
                if updated_chat.id == app.chat.id && updated_chat.topic != app.chat.topic {
                    app.chat = updated_chat;
                    needs_draw = true;
                }
            }
            Some(fresh_badge) = billing_rx.recv() => {
                if !fresh_badge.is_empty() && app.billing_badge != fresh_badge {
                    app.billing_badge = fresh_badge;
                    needs_draw = true;
                }
            }
            Some(compact_res) = compact_rx.recv() => {
                let elapsed = app
                    .compact_started_at
                    .map(|t| t.elapsed().as_secs_f32());
                app.is_compacting = false;
                app.compact_started_at = None;
                match compact_res {
                    Ok(out) => {
                        if out.compacted {
                            app.context_tokens = out.after_tokens;
                            let (line, notice) = format_compaction_summary(
                                out.messages_compacted,
                                out.before_tokens,
                                out.after_tokens,
                                elapsed,
                            );
                            app.items.push(TranscriptItem::Checkpoint {
                                label: line.trim_end_matches('.').to_string(),
                                summary: String::new(),
                            });
                            app.set_notice(notice);
                        } else {
                            if out.after_tokens > 0 {
                                app.context_tokens = out.after_tokens;
                            }
                            let msg = out
                                .reason
                                .unwrap_or_else(|| "Context is already compact.".to_string());
                            app.items.push(TranscriptItem::System {
                                text: msg,
                                is_error: false,
                            });
                            app.set_notice("Already compact");
                        }
                    }
                    Err(e) => {
                        app.items.push(TranscriptItem::System {
                            text: format!("Compaction failed: {e}"),
                            is_error: true,
                        });
                        app.set_notice("Compaction failed");
                    }
                }
                needs_draw = true;
            }
            Some(new_ver) = update_rx.recv() => {
                app.update_available = Some(new_ver);
                needs_draw = true;
            }
            _ = frame_tick.tick() => {
                if app.drain_smooth_stream(false) {
                    needs_draw = true;
                }
                if (app.is_running || app.is_compacting)
                    && last_spinner_at.elapsed() >= Duration::from_millis(42)
                {
                    app.spinner_tick = app.spinner_tick.wrapping_add(1);
                    app.shader_phase = (app.shader_phase + 0.17) % (std::f32::consts::TAU * 8.0);
                    last_spinner_at = Instant::now();
                    needs_draw = true;
                } else if !app.is_running
                    && !app.is_compacting
                    && app.items.is_empty()
                    && matches!(app.overlay, Overlay::None)
                    && last_spinner_at.elapsed() >= Duration::from_millis(62)
                {
                    app.shader_phase =
                        (app.shader_phase + 0.088) % (std::f32::consts::TAU * 8.0);
                    last_spinner_at = Instant::now();
                    needs_draw = true;
                }
                if let Some(at) = app.status_notice_at {
                    if at.elapsed() >= Duration::from_millis(3500) {
                        app.status_notice = None;
                        app.status_notice_at = None;
                        needs_draw = true;
                    }
                }
            }
        }
    };

    input_stop.store(true, std::sync::atomic::Ordering::Relaxed);
    if app.is_running {
        let _ = rt.engine.cancel_run(&app.chat.id).await;
    }

    disable_raw_mode()?;
    #[cfg(unix)]
    {
        let _ = terminal
            .backend_mut()
            .write_all(b"\x1b[<u\x1b[>4;0m\x1b[?1007l");
        execute!(
            terminal.backend_mut(),
            DisableBracketedPaste,
            SetCursorStyle::DefaultUserShape,
            DisableMouseCapture,
            LeaveAlternateScreen
        )?;
    }
    #[cfg(not(unix))]
    {
        let _ = terminal
            .backend_mut()
            .write_all(b"\x1b[<u\x1b[>4;0m\x1b[?1007l\x1b[?2004l");
        execute!(
            terminal.backend_mut(),
            SetCursorStyle::DefaultUserShape,
            LeaveAlternateScreen
        )?;
    }
    terminal.show_cursor()?;
    res
}

#[cfg_attr(unix, allow(dead_code))]
fn windows_pasteable_char(k: &KeyEvent) -> Option<char> {
    if k.modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER)
    {
        return None;
    }
    match k.code {
        KeyCode::Char(c) => Some(c),
        KeyCode::Enter if !k.modifiers.contains(KeyModifiers::SHIFT) => Some('\n'),
        KeyCode::Tab => Some('\t'),
        _ => None,
    }
}

#[cfg_attr(unix, allow(dead_code))]
fn coalesce_windows_key_burst(burst: Vec<(KeyEvent, char)>) -> Vec<Event> {
    let has_newline = burst.iter().any(|(_, ch)| *ch == '\n');
    if (burst.len() >= 2 && has_newline) || burst.len() >= 6 {
        let pasted: String = burst.into_iter().map(|(_, ch)| ch).collect();
        vec![Event::Paste(pasted)]
    } else {
        burst.into_iter().map(|(k, _)| Event::Key(k)).collect()
    }
}

#[cfg(not(unix))]
fn spawn_windows_input_thread(
    term_tx: mpsc::UnboundedSender<Event>,
    input_stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    input_paused: std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    std::thread::spawn(move || {
        while !input_stop.load(std::sync::atomic::Ordering::Relaxed) {
            if input_paused.load(std::sync::atomic::Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(30));
                continue;
            }
            if !crossterm::event::poll(Duration::from_millis(50)).unwrap_or(false) {
                continue;
            }
            if input_paused.load(std::sync::atomic::Ordering::Acquire) {
                continue;
            }
            let Ok(ev) = crossterm::event::read() else {
                continue;
            };
            if let Event::Key(k) = &ev {
                if k.kind == KeyEventKind::Release {
                    continue;
                }
            }
            if let Event::Key(first_k) = ev {
                if let Some(first_ch) = windows_pasteable_char(&first_k) {
                    let mut burst = vec![(first_k, first_ch)];
                    let mut trailing: Option<Event> = None;
                    while crossterm::event::poll(Duration::ZERO).unwrap_or(false) {
                        let Ok(next_ev) = crossterm::event::read() else {
                            break;
                        };
                        match next_ev {
                            Event::Key(nk) if nk.kind == KeyEventKind::Release => continue,
                            Event::Key(nk) => {
                                if let Some(ch) = windows_pasteable_char(&nk) {
                                    burst.push((nk, ch));
                                } else {
                                    trailing = Some(Event::Key(nk));
                                    break;
                                }
                            }
                            other => {
                                trailing = Some(other);
                                break;
                            }
                        }
                    }
                    for out_ev in coalesce_windows_key_burst(burst) {
                        if term_tx.send(out_ev).is_err() {
                            return;
                        }
                    }
                    if let Some(t) = trailing {
                        if term_tx.send(t).is_err() {
                            return;
                        }
                    }
                    continue;
                }
                if term_tx.send(Event::Key(first_k)).is_err() {
                    break;
                }
            } else if term_tx.send(ev).is_err() {
                break;
            }
        }
    });
}

/// Buffers an entire TUI frame (including `CrosstermBackend`'s intermediate
/// `hide_cursor` / `show_cursor` flushes) so every frame reaches the local
/// terminal or SSH PTY in a single atomic `write_all`, preventing hardware
/// cursor strobing over SSH (e.g. MobaXterm / PuTTY).
struct AtomicFrameStdout {
    inner: io::Stdout,
    buf: Vec<u8>,
    hold_flush: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl AtomicFrameStdout {
    fn new(
        inner: io::Stdout,
        hold_flush: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> Self {
        Self {
            inner,
            buf: Vec::with_capacity(64 * 1024),
            hold_flush,
        }
    }
}

impl Write for AtomicFrameStdout {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.hold_flush.load(std::sync::atomic::Ordering::Relaxed) {
            return Ok(());
        }
        if !self.buf.is_empty() {
            let mut lock = self.inner.lock();
            lock.write_all(&self.buf)?;
            lock.flush()?;
            self.buf.clear();
        }
        Ok(())
    }
}

async fn handle_term_event(
    rt: &CliRuntime,
    app: &mut App,
    ev: Event,
    engine_tx: &mpsc::UnboundedSender<EngineStreamEvent>,
    device_tx: &mpsc::UnboundedSender<std::result::Result<Account, String>>,
) -> bool {
    match ev {
        Event::Resize(_, _) => true,
        Event::Paste(text) => {
            let cleaned = text.replace(['\r', '\n'], "");
            if let Some(pq) = &mut app.pending_question {
                if let Some(q) = pq.items.get(pq.current_idx) {
                    pq.cursor_opt = q.options.len();
                    if let Some(slot) = pq.custom_text.get_mut(pq.current_idx) {
                        slot.push_str(&cleaned);
                    }
                    if !q.multiple {
                        if let Some(sel) = pq.selections.get_mut(pq.current_idx) {
                            sel.clear();
                        }
                    }
                }
                return true;
            }
            match &mut app.overlay {
                Overlay::DeviceLogin { .. } => {}
                Overlay::AgentEdit {
                    field,
                    name,
                    description,
                    temperature,
                    top_p,
                    instructions,
                    ..
                } => match *field {
                    0 => name.push_str(&cleaned),
                    1 => description.push_str(&cleaned),
                    4 => temperature.push_str(&cleaned),
                    5 => top_p.push_str(&cleaned),
                    6 => instructions.push_str(&cleaned),
                    _ => {}
                },
                Overlay::PlaybookCreate {
                    field,
                    name,
                    description,
                    content,
                } => match *field {
                    0 => name.push_str(&cleaned),
                    1 => description.push_str(&cleaned),
                    2 => content.push_str(&cleaned),
                    _ => {}
                },
                Overlay::PlaybookSchedule {
                    field,
                    cron,
                    script,
                    ..
                } => match *field {
                    1 => cron.push_str(&cleaned),
                    3 => script.push_str(&cleaned),
                    _ => {}
                },
                Overlay::SkillCreate {
                    field,
                    name,
                    description,
                    content,
                } => match *field {
                    0 => name.push_str(&cleaned),
                    1 => description.push_str(&cleaned),
                    2 => content.push_str(&cleaned),
                    _ => {}
                },
                Overlay::SkillImportGitHub { field, url, name } => match *field {
                    0 => url.push_str(&cleaned),
                    1 => name.push_str(&cleaned),
                    _ => {}
                },
                Overlay::ProviderAdd {
                    field,
                    name,
                    url,
                    api_key,
                    ..
                } => match *field {
                    1 => name.push_str(&cleaned),
                    2 => url.push_str(&cleaned),
                    3 => api_key.push_str(&cleaned),
                    _ => {}
                },
                Overlay::McpAdd {
                    field,
                    name,
                    target,
                    auth_token,
                    ..
                } => match *field {
                    1 => name.push_str(&cleaned),
                    2 => target.push_str(&cleaned),
                    3 => auth_token.push_str(&cleaned),
                    _ => {}
                },
                Overlay::HookAdd {
                    field,
                    matcher,
                    command,
                    ..
                } => match *field {
                    1 => matcher.push_str(&cleaned),
                    2 => command.push_str(&cleaned),
                    _ => {}
                },
                Overlay::WorktreeCreate { name } => {
                    name.push_str(&cleaned);
                }
                Overlay::RenameChat { title, .. } => {
                    title.push_str(&cleaned);
                }
                Overlay::ResumePicker {
                    selected,
                    query,
                    all_projects,
                } => {
                    query.push_str(&cleaned);
                    app.recent_chats =
                        rt.search_chats_scoped(&app.project.id, query, *all_projects);
                    *selected = 0;
                }
                _ => {
                    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
                    for c in normalized.chars() {
                        app.insert_char(c);
                    }
                }
            }
            true
        }
        Event::Mouse(m) => match m.kind {
            MouseEventKind::ScrollUp => {
                let max = app.last_max_scroll.get();
                app.scroll_from_bottom = app.scroll_from_bottom.saturating_add(3).min(max);
                true
            }
            MouseEventKind::ScrollDown => {
                app.scroll_from_bottom = app.scroll_from_bottom.saturating_sub(3);
                true
            }
            _ => false,
        },
        Event::Key(key) => {
            if key.kind == KeyEventKind::Release {
                return false;
            }
            handle_key(rt, app, key, engine_tx, device_tx).await;
            true
        }
        _ => false,
    }
}

async fn handle_key(
    rt: &CliRuntime,
    app: &mut App,
    mut key: KeyEvent,
    engine_tx: &mpsc::UnboundedSender<EngineStreamEvent>,
    device_tx: &mpsc::UnboundedSender<std::result::Result<Account, String>>,
) {
    // Many SSH terminals (Windows OpenSSH, PuTTY, xterm) send ASCII BS (0x08),
    // which crossterm reports as Ctrl+H instead of KeyCode::Backspace.
    let is_ctrl_only =
        key.modifiers.contains(KeyModifiers::CONTROL) && !key.modifiers.contains(KeyModifiers::ALT);
    if is_ctrl_only && matches!(key.code, KeyCode::Char('h') | KeyCode::Char('H')) {
        key.code = KeyCode::Backspace;
        key.modifiers.remove(KeyModifiers::CONTROL);
    }

    let is_ctrl_only =
        key.modifiers.contains(KeyModifiers::CONTROL) && !key.modifiers.contains(KeyModifiers::ALT);
    if is_ctrl_only {
        match key.code {
            KeyCode::Char('c') => {
                if app.is_running {
                    let _ = rt.engine.cancel_run(&app.chat.id).await;
                    app.set_notice("Stopping…");
                } else if !app.input.is_empty() {
                    app.input.clear();
                    app.cursor = 0;
                    app.overlay = Overlay::None;
                } else {
                    app.should_quit = true;
                }
                return;
            }
            KeyCode::Char('d') => {
                app.should_quit = true;
                return;
            }
            KeyCode::Char('o') => {
                app.expand_tools = !app.expand_tools;
                app.set_notice(if app.expand_tools {
                    "Tool outputs expanded"
                } else {
                    "Tool outputs collapsed"
                });
                return;
            }
            KeyCode::Char('t') => {
                app.expand_reasoning = !app.expand_reasoning;
                app.set_notice(if app.expand_reasoning {
                    "Reasoning expanded"
                } else {
                    "Reasoning collapsed"
                });
                return;
            }
            KeyCode::Char('l') => {
                app.items.clear();
                app.scroll_from_bottom = 0;
                app.transcript_rev = app.transcript_rev.wrapping_add(1);
                return;
            }
            KeyCode::Char('u') => {
                let max = app.last_max_scroll.get();
                app.scroll_from_bottom = app.scroll_from_bottom.saturating_add(10).min(max);
                return;
            }
            KeyCode::Char('j') => {
                if app.pending_approval.is_none()
                    && app.pending_question.is_none()
                    && matches!(
                        app.overlay,
                        Overlay::None | Overlay::SlashCommands { .. } | Overlay::FilePicker { .. }
                    )
                {
                    // ASCII LF (`0x0A`, Ctrl+J) — universal SSH / Unix multiline newline
                    app.insert_char('\n');
                } else {
                    app.scroll_from_bottom = app.scroll_from_bottom.saturating_sub(10);
                }
                return;
            }
            KeyCode::Char('e') => {
                if app.pending_approval.is_none()
                    && app.pending_question.is_none()
                    && matches!(app.overlay, Overlay::None)
                {
                    app.open_external_editor = true;
                    return;
                }
            }
            KeyCode::Char('p') => {
                recall_history_prev(app);
                return;
            }
            KeyCode::Char('n') => {
                recall_history_next(app);
                return;
            }
            KeyCode::Char('k') => {
                app.input = "/".to_string();
                app.cursor = 1;
                app.overlay = Overlay::SlashCommands { selected: 0 };
                return;
            }
            KeyCode::Char('g') => {
                if app.models.is_empty() {
                    app.models = rt.models().await;
                }
                app.overlay = Overlay::ModelPicker {
                    selected: app.active_model_index(),
                };
                return;
            }
            KeyCode::Char('r') if !matches!(app.overlay, Overlay::ResumePicker { .. }) => {
                app.recent_chats = rt.recent_chats(&app.project.id);
                app.overlay = Overlay::ResumePicker {
                    selected: 0,
                    query: String::new(),
                    all_projects: false,
                };
                return;
            }
            KeyCode::Char('f') => {
                app.recent_chats = rt.recent_chats(&app.project.id);
                app.overlay = Overlay::ResumePicker {
                    selected: 0,
                    query: String::new(),
                    all_projects: false,
                };
                return;
            }
            _ => {}
        }
    }

    if key.modifiers.contains(KeyModifiers::ALT) && !key.modifiers.contains(KeyModifiers::CONTROL) {
        match key.code {
            KeyCode::Char('v') | KeyCode::Char('V') => {
                match capture_clipboard_image() {
                    Ok(att) => {
                        let label = att.label.clone();
                        app.pending_attachments.push(att);
                        app.set_notice(format!("Attached {label}"));
                    }
                    Err(e) => app.set_notice(e),
                }
                return;
            }
            KeyCode::Char('x') | KeyCode::Char('X') | KeyCode::Backspace => {
                if !app.pending_attachments.is_empty() {
                    app.pending_attachments.clear();
                    app.set_notice("Cleared pending attachments");
                    return;
                }
            }
            _ => {}
        }
    }

    // Pending structured question picker takes priority (100% parity with Desktop QuestionCard)
    if let Some(mut pq) = app.pending_question.take() {
        let Some(q) = pq.items.get(pq.current_idx).cloned() else {
            return;
        };
        let other_idx = q.options.len();
        match key.code {
            KeyCode::Up => {
                pq.cursor_opt = pq.cursor_opt.saturating_sub(1);
                app.pending_question = Some(pq);
            }
            KeyCode::Down => {
                pq.cursor_opt = (pq.cursor_opt + 1).min(other_idx);
                app.pending_question = Some(pq);
            }
            KeyCode::Left | KeyCode::BackTab => {
                if pq.items.len() > 1 && pq.current_idx > 0 {
                    pq.current_idx -= 1;
                    pq.cursor_opt = 0;
                }
                app.pending_question = Some(pq);
            }
            KeyCode::Right | KeyCode::Tab => {
                if pq.items.len() > 1 && pq.current_idx + 1 < pq.items.len() {
                    pq.current_idx += 1;
                    pq.cursor_opt = 0;
                }
                app.pending_question = Some(pq);
            }
            KeyCode::Char(' ') if pq.cursor_opt < other_idx => {
                if let Some(opt) = q.options.get(pq.cursor_opt) {
                    let picks = &mut pq.selections[pq.current_idx];
                    if q.multiple {
                        if let Some(pos) = picks.iter().position(|x| x == &opt.label) {
                            picks.remove(pos);
                        } else {
                            picks.push(opt.label.clone());
                        }
                    } else {
                        *picks = vec![opt.label.clone()];
                        pq.custom_text[pq.current_idx].clear();
                    }
                }
                app.pending_question = Some(pq);
            }
            KeyCode::Backspace if pq.cursor_opt == other_idx => {
                pq.custom_text[pq.current_idx].pop();
                app.pending_question = Some(pq);
            }
            KeyCode::Char(c)
                if !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT) =>
            {
                if pq.cursor_opt == other_idx {
                    pq.custom_text[pq.current_idx].push(c);
                    if !q.multiple {
                        pq.selections[pq.current_idx].clear();
                    }
                } else if let Some(digit) = c.to_digit(10) {
                    let idx = (digit as usize).wrapping_sub(1);
                    if idx < other_idx {
                        pq.cursor_opt = idx;
                        if q.multiple {
                            let label = q.options[idx].label.clone();
                            let picks = &mut pq.selections[pq.current_idx];
                            if let Some(pos) = picks.iter().position(|x| x == &label) {
                                picks.remove(pos);
                            } else {
                                picks.push(label);
                            }
                        }
                    }
                } else {
                    // Typing free text anywhere jumps directly into the "Other…" custom input!
                    pq.cursor_opt = other_idx;
                    pq.custom_text[pq.current_idx].push(c);
                    if !q.multiple {
                        pq.selections[pq.current_idx].clear();
                    }
                }
                app.pending_question = Some(pq);
            }
            KeyCode::Enter => {
                if pq.cursor_opt < other_idx {
                    let label = q.options[pq.cursor_opt].label.clone();
                    if !q.multiple {
                        pq.selections[pq.current_idx] = vec![label];
                        pq.custom_text[pq.current_idx].clear();
                    } else if pq.selections[pq.current_idx].is_empty()
                        && pq.custom_text[pq.current_idx].trim().is_empty()
                    {
                        pq.selections[pq.current_idx].push(label);
                    }
                } else if pq.custom_text[pq.current_idx].trim().is_empty()
                    && pq.selections[pq.current_idx].is_empty()
                {
                    // On empty "Other…" with nothing picked yet, keep card open so user can type
                    app.pending_question = Some(pq);
                    return;
                }

                if pq.current_idx + 1 < pq.items.len() {
                    pq.current_idx += 1;
                    pq.cursor_opt = 0;
                    app.pending_question = Some(pq);
                    return;
                }

                let formatted = format_question_answers(&pq);
                let summary = summarize_question_answers(&pq);
                let _ = rt.engine.submit_tool_result(ToolResultRequest {
                    request_id: pq.request_id,
                    result: Some(formatted),
                    error: None,
                });
                if !summary.is_empty() {
                    app.items.push(TranscriptItem::System {
                        text: summary,
                        is_error: false,
                    });
                }
            }
            KeyCode::Esc => {
                let _ = rt.engine.submit_tool_result(ToolResultRequest {
                    request_id: pq.request_id,
                    result: None,
                    error: Some("User dismissed the question".to_string()),
                });
            }
            _ => {
                app.pending_question = Some(pq);
            }
        }
        return;
    }

    // Pending approval bar takes priority
    if let Some(pending) = app.pending_approval.clone() {
        match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                let _ = rt.engine.submit_tool_result(ToolResultRequest {
                    request_id: pending.request_id,
                    result: Some("approve_once".to_string()),
                    error: None,
                });
                app.pending_approval = None;
                return;
            }
            KeyCode::Char('a') | KeyCode::Char('A') => {
                let _ = rt.engine.submit_tool_result(ToolResultRequest {
                    request_id: pending.request_id,
                    result: Some("approve_always".to_string()),
                    error: None,
                });
                app.pending_approval = None;
                return;
            }
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                let _ = rt.engine.submit_tool_result(ToolResultRequest {
                    request_id: pending.request_id,
                    result: Some("deny".to_string()),
                    error: None,
                });
                app.pending_approval = None;
                return;
            }
            _ => return,
        }
    }

    // Overlays
    match app.overlay.clone() {
        Overlay::FilePicker {
            at_char_idx,
            selected,
        } => {
            let matches = app.filtered_workspace_files(at_char_idx);
            match key.code {
                KeyCode::Esc => {
                    app.overlay = Overlay::None;
                    return;
                }
                KeyCode::Up => {
                    app.overlay = Overlay::FilePicker {
                        at_char_idx,
                        selected: selected.saturating_sub(1),
                    };
                    return;
                }
                KeyCode::Down => {
                    if !matches.is_empty() {
                        app.overlay = Overlay::FilePicker {
                            at_char_idx,
                            selected: (selected + 1).min(matches.len() - 1),
                        };
                    }
                    return;
                }
                KeyCode::Tab | KeyCode::Enter => {
                    if let Some(path) = matches.get(selected) {
                        let start_b = char_to_byte_idx(&self_input_ref(app), at_char_idx);
                        let end_b = char_to_byte_idx(&self_input_ref(app), app.cursor);
                        let replacement = format!("@{path} ");
                        app.input.replace_range(start_b..end_b, &replacement);
                        app.cursor = at_char_idx + replacement.chars().count();
                        app.overlay = Overlay::None;
                        return;
                    }
                }
                _ => {}
            }
        }
        Overlay::ModelPicker { selected } => {
            let count = app.models.len();
            match key.code {
                KeyCode::Esc => app.overlay = Overlay::None,
                KeyCode::Up => {
                    app.overlay = Overlay::ModelPicker {
                        selected: selected.saturating_sub(1),
                    };
                }
                KeyCode::Down => {
                    if count > 0 {
                        app.overlay = Overlay::ModelPicker {
                            selected: (selected + 1).min(count - 1),
                        };
                    }
                }
                KeyCode::Enter => {
                    if let Some(m) = app.models.get(selected) {
                        app.chat_model_override = Some(m.id.clone());
                        app.active_model = Some(m.id.clone());
                        app.refresh_context_window();
                        app.set_notice(format!("Model → {}", app.active_model_label()));
                    }
                    app.overlay = Overlay::None;
                }
                _ => {}
            }
            return;
        }
        Overlay::AgentPicker { selected } => {
            let count = app.agents.len() + 2; // 0 = "+ New agent…", 1 = "General"
            match key.code {
                KeyCode::Esc => app.overlay = Overlay::None,
                KeyCode::Up => {
                    app.overlay = Overlay::AgentPicker {
                        selected: selected.saturating_sub(1),
                    };
                }
                KeyCode::Down => {
                    app.overlay = Overlay::AgentPicker {
                        selected: (selected + 1).min(count - 1),
                    };
                }
                KeyCode::Char('n') | KeyCode::Char('N') => {
                    app.overlay = Overlay::AgentEdit {
                        editing_id: None,
                        field: 0,
                        name: String::new(),
                        description: String::new(),
                        model_idx: 0,
                        custom_prompt: false,
                        temperature: String::new(),
                        top_p: String::new(),
                        instructions: String::new(),
                    };
                }
                KeyCode::Char('e') | KeyCode::Char('E') => {
                    if selected >= 2 {
                        if let Some(a) = app.agents.get(selected - 2).cloned() {
                            let model_idx = a
                                .model
                                .as_deref()
                                .and_then(|mid| app.models.iter().position(|m| m.id == mid))
                                .map(|i| i + 1)
                                .unwrap_or(0);
                            let temp = a
                                .temperature()
                                .map(|v| format!("{v:.2}").trim_end_matches('0').trim_end_matches('.').to_string())
                                .unwrap_or_default();
                            let tp = a
                                .top_p()
                                .map(|v| format!("{v:.2}").trim_end_matches('0').trim_end_matches('.').to_string())
                                .unwrap_or_default();
                            app.overlay = Overlay::AgentEdit {
                                editing_id: Some(a.id.clone()),
                                field: 0,
                                name: a.name.clone(),
                                description: a.description.clone(),
                                model_idx,
                                custom_prompt: a.is_custom_prompt(),
                                temperature: temp,
                                top_p: tp,
                                instructions: a.instructions,
                            };
                        }
                    } else {
                        // Pressing `e` on General or "+ New agent…" opens a new custom agent editor
                        app.overlay = Overlay::AgentEdit {
                            editing_id: None,
                            field: 0,
                            name: "Custom Agent".to_string(),
                            description: String::new(),
                            model_idx: 0,
                            custom_prompt: false,
                            temperature: String::new(),
                            top_p: String::new(),
                            instructions: String::new(),
                        };
                    }
                }
                KeyCode::Char('d') | KeyCode::Char('D') | KeyCode::Delete => {
                    if selected >= 2 {
                        if let Some(a) = app.agents.get(selected - 2).cloned() {
                            if rt.products.delete_agent(&a.id).is_ok() {
                                let was_active =
                                    app.active_agent_id.as_deref() == Some(a.id.as_str());
                                app.agents = rt.agents();
                                if was_active {
                                    app.activate_agent(rt, None);
                                }
                                let next_sel = selected.min(app.agents.len() + 1);
                                app.overlay = Overlay::AgentPicker { selected: next_sel };
                                app.set_notice(format!("Deleted agent {}", a.name));
                            }
                        }
                    }
                }
                KeyCode::Enter => {
                    if selected == 0 {
                        app.overlay = Overlay::AgentEdit {
                            editing_id: None,
                            field: 0,
                            name: String::new(),
                            description: String::new(),
                            model_idx: 0,
                            custom_prompt: false,
                            temperature: String::new(),
                            top_p: String::new(),
                            instructions: String::new(),
                        };
                    } else if selected == 1 {
                        app.activate_agent(rt, None);
                        app.set_notice(format!(
                            "Agent → General · {}",
                            app.active_model_label()
                        ));
                        app.overlay = Overlay::None;
                    } else if let Some(a) = app.agents.get(selected - 2).cloned() {
                        app.activate_agent(rt, Some(a.id));
                        app.set_notice(format!(
                            "Agent → {} · {}",
                            app.active_agent_name,
                            app.active_model_label()
                        ));
                        app.overlay = Overlay::None;
                    }
                }
                _ => {}
            }
            return;
        }
        Overlay::AgentEdit {
            editing_id,
            mut field,
            mut name,
            mut description,
            mut model_idx,
            mut custom_prompt,
            mut temperature,
            mut top_p,
            mut instructions,
        } => {
            let model_count = app.models.len() + 1; // 0 = Workspace default
            match key.code {
                KeyCode::Esc => {
                    app.overlay = Overlay::AgentPicker { selected: 1 };
                    return;
                }
                KeyCode::Tab | KeyCode::Down => field = (field + 1) % 7,
                KeyCode::BackTab | KeyCode::Up => field = if field == 0 { 6 } else { field - 1 },
                KeyCode::Left if field == 2 => {
                    model_idx = if model_idx == 0 {
                        model_count - 1
                    } else {
                        model_idx - 1
                    };
                }
                KeyCode::Right if field == 2 => {
                    model_idx = (model_idx + 1) % model_count;
                }
                KeyCode::Left | KeyCode::Right | KeyCode::Char(' ') if field == 3 => {
                    custom_prompt = !custom_prompt;
                }
                KeyCode::Left if field == 4 => {
                    let cur: f64 = temperature.trim().parse().unwrap_or(0.7);
                    let next = (cur - 0.1).max(0.0);
                    temperature = format!("{next:.1}");
                }
                KeyCode::Right if field == 4 => {
                    let cur: f64 = temperature.trim().parse().unwrap_or(0.6);
                    let next = (cur + 0.1).min(2.0);
                    temperature = format!("{next:.1}");
                }
                KeyCode::Left if field == 5 => {
                    let cur: f64 = top_p.trim().parse().unwrap_or(1.0);
                    let next = (cur - 0.05).max(0.05);
                    top_p = format!("{next:.2}");
                }
                KeyCode::Right if field == 5 => {
                    let cur: f64 = top_p.trim().parse().unwrap_or(0.95);
                    let next = (cur + 0.05).min(1.0);
                    top_p = format!("{next:.2}");
                }
                KeyCode::Backspace => match field {
                    0 => { name.pop(); }
                    1 => { description.pop(); }
                    4 => { temperature.pop(); }
                    5 => { top_p.pop(); }
                    6 => { instructions.pop(); }
                    _ => {}
                },
                KeyCode::Char(c) if !is_ctrl_only => match field {
                    0 => name.push(c),
                    1 => description.push(c),
                    4 if c.is_ascii_digit() || c == '.' => temperature.push(c),
                    5 if c.is_ascii_digit() || c == '.' => top_p.push(c),
                    6 => instructions.push(c),
                    _ => {}
                },
                KeyCode::Enter => {
                    let trimmed_name = name.trim().to_string();
                    let parsed_temp = if temperature.trim().is_empty() {
                        Ok(None)
                    } else {
                        temperature
                            .trim()
                            .parse::<f64>()
                            .ok()
                            .filter(|v| (0.0..=2.0).contains(v))
                            .map(Some)
                            .ok_or("Temperature must be between 0.0 and 2.0")
                    };
                    let parsed_top_p = if top_p.trim().is_empty() {
                        Ok(None)
                    } else {
                        top_p
                            .trim()
                            .parse::<f64>()
                            .ok()
                            .filter(|v| *v > 0.0 && *v <= 1.0)
                            .map(Some)
                            .ok_or("Top-P must be between 0.01 and 1.0")
                    };
                    if trimmed_name.is_empty() {
                        app.set_notice("Agent name is required");
                    } else if let Err(msg) = parsed_temp {
                        app.set_notice(msg);
                    } else if let Err(msg) = parsed_top_p {
                        app.set_notice(msg);
                    } else {
                        let chosen_model = if model_idx == 0 {
                            None
                        } else {
                            app.models.get(model_idx - 1).map(|m| m.id.clone())
                        };
                        let existing = editing_id
                            .as_deref()
                            .and_then(|id| app.agents.iter().find(|a| a.id == id).cloned());
                        let mut def = if let Some(mut old) = existing {
                            old.name = trimmed_name.clone();
                            old.description = description.trim().to_string();
                            old.model = chosen_model;
                            old.instructions = instructions.trim().to_string();
                            old
                        } else {
                            AgentDefinition {
                                id: String::new(),
                                name: trimmed_name.clone(),
                                description: description.trim().to_string(),
                                instructions: instructions.trim().to_string(),
                                model: chosen_model,
                                skill_ids: Vec::new(),
                                plugin_ids: Vec::new(),
                                mcp_ids: Vec::new(),
                                playbook_ids: Vec::new(),
                                tools: None,
                                disabled_tools: Vec::new(),
                                enabled: true,
                                created_at: String::new(),
                                updated_at: String::new(),
                                extra: Default::default(),
                            }
                        };
                        if custom_prompt {
                            def.extra.insert("promptMode".into(), json!("custom"));
                        } else {
                            def.extra.remove("promptMode");
                        }
                        match parsed_temp.unwrap() {
                            Some(t) => { def.extra.insert("temperature".into(), json!(t)); }
                            None => { def.extra.remove("temperature"); }
                        }
                        match parsed_top_p.unwrap() {
                            Some(p) => { def.extra.insert("topP".into(), json!(p)); }
                            None => { def.extra.remove("topP"); }
                        }
                        match rt.products.save_agent(def) {
                            Ok(saved) => {
                                app.agents = rt.agents();
                                app.activate_agent(rt, Some(saved.id));
                                app.set_notice(format!(
                                    "Saved & activated {} · {}",
                                    app.active_agent_name,
                                    app.active_model_label()
                                ));
                                app.overlay = Overlay::AgentPicker {
                                    selected: app.active_agent_picker_index(),
                                };
                                return;
                            }
                            Err(e) => app.set_notice(format!("Error: {e}")),
                        }
                    }
                }
                _ => {}
            }
            app.overlay = Overlay::AgentEdit {
                editing_id,
                field,
                name,
                description,
                model_idx,
                custom_prompt,
                temperature,
                top_p,
                instructions,
            };
            return;
        }
        Overlay::Settings {
            mut field,
            mut model_idx,
            mut effort_idx,
            mut is_plan,
            mut auto_compact_pct,
            mut git_co_author,
            mut expand_tools,
            mut expand_reasoning,
        } => {
            let model_count = app.models.len().max(1);
            match key.code {
                KeyCode::Esc => {
                    app.overlay = Overlay::None;
                    return;
                }
                KeyCode::Tab | KeyCode::Down => field = (field + 1) % 7,
                KeyCode::BackTab | KeyCode::Up => field = if field == 0 { 6 } else { field - 1 },
                KeyCode::Left => match field {
                    0 => model_idx = if model_idx == 0 { model_count - 1 } else { model_idx - 1 },
                    1 => effort_idx = if effort_idx == 0 { REASONING_EFFORTS.len() - 1 } else { effort_idx - 1 },
                    2 => is_plan = !is_plan,
                    3 => auto_compact_pct = auto_compact_pct.saturating_sub(5).max(50),
                    4 => git_co_author = !git_co_author,
                    5 => expand_tools = !expand_tools,
                    6 => expand_reasoning = !expand_reasoning,
                    _ => {}
                },
                KeyCode::Right | KeyCode::Char(' ') => match field {
                    0 => model_idx = (model_idx + 1) % model_count,
                    1 => effort_idx = (effort_idx + 1) % REASONING_EFFORTS.len(),
                    2 => is_plan = !is_plan,
                    3 => auto_compact_pct = (auto_compact_pct + 5).min(95),
                    4 => git_co_author = !git_co_author,
                    5 => expand_tools = !expand_tools,
                    6 => expand_reasoning = !expand_reasoning,
                    _ => {}
                },
                KeyCode::Enter => {
                    let mut settings = rt.storage.load_settings().unwrap_or_default();
                    if let Some(m) = app.models.get(model_idx) {
                        settings.default_model = Some(m.id.clone());
                        app.workspace_default_model = Some(m.id.clone());
                        if app.chat_model_override.is_none() {
                            app.active_model =
                                app.resolve_model_for_agent(app.active_agent_id.as_deref());
                            app.refresh_context_window();
                        }
                    }
                    settings.auto_compaction_percent = Some(auto_compact_pct);
                    settings.git_co_author = Some(git_co_author);
                    let _ = rt.storage.save_settings(&settings);

                    app.reasoning_effort = REASONING_EFFORTS
                        .get(effort_idx)
                        .and_then(|(_, v)| v.map(str::to_string));
                    app.mode = if is_plan { "plan".into() } else { "code".into() };
                    app.expand_tools = expand_tools;
                    app.expand_reasoning = expand_reasoning;
                    app.overlay = Overlay::None;
                    app.set_notice("Settings saved");
                    return;
                }
                _ => {}
            }
            app.overlay = Overlay::Settings {
                field,
                model_idx,
                effort_idx,
                is_plan,
                auto_compact_pct,
                git_co_author,
                expand_tools,
                expand_reasoning,
            };
            return;
        }
        Overlay::ProviderManager { selected } => {
            let count = app.providers.len() + 1; // index 0 = "+ Add provider…"
            match key.code {
                KeyCode::Esc => app.overlay = Overlay::None,
                KeyCode::Up => {
                    app.overlay = Overlay::ProviderManager {
                        selected: selected.saturating_sub(1),
                    };
                }
                KeyCode::Down => {
                    if count > 0 {
                        app.overlay = Overlay::ProviderManager {
                            selected: (selected + 1).min(count - 1),
                        };
                    }
                }
                KeyCode::Enter | KeyCode::Char(' ') => {
                    if selected == 0 {
                        let (_, label, default_url) = PROVIDER_PRESETS[0];
                        app.overlay = Overlay::ProviderAdd {
                            preset_idx: 0,
                            field: 0,
                            name: label.to_string(),
                            url: default_url.to_string(),
                            api_key: String::new(),
                        };
                    } else if let Some(p) = app.providers.get(selected - 1).cloned() {
                        let next_enabled = !p.enabled;
                        let req = UpsertProviderRequest {
                            id: Some(p.id.clone()),
                            name: p.name.clone(),
                            preset: p.preset.clone(),
                            base_url: p.base_url.clone(),
                            default_model: p.default_model.clone(),
                            enabled: next_enabled,
                            api_key: None,
                            clear_api_key: false,
                            context_window: p.context_window,
                        };
                        match rt.upsert_provider(req) {
                            Ok(_) => {
                                app.providers = rt.list_providers();
                                app.models = rt.models().await;
                                app.set_notice(format!(
                                    "{} → {}",
                                    p.name,
                                    if next_enabled { "enabled" } else { "disabled" }
                                ));
                            }
                            Err(e) => app.set_notice(format!("Error: {e}")),
                        }
                    }
                }
                KeyCode::Char('t') | KeyCode::Char('T') => {
                    if selected > 0 {
                        if let Some(p) = app.providers.get(selected - 1).cloned() {
                            app.set_notice(format!("Testing {}…", p.name));
                            let res = rt
                                .test_provider(UpsertProviderRequest {
                                    id: Some(p.id),
                                    name: p.name.clone(),
                                    preset: p.preset,
                                    base_url: p.base_url,
                                    default_model: p.default_model,
                                    enabled: p.enabled,
                                    api_key: None,
                                    clear_api_key: false,
                                    context_window: p.context_window,
                                })
                                .await;
                            if res.ok {
                                app.set_notice(format!(
                                    "{}: OK ({} models)",
                                    p.name, res.models_count
                                ));
                            } else {
                                app.set_notice(format!(
                                    "{}: {}",
                                    p.name,
                                    res.error.unwrap_or_else(|| "failed".into())
                                ));
                            }
                        }
                    }
                }
                KeyCode::Char('d') | KeyCode::Char('D') | KeyCode::Delete => {
                    if selected > 0 {
                        if let Some(p) = app.providers.get(selected - 1).cloned() {
                            if rt.delete_provider(&p.id).is_ok() {
                                app.providers = rt.list_providers();
                                app.models = rt.models().await;
                                let next_sel = selected.min(app.providers.len());
                                app.overlay = Overlay::ProviderManager { selected: next_sel };
                                app.set_notice(format!("Removed {}", p.name));
                            }
                        }
                    }
                }
                _ => {}
            }
            return;
        }
        Overlay::ProviderAdd {
            mut preset_idx,
            mut field,
            mut name,
            mut url,
            mut api_key,
        } => {
            match key.code {
                KeyCode::Esc => {
                    app.overlay = Overlay::ProviderManager { selected: 0 };
                    return;
                }
                KeyCode::Tab | KeyCode::Down => {
                    field = (field + 1) % 4;
                }
                KeyCode::BackTab | KeyCode::Up => {
                    field = if field == 0 { 3 } else { field - 1 };
                }
                KeyCode::Left if field == 0 => {
                    preset_idx = if preset_idx == 0 {
                        PROVIDER_PRESETS.len() - 1
                    } else {
                        preset_idx - 1
                    };
                    let (_, label, default_url) = PROVIDER_PRESETS[preset_idx];
                    name = label.to_string();
                    url = default_url.to_string();
                }
                KeyCode::Right if field == 0 => {
                    preset_idx = (preset_idx + 1) % PROVIDER_PRESETS.len();
                    let (_, label, default_url) = PROVIDER_PRESETS[preset_idx];
                    name = label.to_string();
                    url = default_url.to_string();
                }
                KeyCode::Backspace => match field {
                    1 => { name.pop(); }
                    2 => { url.pop(); }
                    3 => { api_key.pop(); }
                    _ => {}
                },
                KeyCode::Char(c) if !is_ctrl_only => match field {
                    1 => name.push(c),
                    2 => url.push(c),
                    3 => api_key.push(c),
                    _ => {}
                },
                KeyCode::Enter => {
                    let (preset_id, _, _) = PROVIDER_PRESETS[preset_idx];
                    let req = UpsertProviderRequest {
                        id: None,
                        name: name.trim().to_string(),
                        preset: preset_id.to_string(),
                        base_url: url.trim().to_string(),
                        default_model: String::new(),
                        enabled: true,
                        api_key: if api_key.trim().is_empty() {
                            None
                        } else {
                            Some(api_key.trim().to_string())
                        },
                        clear_api_key: false,
                        context_window: None,
                    };
                    match rt.upsert_provider(req) {
                        Ok(saved) => {
                            app.providers = rt.list_providers();
                            app.models = rt.models().await;
                            app.set_notice(format!("Added provider {}", saved.name));
                            app.overlay = Overlay::ProviderManager {
                                selected: app.providers.len(),
                            };
                            return;
                        }
                        Err(e) => {
                            app.set_notice(format!("Error: {e}"));
                        }
                    }
                }
                _ => {}
            }
            app.overlay = Overlay::ProviderAdd {
                preset_idx,
                field,
                name,
                url,
                api_key,
            };
            return;
        }
        Overlay::PlaybooksPicker { selected } => {
            let count = app.playbooks.len() + 1; // 0 = "+ New playbook…"
            match key.code {
                KeyCode::Esc => app.overlay = Overlay::None,
                KeyCode::Up => {
                    app.overlay = Overlay::PlaybooksPicker {
                        selected: selected.saturating_sub(1),
                    };
                }
                KeyCode::Down => {
                    if count > 0 {
                        app.overlay = Overlay::PlaybooksPicker {
                            selected: (selected + 1).min(count - 1),
                        };
                    }
                }
                KeyCode::Char('n') | KeyCode::Char('N') => {
                    app.overlay = Overlay::PlaybookCreate {
                        field: 0,
                        name: String::new(),
                        description: String::new(),
                        content: String::new(),
                    };
                }
                KeyCode::Char('b') | KeyCode::Char('B') => {
                    let cwd = std::path::Path::new(&app.project.path);
                    let res = if app.daemon_service_active {
                        crate::service::uninstall_service()
                    } else {
                        crate::service::install_service(cwd)
                    };
                    app.daemon_service_active = crate::service::query_status().active;
                    match res {
                        Ok(msg) => app.set_notice(msg),
                        Err(e) => app.set_notice(format!("Service error: {e}")),
                    }
                }
                KeyCode::Char('c') | KeyCode::Char('C') => {
                    if selected > 0 {
                        if let Some(pb) = app.playbooks.get(selected - 1).cloned() {
                            app.overlay = open_schedule_editor(&pb);
                        }
                    }
                }
                KeyCode::Char('s') | KeyCode::Char('S') => {
                    if selected > 0 {
                        if let Some(mut pb) = app.playbooks.get(selected - 1).cloned() {
                            if let Some(sched) = pb.schedule.as_mut() {
                                if sched.cron.trim().is_empty() {
                                    app.overlay = open_schedule_editor(&pb);
                                } else {
                                    sched.enabled = !sched.enabled;
                                    let next = sched.enabled;
                                    if rt.products.save_playbook(pb.clone()).is_ok() {
                                        app.playbooks = rt.playbooks();
                                        app.set_notice(format!(
                                            "{} schedule → {}",
                                            pb.name,
                                            if next { "on" } else { "off" }
                                        ));
                                    }
                                }
                            } else {
                                app.overlay = open_schedule_editor(&pb);
                            }
                        }
                    }
                }
                KeyCode::Char('r') | KeyCode::Char('R') => {
                    if selected > 0 {
                        if let Some(pb) = app.playbooks.get(selected - 1).cloned() {
                            app.playbook_runs =
                                rt.products.playbook_runs(&pb.id, 30).unwrap_or_default();
                            app.overlay = Overlay::PlaybookRuns {
                                playbook_id: pb.id,
                                playbook_name: pb.name,
                                selected: 0,
                            };
                        }
                    }
                }
                KeyCode::Char('d') | KeyCode::Char('D') | KeyCode::Delete => {
                    if selected > 0 {
                        if let Some(pb) = app.playbooks.get(selected - 1).cloned() {
                            if rt.products.delete_playbook(&pb.id).is_ok() {
                                app.playbooks = rt.playbooks();
                                let next_sel = selected.min(app.playbooks.len());
                                app.overlay = Overlay::PlaybooksPicker { selected: next_sel };
                                app.set_notice(format!("Deleted playbook {}", pb.name));
                            }
                        }
                    }
                }
                KeyCode::Enter => {
                    if selected == 0 {
                        app.overlay = Overlay::PlaybookCreate {
                            field: 0,
                            name: String::new(),
                            description: String::new(),
                            content: String::new(),
                        };
                    } else if let Some(pb) = app.playbooks.get(selected - 1).cloned() {
                        app.overlay = Overlay::None;
                        if !app.is_running {
                            let prompt = if pb.content.trim().is_empty() {
                                format!("Run playbook '{}': {}", pb.name, pb.description)
                            } else {
                                pb.content
                            };
                            dispatch_user_prompt(rt, app, prompt, engine_tx).await;
                        } else {
                            app.set_notice("Wait for current turn to finish");
                        }
                    } else {
                        app.overlay = Overlay::None;
                    }
                }
                _ => {}
            }
            return;
        }
        Overlay::PlaybookCreate {
            mut field,
            mut name,
            mut description,
            mut content,
        } => {
            match key.code {
                KeyCode::Esc => {
                    app.overlay = Overlay::PlaybooksPicker { selected: 0 };
                    return;
                }
                KeyCode::Tab | KeyCode::Down => field = (field + 1) % 3,
                KeyCode::BackTab | KeyCode::Up => field = if field == 0 { 2 } else { field - 1 },
                KeyCode::Backspace => match field {
                    0 => { name.pop(); }
                    1 => { description.pop(); }
                    2 => { content.pop(); }
                    _ => {}
                },
                KeyCode::Char(c) if !is_ctrl_only => match field {
                    0 => name.push(c),
                    1 => description.push(c),
                    2 => content.push(c),
                    _ => {}
                },
                KeyCode::Enter => {
                    let n = name.trim().to_string();
                    if n.is_empty() {
                        app.set_notice("Playbook name is required");
                    } else {
                        let pb = Playbook {
                            id: String::new(),
                            name: n.clone(),
                            description: description.trim().to_string(),
                            content: content.trim().to_string(),
                            tags: Vec::new(),
                            schedule: None,
                            created_at: String::new(),
                            updated_at: String::new(),
                            extra: Default::default(),
                        };
                        match rt.products.save_playbook(pb) {
                            Ok(_) => {
                                app.playbooks = rt.playbooks();
                                app.set_notice(format!("Created {n}"));
                                app.overlay = Overlay::PlaybooksPicker {
                                    selected: app.playbooks.len(),
                                };
                                return;
                            }
                            Err(e) => app.set_notice(format!("Error: {e}")),
                        }
                    }
                }
                _ => {}
            }
            app.overlay = Overlay::PlaybookCreate {
                field,
                name,
                description,
                content,
            };
            return;
        }
        Overlay::PlaybookSchedule {
            playbook_id,
            playbook_name,
            mut preset_idx,
            mut field,
            mut cron,
            mut mode_idx,
            mut script,
            mut enabled,
        } => {
            match key.code {
                KeyCode::Esc => {
                    app.overlay = Overlay::PlaybooksPicker { selected: 1.min(app.playbooks.len()) };
                    return;
                }
                KeyCode::Tab | KeyCode::Down => field = (field + 1) % 5,
                KeyCode::BackTab | KeyCode::Up => field = if field == 0 { 4 } else { field - 1 },
                KeyCode::Left if field == 0 => {
                    preset_idx = if preset_idx == 0 {
                        SCHEDULE_PRESETS.len() - 1
                    } else {
                        preset_idx - 1
                    };
                    let (_, expr) = SCHEDULE_PRESETS[preset_idx];
                    if !expr.is_empty() {
                        cron = expr.to_string();
                    }
                }
                KeyCode::Right if field == 0 => {
                    preset_idx = (preset_idx + 1) % SCHEDULE_PRESETS.len();
                    let (_, expr) = SCHEDULE_PRESETS[preset_idx];
                    if !expr.is_empty() {
                        cron = expr.to_string();
                    }
                }
                KeyCode::Left if field == 2 => {
                    mode_idx = if mode_idx == 0 {
                        SCHEDULE_MODES.len() - 1
                    } else {
                        mode_idx - 1
                    };
                }
                KeyCode::Right if field == 2 => {
                    mode_idx = (mode_idx + 1) % SCHEDULE_MODES.len();
                }
                KeyCode::Left | KeyCode::Right | KeyCode::Char(' ') if field == 4 => {
                    enabled = !enabled;
                }
                KeyCode::Backspace => match field {
                    1 => { cron.pop(); }
                    3 => { script.pop(); }
                    _ => {}
                },
                KeyCode::Char(c) if !is_ctrl_only => match field {
                    1 => {
                        cron.push(c);
                        preset_idx = SCHEDULE_PRESETS.len() - 1;
                    }
                    3 => script.push(c),
                    _ => {}
                },
                KeyCode::Enter => {
                    let expr = cron.trim().to_string();
                    if std::str::FromStr::from_str(&expr)
                        .map(|_: croner::Cron| ())
                        .is_err()
                    {
                        app.set_notice("Invalid 5-field cron expression (e.g. 0 * * * *)");
                    } else if let Some(mut pb) = app
                        .playbooks
                        .iter()
                        .find(|p| p.id == playbook_id)
                        .cloned()
                    {
                        let (mode, escalate_to_ai) = match mode_idx {
                            1 => ("script".to_string(), true),
                            2 => ("script".to_string(), false),
                            _ => ("agent".to_string(), false),
                        };
                        let prev = pb.schedule.clone();
                        pb.schedule = Some(PlaybookSchedule {
                            enabled,
                            cron: expr.clone(),
                            mode,
                            script_command: if script.trim().is_empty() {
                                None
                            } else {
                                Some(script.trim().to_string())
                            },
                            escalate_to_ai,
                            project_id: Some(app.project.id.clone()),
                            agent_id: app.active_agent_id.clone(),
                            model: app.active_model.clone(),
                            notify_policy: prev
                                .as_ref()
                                .map(|s| s.notify_policy.clone())
                                .unwrap_or_else(|| "on_significant".to_string()),
                            run_on_missed: prev.as_ref().map(|s| s.run_on_missed).unwrap_or(true),
                            last_run_at: prev.as_ref().and_then(|s| s.last_run_at.clone()),
                            last_status: prev.as_ref().and_then(|s| s.last_status.clone()),
                        });
                        match rt.products.save_playbook(pb) {
                            Ok(_) => {
                                app.playbooks = rt.playbooks();
                                let next_hint = next_cron_preview(&expr)
                                    .map(|s| format!(" · next {s}"))
                                    .unwrap_or_default();
                                app.set_notice(format!(
                                    "Scheduled {} ({expr}){next_hint} — run `ajelix daemon -y` for 24/7 background runs",
                                    playbook_name
                                ));
                                app.overlay = Overlay::PlaybooksPicker {
                                    selected: 1.min(app.playbooks.len()),
                                };
                                return;
                            }
                            Err(e) => app.set_notice(format!("Error: {e}")),
                        }
                    }
                }
                _ => {}
            }
            app.overlay = Overlay::PlaybookSchedule {
                playbook_id,
                playbook_name,
                preset_idx,
                field,
                cron,
                mode_idx,
                script,
                enabled,
            };
            return;
        }
        Overlay::PlaybookRuns {
            playbook_id,
            playbook_name,
            selected,
        } => {
            let count = app.playbook_runs.len();
            match key.code {
                KeyCode::Esc => {
                    app.overlay = Overlay::PlaybooksPicker {
                        selected: 1.min(app.playbooks.len()),
                    };
                }
                KeyCode::Up => {
                    app.overlay = Overlay::PlaybookRuns {
                        playbook_id,
                        playbook_name,
                        selected: selected.saturating_sub(1),
                    };
                }
                KeyCode::Down => {
                    if count > 0 {
                        app.overlay = Overlay::PlaybookRuns {
                            playbook_id,
                            playbook_name,
                            selected: (selected + 1).min(count - 1),
                        };
                    }
                }
                KeyCode::Char('x') | KeyCode::Char('X') => {
                    if rt.products.clear_playbook_runs(&playbook_id).is_ok() {
                        app.playbook_runs.clear();
                        app.set_notice(format!("Cleared run history for {playbook_name}"));
                        app.overlay = Overlay::PlaybookRuns {
                            playbook_id,
                            playbook_name,
                            selected: 0,
                        };
                    }
                }
                KeyCode::Enter => {
                    if let Some(run) = app.playbook_runs.get(selected).cloned() {
                        app.overlay = Overlay::None;
                        let body = run
                            .error
                            .or(run.output)
                            .unwrap_or_else(|| run.summary.clone());
                        app.items.push(TranscriptItem::Tool {
                            call_id: format!("pbrun-{}", run.id),
                            name: format!("playbook · {}", run.playbook_name),
                            summary: format!(
                                "{} · {:.1}s · {}",
                                run.status,
                                (run.duration_ms as f32) / 1000.0,
                                run.started_at.chars().take(16).collect::<String>()
                            ),
                            output: body,
                            added: None,
                            removed: None,
                            started_at: Instant::now(),
                            duration_ms: Some(run.duration_ms),
                            running: false,
                            is_error: run.status != "succeeded",
                        });
                        app.expand_tools = true;
                        app.scroll_from_bottom = 0;
                    }
                }
                _ => {}
            }
            return;
        }
        Overlay::SkillsPicker { selected } => {
            let count = app.skills.len() + 2; // 0 = "+ New skill…", 1 = "+ Import from GitHub URL…"
            match key.code {
                KeyCode::Esc => app.overlay = Overlay::None,
                KeyCode::Up => {
                    app.overlay = Overlay::SkillsPicker {
                        selected: selected.saturating_sub(1),
                    };
                }
                KeyCode::Down => {
                    if count > 0 {
                        app.overlay = Overlay::SkillsPicker {
                            selected: (selected + 1).min(count - 1),
                        };
                    }
                }
                KeyCode::Char('n') | KeyCode::Char('N') => {
                    app.overlay = Overlay::SkillCreate {
                        field: 0,
                        name: String::new(),
                        description: String::new(),
                        content: String::new(),
                    };
                }
                KeyCode::Char('g') | KeyCode::Char('G') => {
                    app.overlay = Overlay::SkillImportGitHub {
                        field: 0,
                        url: String::new(),
                        name: String::new(),
                    };
                }
                KeyCode::Char(' ') => {
                    if selected >= 2 {
                        if let Some(mut sk) = app.skills.get(selected - 2).cloned() {
                            sk.enabled = !sk.enabled;
                            let next = sk.enabled;
                            if rt.products.save_skill(sk.clone()).is_ok() {
                                app.skills = rt.products.skills().unwrap_or_default();
                                app.set_notice(format!(
                                    "Skill {} → {}",
                                    sk.name,
                                    if next { "on" } else { "off" }
                                ));
                            }
                        }
                    }
                }
                KeyCode::Char('d') | KeyCode::Char('D') | KeyCode::Delete => {
                    if selected >= 2 {
                        if let Some(sk) = app.skills.get(selected - 2).cloned() {
                            if rt.products.delete_skill(&sk.id).is_ok() {
                                app.skills = rt.products.skills().unwrap_or_default();
                                let next_sel = selected.min(app.skills.len() + 1);
                                app.overlay = Overlay::SkillsPicker { selected: next_sel };
                                app.set_notice(format!("Deleted skill {}", sk.name));
                            }
                        }
                    }
                }
                KeyCode::Enter => {
                    if selected == 0 {
                        app.overlay = Overlay::SkillCreate {
                            field: 0,
                            name: String::new(),
                            description: String::new(),
                            content: String::new(),
                        };
                    } else if selected == 1 {
                        app.overlay = Overlay::SkillImportGitHub {
                            field: 0,
                            url: String::new(),
                            name: String::new(),
                        };
                    } else if let Some(sk) = app.skills.get(selected - 2).cloned() {
                        app.overlay = Overlay::None;
                        let prefix = format!("Use skill '{}': ", sk.name);
                        app.input.insert_str(0, &prefix);
                        app.cursor = app.input.chars().count();
                    } else {
                        app.overlay = Overlay::None;
                    }
                }
                _ => {}
            }
            return;
        }
        Overlay::SkillImportGitHub {
            mut field,
            mut url,
            mut name,
        } => {
            match key.code {
                KeyCode::Esc => {
                    app.overlay = Overlay::SkillsPicker { selected: 1 };
                    return;
                }
                KeyCode::Tab | KeyCode::Down | KeyCode::BackTab | KeyCode::Up => {
                    field = (field + 1) % 2;
                }
                KeyCode::Backspace => match field {
                    0 => { url.pop(); }
                    1 => { name.pop(); }
                    _ => {}
                },
                KeyCode::Char(c) if !is_ctrl_only => match field {
                    0 => url.push(c),
                    1 => name.push(c),
                    _ => {}
                },
                KeyCode::Enter => {
                    let trimmed_url = url.trim().to_string();
                    if trimmed_url.is_empty() {
                        app.set_notice("Paste a GitHub URL (e.g. https://github.com/owner/repo)");
                    } else {
                        app.set_notice("Importing skill from GitHub…");
                        match import_skill_from_github(rt, &trimmed_url, name.trim()).await {
                            Ok(saved) => {
                                app.skills = rt.products.skills().unwrap_or_default();
                                app.set_notice(format!("Imported skill '{}'", saved.name));
                                app.overlay = Overlay::SkillsPicker {
                                    selected: app.skills.len() + 1,
                                };
                                return;
                            }
                            Err(e) => app.set_notice(format!("Import failed: {e}")),
                        }
                    }
                }
                _ => {}
            }
            app.overlay = Overlay::SkillImportGitHub { field, url, name };
            return;
        }
        Overlay::SkillCreate {
            mut field,
            mut name,
            mut description,
            mut content,
        } => {
            match key.code {
                KeyCode::Esc => {
                    app.overlay = Overlay::SkillsPicker { selected: 0 };
                    return;
                }
                KeyCode::Tab | KeyCode::Down => field = (field + 1) % 3,
                KeyCode::BackTab | KeyCode::Up => field = if field == 0 { 2 } else { field - 1 },
                KeyCode::Backspace => match field {
                    0 => { name.pop(); }
                    1 => { description.pop(); }
                    2 => { content.pop(); }
                    _ => {}
                },
                KeyCode::Char(c) if !is_ctrl_only => match field {
                    0 => name.push(c),
                    1 => description.push(c),
                    2 => content.push(c),
                    _ => {}
                },
                KeyCode::Enter => {
                    let n = name.trim().to_string();
                    if n.is_empty() {
                        app.set_notice("Skill name is required");
                    } else {
                        let sk = Skill {
                            id: String::new(),
                            name: n.clone(),
                            description: description.trim().to_string(),
                            content: content.trim().to_string(),
                            enabled: true,
                            created_at: String::new(),
                            updated_at: String::new(),
                            extra: Default::default(),
                        };
                        match rt.products.save_skill(sk) {
                            Ok(_) => {
                                app.skills = rt.products.skills().unwrap_or_default();
                                app.set_notice(format!("Created skill {n}"));
                                app.overlay = Overlay::SkillsPicker {
                                    selected: app.skills.len(),
                                };
                                return;
                            }
                            Err(e) => app.set_notice(format!("Error: {e}")),
                        }
                    }
                }
                _ => {}
            }
            app.overlay = Overlay::SkillCreate {
                field,
                name,
                description,
                content,
            };
            return;
        }
        Overlay::McpManager { selected } => {
            let unadded: Vec<_> = app
                .discovered_mcps
                .iter()
                .filter(|d| !d.already_added)
                .cloned()
                .collect();
            let configured_len = app.mcp_servers.len();
            let count = 1 + configured_len + unadded.len();
            match key.code {
                KeyCode::Esc => app.overlay = Overlay::None,
                KeyCode::Up => {
                    app.overlay = Overlay::McpManager {
                        selected: selected.saturating_sub(1),
                    };
                }
                KeyCode::Down => {
                    if count > 0 {
                        app.overlay = Overlay::McpManager {
                            selected: (selected + 1).min(count - 1),
                        };
                    }
                }
                KeyCode::Enter => {
                    if selected == 0 {
                        app.overlay = Overlay::McpAdd {
                            is_http: true,
                            field: 0,
                            name: String::new(),
                            target: "https://".to_string(),
                            auth_token: String::new(),
                        };
                    } else if selected > configured_len {
                        let d_idx = selected - 1 - configured_len;
                        if let Some(d) = unadded.get(d_idx) {
                            match ajelix_desktop_lib::mcp_discovery::import_discovered_mcp(
                                &rt.products,
                                &KeyringSecrets,
                                &d.key,
                            ) {
                                Ok(saved) => {
                                    app.mcp_servers = rt.products.mcp().unwrap_or_default();
                                    app.discovered_mcps =
                                        ajelix_desktop_lib::mcp_discovery::discover_local_mcps(
                                            &app.mcp_servers,
                                        );
                                    app.set_notice(format!("Connected MCP server {}", saved.name));
                                    app.overlay = Overlay::McpManager {
                                        selected: app.mcp_servers.len(),
                                    };
                                }
                                Err(e) => app.set_notice(format!("Connect failed: {e}")),
                            }
                        }
                    }
                }
                KeyCode::Char('d') | KeyCode::Char('D') | KeyCode::Delete => {
                    if selected > 0 && selected <= configured_len {
                        if let Some(m) = app.mcp_servers.get(selected - 1).cloned() {
                            if rt.products.delete_mcp(&m.id).is_ok() {
                                app.mcp_servers = rt.products.mcp().unwrap_or_default();
                                app.discovered_mcps =
                                    ajelix_desktop_lib::mcp_discovery::discover_local_mcps(
                                        &app.mcp_servers,
                                    );
                                let next_sel = selected.min(app.mcp_servers.len());
                                app.overlay = Overlay::McpManager { selected: next_sel };
                                app.set_notice(format!("Removed MCP server {}", m.name));
                            }
                        }
                    }
                }
                _ => {}
            }
            return;
        }
        Overlay::McpAdd {
            mut is_http,
            mut field,
            mut name,
            mut target,
            mut auth_token,
        } => {
            let max_fields = if is_http { 4 } else { 3 };
            match key.code {
                KeyCode::Esc => {
                    app.overlay = Overlay::McpManager { selected: 0 };
                    return;
                }
                KeyCode::Tab | KeyCode::Down => field = (field + 1) % max_fields,
                KeyCode::BackTab | KeyCode::Up => {
                    field = if field == 0 { max_fields - 1 } else { field - 1 };
                }
                KeyCode::Left | KeyCode::Right if field == 0 => {
                    is_http = !is_http;
                    if is_http && (target.is_empty() || !target.starts_with("http")) {
                        target = "https://".to_string();
                    } else if !is_http && target == "https://" {
                        target.clear();
                    }
                    if !is_http && field >= 3 {
                        field = 2;
                    }
                }
                KeyCode::Backspace => match field {
                    1 => { name.pop(); }
                    2 => { target.pop(); }
                    3 => { auth_token.pop(); }
                    _ => {}
                },
                KeyCode::Char(c) if !is_ctrl_only => match field {
                    1 => name.push(c),
                    2 => target.push(c),
                    3 => auth_token.push(c),
                    _ => {}
                },
                KeyCode::Enter => {
                    let trimmed_name = name.trim().to_string();
                    let trimmed_target = target.trim().to_string();
                    if trimmed_name.is_empty() || trimmed_target.is_empty() {
                        app.set_notice("Name and URL/command are required");
                    } else {
                        let (transport, command, args, url) = if is_http {
                            (McpTransport::StreamableHttp, None, Vec::new(), Some(trimmed_target))
                        } else {
                            let mut parts = trimmed_target.split_whitespace();
                            let cmd = parts.next().unwrap_or("").to_string();
                            let rest: Vec<String> = parts.map(str::to_string).collect();
                            (McpTransport::Stdio, Some(cmd), rest, None)
                        };
                        let mut headers = std::collections::BTreeMap::new();
                        let tok = auth_token.trim();
                        if is_http && !tok.is_empty() {
                            let header_val = if tok.starts_with("Bearer ")
                                || tok.starts_with("Basic ")
                            {
                                tok.to_string()
                            } else {
                                format!("Bearer {tok}")
                            };
                            let secret_ref = format!("mcp-header-{}", Uuid::new_v4());
                            if let Err(e) = KeyringSecrets.set(&secret_ref, &header_val) {
                                app.set_notice(format!("Could not store token: {e}"));
                                app.overlay = Overlay::McpAdd {
                                    is_http,
                                    field,
                                    name,
                                    target,
                                    auth_token,
                                };
                                return;
                            }
                            headers.insert("Authorization".to_string(), SecretRef { secret_ref });
                        }
                        let manifest = McpManifest {
                            id: String::new(),
                            name: trimmed_name.clone(),
                            transport,
                            command,
                            args,
                            env: Default::default(),
                            cwd: None,
                            url,
                            headers,
                            created_at: String::new(),
                            updated_at: String::new(),
                            extra: Default::default(),
                        };
                        match rt.products.save_mcp(manifest) {
                            Ok(_) => {
                                app.mcp_servers = rt.products.mcp().unwrap_or_default();
                                app.set_notice(format!("Added MCP server {trimmed_name}"));
                                app.overlay = Overlay::McpManager {
                                    selected: app.mcp_servers.len(),
                                };
                                return;
                            }
                            Err(e) => app.set_notice(format!("Error: {e}")),
                        }
                    }
                }
                _ => {}
            }
            app.overlay = Overlay::McpAdd {
                is_http,
                field,
                name,
                target,
                auth_token,
            };
            return;
        }
        Overlay::PluginsManager { selected } => {
            let count = app.plugins.len() + 1; // 0 = "+ Browse plugin catalog…"
            match key.code {
                KeyCode::Esc => app.overlay = Overlay::None,
                KeyCode::Up => {
                    app.overlay = Overlay::PluginsManager {
                        selected: selected.saturating_sub(1),
                    };
                }
                KeyCode::Down => {
                    if count > 0 {
                        app.overlay = Overlay::PluginsManager {
                            selected: (selected + 1).min(count - 1),
                        };
                    }
                }
                KeyCode::Char('b') | KeyCode::Char('B') => {
                    let cwd = std::path::Path::new(&app.project.path);
                    let res = if app.daemon_service_active {
                        crate::service::uninstall_service()
                    } else {
                        crate::service::install_service(cwd)
                    };
                    app.daemon_service_active = crate::service::query_status().active;
                    match res {
                        Ok(msg) => app.set_notice(msg),
                        Err(e) => app.set_notice(format!("Service error: {e}")),
                    }
                }
                KeyCode::Char('c') | KeyCode::Char('C') => {
                    app.set_notice("Fetching plugin catalog…");
                    match ajelix_desktop_lib::plugins::fetch_catalog(
                        ajelix_desktop_lib::plugins::PLUGIN_CATALOG_URL,
                    )
                    .await
                    {
                        Ok(cat) => {
                            app.plugin_catalog = cat.plugins;
                            app.overlay = Overlay::PluginCatalog { selected: 0 };
                            app.set_notice(format!(
                                "Loaded {} catalog plugin(s)",
                                app.plugin_catalog.len()
                            ));
                        }
                        Err(e) => app.set_notice(format!("Catalog error: {e}")),
                    }
                }
                KeyCode::Enter | KeyCode::Char(' ') => {
                    if selected == 0 {
                        app.set_notice("Fetching plugin catalog…");
                        match ajelix_desktop_lib::plugins::fetch_catalog(
                            ajelix_desktop_lib::plugins::PLUGIN_CATALOG_URL,
                        )
                        .await
                        {
                            Ok(cat) => {
                                app.plugin_catalog = cat.plugins;
                                app.overlay = Overlay::PluginCatalog { selected: 0 };
                                app.set_notice(format!(
                                    "Loaded {} catalog plugin(s)",
                                    app.plugin_catalog.len()
                                ));
                            }
                            Err(e) => app.set_notice(format!("Catalog error: {e}")),
                        }
                    } else if let Some(pl) = app.plugins.get(selected - 1).cloned() {
                        let next = !pl.enabled;
                        if rt.products.set_plugin_enabled(&pl.id, next).is_ok() {
                            app.plugins = rt.products.plugins().unwrap_or_default();
                            app.skills = rt.products.skills().unwrap_or_default();
                            app.set_notice(format!(
                                "Plugin {} → {}",
                                pl.name,
                                if next { "on" } else { "off" }
                            ));
                        }
                    }
                }
                KeyCode::Char('d') | KeyCode::Char('D') | KeyCode::Delete => {
                    if selected > 0 {
                        if let Some(pl) = app.plugins.get(selected - 1).cloned() {
                            if rt.products.uninstall_plugin(&pl.id).is_ok() {
                                app.plugins = rt.products.plugins().unwrap_or_default();
                                app.skills = rt.products.skills().unwrap_or_default();
                                let next_sel = selected.min(app.plugins.len());
                                app.overlay = Overlay::PluginsManager { selected: next_sel };
                                app.set_notice(format!("Uninstalled {}", pl.name));
                            }
                        }
                    }
                }
                _ => {}
            }
            return;
        }
        Overlay::PluginCatalog { selected } => {
            let count = app.plugin_catalog.len();
            match key.code {
                KeyCode::Esc => {
                    app.overlay = Overlay::PluginsManager { selected: 0 };
                }
                KeyCode::Up => {
                    app.overlay = Overlay::PluginCatalog {
                        selected: selected.saturating_sub(1),
                    };
                }
                KeyCode::Down => {
                    if count > 0 {
                        app.overlay = Overlay::PluginCatalog {
                            selected: (selected + 1).min(count - 1),
                        };
                    }
                }
                KeyCode::Enter => {
                    if let Some(entry) = app.plugin_catalog.get(selected).cloned() {
                        app.set_notice(format!("Installing {}…", entry.name));
                        match install_catalog_plugin(rt, &entry).await {
                            Ok(inst) => {
                                app.plugins = rt.products.plugins().unwrap_or_default();
                                app.skills = rt.products.skills().unwrap_or_default();
                                app.set_notice(format!(
                                    "Installed {} ({} skill(s))",
                                    inst.name,
                                    inst.skill_ids.len()
                                ));
                                app.overlay = Overlay::PluginsManager {
                                    selected: app.plugins.len(),
                                };
                            }
                            Err(e) => app.set_notice(format!("Install failed: {e}")),
                        }
                    }
                }
                _ => {}
            }
            return;
        }
        Overlay::HooksManager { selected } => {
            let flat = app.flattened_hooks();
            let count = flat.len() + 1; // 0 = "+ Add hook rule…"
            match key.code {
                KeyCode::Esc => app.overlay = Overlay::None,
                KeyCode::Up => {
                    app.overlay = Overlay::HooksManager {
                        selected: selected.saturating_sub(1),
                    };
                }
                KeyCode::Down => {
                    if count > 0 {
                        app.overlay = Overlay::HooksManager {
                            selected: (selected + 1).min(count - 1),
                        };
                    }
                }
                KeyCode::Char('t') | KeyCode::Char('T') => {
                    let cwd = std::path::Path::new(&app.project.path);
                    let next = !app.hooks_trusted;
                    match set_workspace_hooks_trusted(rt.storage.root(), cwd, next) {
                        Ok(()) => {
                            app.hooks_trusted = next;
                            app.set_notice(if next {
                                "Workspace hooks TRUSTED & active"
                            } else {
                                "Workspace hooks disabled (untrusted)"
                            });
                        }
                        Err(e) => app.set_notice(format!("Error: {e}")),
                    }
                }
                KeyCode::Char('n') | KeyCode::Char('N') => {
                    app.overlay = Overlay::HookAdd {
                        event_idx: 0,
                        field: 0,
                        matcher: "edit_file|write_file".to_string(),
                        command: String::new(),
                    };
                }
                KeyCode::Enter => {
                    if selected == 0 {
                        app.overlay = Overlay::HookAdd {
                            event_idx: 0,
                            field: 0,
                            matcher: "edit_file|write_file".to_string(),
                            command: String::new(),
                        };
                    }
                }
                KeyCode::Char('d') | KeyCode::Char('D') | KeyCode::Delete => {
                    if selected > 0 {
                        if let Some((phase, idx, _)) = flat.get(selected - 1) {
                            match *phase {
                                "PreToolUse" => {
                                    app.hooks_config.pre_tool_use.remove(*idx);
                                }
                                "PostToolUse" => {
                                    app.hooks_config.post_tool_use.remove(*idx);
                                }
                                "Stop" => {
                                    app.hooks_config.stop.remove(*idx);
                                }
                                _ => {}
                            }
                            let cwd = std::path::Path::new(&app.project.path);
                            match app.hooks_config.save_to_workspace(cwd) {
                                Ok(()) => {
                                    let next_len = app.flattened_hooks().len();
                                    app.overlay = Overlay::HooksManager {
                                        selected: selected.min(next_len),
                                    };
                                    app.set_notice("Removed hook rule from .ajelix/hooks.json");
                                }
                                Err(e) => app.set_notice(format!("Error: {e}")),
                            }
                        }
                    }
                }
                _ => {}
            }
            return;
        }
        Overlay::HookAdd {
            mut event_idx,
            mut field,
            mut matcher,
            mut command,
        } => {
            match key.code {
                KeyCode::Esc => {
                    app.overlay = Overlay::HooksManager { selected: 0 };
                    return;
                }
                KeyCode::Tab | KeyCode::Down => field = (field + 1) % 3,
                KeyCode::BackTab | KeyCode::Up => field = if field == 0 { 2 } else { field - 1 },
                KeyCode::Left if field == 0 => {
                    event_idx = if event_idx == 0 {
                        HOOK_EVENTS.len() - 1
                    } else {
                        event_idx - 1
                    };
                    matcher = match event_idx {
                        0 => "edit_file|write_file".to_string(),
                        1 => "bash".to_string(),
                        _ => "*".to_string(),
                    };
                }
                KeyCode::Right if field == 0 => {
                    event_idx = (event_idx + 1) % HOOK_EVENTS.len();
                    matcher = match event_idx {
                        0 => "edit_file|write_file".to_string(),
                        1 => "bash".to_string(),
                        _ => "*".to_string(),
                    };
                }
                KeyCode::Backspace => match field {
                    1 => { matcher.pop(); }
                    2 => { command.pop(); }
                    _ => {}
                },
                KeyCode::Char(c) if !is_ctrl_only => match field {
                    1 => matcher.push(c),
                    2 => command.push(c),
                    _ => {}
                },
                KeyCode::Enter => {
                    let cmd_trim = command.trim().to_string();
                    if cmd_trim.is_empty() {
                        app.set_notice("Hook shell command is required");
                    } else {
                        let rule = HookRule {
                            matcher: if matcher.trim().is_empty() {
                                "*".to_string()
                            } else {
                                matcher.trim().to_string()
                            },
                            command: cmd_trim,
                            timeout_ms: Some(15_000),
                        };
                        match event_idx {
                            0 => app.hooks_config.post_tool_use.push(rule),
                            1 => app.hooks_config.pre_tool_use.push(rule),
                            _ => app.hooks_config.stop.push(rule),
                        }
                        let cwd = std::path::Path::new(&app.project.path);
                        match app.hooks_config.save_to_workspace(cwd) {
                            Ok(()) => {
                                let _ = set_workspace_hooks_trusted(rt.storage.root(), cwd, true);
                                app.hooks_trusted = true;
                                app.set_notice("Saved hook to .ajelix/hooks.json (trusted)");
                                app.overlay = Overlay::HooksManager {
                                    selected: app.flattened_hooks().len(),
                                };
                                return;
                            }
                            Err(e) => app.set_notice(format!("Error: {e}")),
                        }
                    }
                }
                _ => {}
            }
            app.overlay = Overlay::HookAdd {
                event_idx,
                field,
                matcher,
                command,
            };
            return;
        }
        Overlay::WorktreeManager { selected } => {
            let count = app.worktrees.len() + 1; // 0 = "+ New isolated worktree…"
            match key.code {
                KeyCode::Esc => app.overlay = Overlay::None,
                KeyCode::Up => {
                    app.overlay = Overlay::WorktreeManager {
                        selected: selected.saturating_sub(1),
                    };
                }
                KeyCode::Down => {
                    if count > 0 {
                        app.overlay = Overlay::WorktreeManager {
                            selected: (selected + 1).min(count - 1),
                        };
                    }
                }
                KeyCode::Char('n') | KeyCode::Char('N') => {
                    app.overlay = Overlay::WorktreeCreate {
                        name: String::new(),
                    };
                }
                KeyCode::Enter => {
                    if selected == 0 {
                        app.overlay = Overlay::WorktreeCreate {
                            name: String::new(),
                        };
                    } else if let Some(wt) = app.worktrees.get(selected - 1).cloned() {
                        if app.is_running {
                            app.set_notice("Stop active run first");
                        } else {
                            match app.switch_workspace(rt, &wt.path) {
                                Ok(()) => {
                                    app.overlay = Overlay::None;
                                    app.set_notice(format!("Switched to worktree {}", wt.branch));
                                }
                                Err(e) => app.set_notice(format!("Switch failed: {e}")),
                            }
                        }
                    }
                }
                KeyCode::Char('d') | KeyCode::Char('D') | KeyCode::Delete => {
                    if selected > 0 {
                        if let Some(wt) = app.worktrees.get(selected - 1).cloned() {
                            if wt.is_current {
                                app.set_notice("Switch to another branch first");
                            } else {
                                let cwd = std::path::Path::new(&app.project.path);
                                match remove_git_worktree(cwd, &wt.path) {
                                    Ok(()) => {
                                        app.worktrees = list_git_worktrees(cwd);
                                        app.overlay = Overlay::WorktreeManager {
                                            selected: selected.min(app.worktrees.len()),
                                        };
                                        app.set_notice(format!("Removed {}", wt.branch));
                                    }
                                    Err(e) => app.set_notice(format!("Remove failed: {e}")),
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
            return;
        }
        Overlay::WorktreeCreate { mut name } => {
            match key.code {
                KeyCode::Esc => {
                    app.overlay = Overlay::WorktreeManager { selected: 0 };
                    return;
                }
                KeyCode::Backspace => {
                    name.pop();
                }
                KeyCode::Char(c) if !is_ctrl_only => {
                    name.push(c);
                }
                KeyCode::Enter => {
                    let cwd = std::path::PathBuf::from(&app.project.path);
                    match ensure_git_worktree(&cwd, rt.storage.root(), &name) {
                        Ok((wt_path, branch)) => match app.switch_workspace(rt, &wt_path) {
                            Ok(()) => {
                                app.overlay = Overlay::None;
                                app.set_notice(format!("Switched to {branch}"));
                                return;
                            }
                            Err(e) => app.set_notice(format!("Switch failed: {e}")),
                        },
                        Err(e) => app.set_notice(format!("Worktree error: {e}")),
                    }
                }
                _ => {}
            }
            app.overlay = Overlay::WorktreeCreate { name };
            return;
        }
        Overlay::DeviceLogin { .. } => {
            if matches!(key.code, KeyCode::Esc) {
                app.overlay = Overlay::None;
                app.set_notice("Sign-in cancelled");
            }
            return;
        }
        Overlay::RenameChat {
            chat_id,
            mut title,
            return_to_resume,
        } => {
            match key.code {
                KeyCode::Esc => {
                    app.overlay = match return_to_resume {
                        Some((sel, q, all_projects)) => Overlay::ResumePicker {
                            selected: sel,
                            query: q,
                            all_projects,
                        },
                        None => Overlay::None,
                    };
                    return;
                }
                KeyCode::Backspace => {
                    title.pop();
                }
                KeyCode::Char('u') if is_ctrl_only => {
                    title.clear();
                }
                KeyCode::Char(c) if !is_ctrl_only => {
                    title.push(c);
                }
                KeyCode::Enter => {
                    let trimmed = title.trim().to_string();
                    if trimmed.is_empty() {
                        app.set_notice("Title cannot be empty");
                    } else {
                        match rename_chat_topic(rt, app, &chat_id, &trimmed) {
                            Ok(()) => {
                                app.set_notice(format!("Renamed → {trimmed}"));
                                app.overlay = match return_to_resume {
                                    Some((sel, q, all_projects)) => {
                                        app.recent_chats = rt.search_chats_scoped(
                                            &app.project.id,
                                            &q,
                                            all_projects,
                                        );
                                        Overlay::ResumePicker {
                                            selected: sel.min(app.recent_chats.len().saturating_sub(1)),
                                            query: q,
                                            all_projects,
                                        }
                                    }
                                    None => Overlay::None,
                                };
                                return;
                            }
                            Err(e) => app.set_notice(format!("Rename failed: {e}")),
                        }
                    }
                }
                _ => {}
            }
            app.overlay = Overlay::RenameChat {
                chat_id,
                title,
                return_to_resume,
            };
            return;
        }
        Overlay::ResumePicker {
            mut selected,
            mut query,
            mut all_projects,
        } => {
            let count = app.recent_chats.len();
            match key.code {
                KeyCode::Esc => {
                    app.overlay = Overlay::None;
                    return;
                }
                KeyCode::Tab | KeyCode::BackTab => {
                    all_projects = !all_projects;
                    if all_projects {
                        app.project_names = rt.project_names();
                    }
                    app.recent_chats =
                        rt.search_chats_scoped(&app.project.id, &query, all_projects);
                    selected = 0;
                }
                KeyCode::Up => {
                    selected = selected.saturating_sub(1);
                }
                KeyCode::Down => {
                    if count > 0 {
                        selected = (selected + 1).min(count - 1);
                    }
                }
                KeyCode::F(2) => {
                    if let Some(c) = app.recent_chats.get(selected) {
                        let prefill = if is_default_chat_topic(&c.topic) {
                            String::new()
                        } else {
                            c.topic.clone()
                        };
                        app.overlay = Overlay::RenameChat {
                            chat_id: c.id.clone(),
                            title: prefill,
                            return_to_resume: Some((selected, query, all_projects)),
                        };
                        return;
                    }
                }
                KeyCode::Char('r') | KeyCode::Char('e') if is_ctrl_only => {
                    if let Some(c) = app.recent_chats.get(selected) {
                        let prefill = if is_default_chat_topic(&c.topic) {
                            String::new()
                        } else {
                            c.topic.clone()
                        };
                        app.overlay = Overlay::RenameChat {
                            chat_id: c.id.clone(),
                            title: prefill,
                            return_to_resume: Some((selected, query, all_projects)),
                        };
                        return;
                    }
                }
                KeyCode::Delete => {
                    if let Some(c) = app.recent_chats.get(selected).cloned() {
                        if app.is_running && c.id == app.chat.id {
                            app.set_notice("Stop active run first");
                        } else if rt.storage.delete_chat(&c.id).is_ok() {
                            if c.id == app.chat.id {
                                app.chat = draft_chat_summary(
                                    &app.project.id,
                                    app.active_agent_id.clone(),
                                );
                                app.items.clear();
                                app.pending_content.clear();
                                app.todos.clear();
                                app.context_tokens = 0;
                                app.transcript_rev = app.transcript_rev.wrapping_add(1);
                            }
                            app.recent_chats =
                                rt.search_chats_scoped(&app.project.id, &query, all_projects);
                            selected = selected.min(app.recent_chats.len().saturating_sub(1));
                            app.set_notice(format!("Deleted {}", c.topic));
                        }
                    }
                }
                KeyCode::Backspace => {
                    query.pop();
                    app.recent_chats =
                        rt.search_chats_scoped(&app.project.id, &query, all_projects);
                    selected = 0;
                }
                KeyCode::Char(c) if !is_ctrl_only => {
                    query.push(c);
                    app.recent_chats =
                        rt.search_chats_scoped(&app.project.id, &query, all_projects);
                    selected = 0;
                }
                KeyCode::Enter => {
                    if let Some(c) = app.recent_chats.get(selected).cloned() {
                        if c.project_id != app.project.id {
                            if let Ok(proj) = rt.storage.get_project(&c.project_id) {
                                let proj_path = std::path::PathBuf::from(&proj.path);
                                app.git_branch = detect_git_branch(&proj_path);
                                app.workspace_files = list_workspace_files(&proj_path, 2000);
                                app.custom_commands =
                                    load_custom_commands(&proj_path, rt.storage.root());
                                app.hooks_config = HooksConfig::load_untrusted(&proj_path);
                                app.hooks_trusted = is_workspace_hooks_trusted(
                                    Some(rt.storage.root()),
                                    &proj_path,
                                );
                                app.worktrees = list_git_worktrees(&proj_path);
                                app.project = proj;
                            }
                        }
                        app.load_chat_history(rt, &c.id);
                        app.set_notice(format!("Resumed: {}", c.topic));
                    }
                    app.overlay = Overlay::None;
                    return;
                }
                _ => {}
            }
            app.overlay = Overlay::ResumePicker {
                selected,
                query,
                all_projects,
            };
            return;
        }
        Overlay::SlashCommands { selected } => match key.code {
            KeyCode::Esc => {
                app.overlay = Overlay::None;
                return;
            }
            KeyCode::Up => {
                app.overlay = Overlay::SlashCommands {
                    selected: selected.saturating_sub(1),
                };
                return;
            }
            KeyCode::Down => {
                let count = app.filtered_slash_commands().len();
                if count > 0 {
                    app.overlay = Overlay::SlashCommands {
                        selected: (selected + 1).min(count - 1),
                    };
                }
                return;
            }
            KeyCode::Tab | KeyCode::Enter => {
                let cmds = app.filtered_slash_commands();
                if let Some((cmd, _)) = cmds.get(selected) {
                    app.input.clear();
                    app.cursor = 0;
                    app.overlay = Overlay::None;
                    execute_slash_command(rt, app, cmd, "", engine_tx, device_tx).await;
                    return;
                }
            }
            _ => {}
        },
        Overlay::None => {}
    }

    match key.code {
        KeyCode::BackTab => {
            app.mode = if app.mode == "plan" {
                "code".to_string()
            } else {
                "plan".to_string()
            };
            app.set_notice(format!("Mode → {}", app.mode));
        }
        KeyCode::Esc => {
            if app.is_running {
                let _ = rt.engine.cancel_run(&app.chat.id).await;
                app.set_notice("Stopping…");
            } else if app.history_idx.is_some() {
                app.history_idx = None;
                app.input.clear();
                app.cursor = 0;
            }
        }
        KeyCode::PageUp => {
            let max = app.last_max_scroll.get();
            app.scroll_from_bottom = app.scroll_from_bottom.saturating_add(10).min(max);
        }
        KeyCode::PageDown => {
            app.scroll_from_bottom = app.scroll_from_bottom.saturating_sub(10);
        }
        KeyCode::Up if key.modifiers.contains(KeyModifiers::ALT) => {
            recall_history_prev(app);
        }
        KeyCode::Down if key.modifiers.contains(KeyModifiers::ALT) => {
            recall_history_next(app);
        }
        KeyCode::Up
            if key
                .modifiers
                .intersects(KeyModifiers::SHIFT | KeyModifiers::CONTROL) =>
        {
            let max = app.last_max_scroll.get();
            app.scroll_from_bottom = app.scroll_from_bottom.saturating_add(3).min(max);
        }
        KeyCode::Down
            if key
                .modifiers
                .intersects(KeyModifiers::SHIFT | KeyModifiers::CONTROL) =>
        {
            app.scroll_from_bottom = app.scroll_from_bottom.saturating_sub(3);
        }
        KeyCode::Up if !app.input.contains('\n') => {
            // MobaXterm / xterm Alternate Scroll sends plain Up/Down on mouse wheel:
            // scroll the conversation whenever it overflows (unless actively cycling history).
            let max = app.last_max_scroll.get();
            if app.history_idx.is_some() {
                recall_history_prev(app);
            } else if max > 0 && app.input.is_empty() {
                app.scroll_from_bottom = app.scroll_from_bottom.saturating_add(3).min(max);
            } else {
                recall_history_prev(app);
            }
        }
        KeyCode::Down if !app.input.contains('\n') => {
            let max = app.last_max_scroll.get();
            if app.history_idx.is_some() {
                recall_history_next(app);
            } else if max > 0 && app.input.is_empty() {
                app.scroll_from_bottom = app.scroll_from_bottom.saturating_sub(3);
            }
        }
        KeyCode::Up => {
            if !app.move_cursor_up_line() && app.history_idx.is_some() {
                recall_history_prev(app);
            }
        }
        KeyCode::Down => {
            let _ = app.move_cursor_down_line();
        }
        KeyCode::Left => {
            app.cursor = app.cursor.saturating_sub(1);
        }
        KeyCode::Right => {
            let max = app.input.chars().count();
            if app.cursor < max {
                app.cursor += 1;
            }
        }
        KeyCode::Home => app.cursor = 0,
        KeyCode::End => {
            if app.input.is_empty() && app.scroll_from_bottom > 0 {
                app.scroll_from_bottom = 0;
            } else {
                app.cursor = app.input.chars().count();
            }
        }
        KeyCode::Backspace => app.backspace(),
        KeyCode::Delete => app.delete_char(),
        KeyCode::Enter => {
            if key
                .modifiers
                .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT | KeyModifiers::CONTROL)
            {
                app.insert_char('\n');
            } else if app.char_before_cursor() == Some('\\') {
                app.backspace();
                app.insert_char('\n');
            } else {
                submit_input(rt, app, engine_tx, device_tx).await;
            }
        }
        KeyCode::Char(c) if !is_ctrl_only => {
            app.insert_char(c);
        }
        _ => {}
    }
}

fn recall_history_prev(app: &mut App) {
    if app.history.is_empty() {
        return;
    }
    let next = match app.history_idx {
        None => app.history.len() - 1,
        Some(i) => i.saturating_sub(1),
    };
    app.history_idx = Some(next);
    app.input = app.history[next].clone();
    app.cursor = app.input.chars().count();
}

fn recall_history_next(app: &mut App) {
    if let Some(i) = app.history_idx {
        if i + 1 < app.history.len() {
            app.history_idx = Some(i + 1);
            app.input = app.history[i + 1].clone();
            app.cursor = app.input.chars().count();
        } else {
            app.history_idx = None;
            app.input.clear();
            app.cursor = 0;
        }
    }
}

fn self_input_ref(app: &App) -> &str {
    &app.input
}

async fn submit_input(
    rt: &CliRuntime,
    app: &mut App,
    engine_tx: &mpsc::UnboundedSender<EngineStreamEvent>,
    device_tx: &mpsc::UnboundedSender<std::result::Result<Account, String>>,
) {
    let text = app.input.trim().to_string();
    if text.is_empty() {
        return;
    }
    app.input.clear();
    app.cursor = 0;
    app.history_idx = None;
    app.overlay = Overlay::None;

    if text.starts_with('/') {
        let (cmd, arg) = match text.find(char::is_whitespace) {
            Some(i) => (&text[..i], text[i..].trim()),
            None => (text.as_str(), ""),
        };
        execute_slash_command(rt, app, cmd, arg, engine_tx, device_tx).await;
        return;
    }

    // `!command` — instant local shell escape (0 LLM tokens).
    if let Some(shell_cmd) = text.strip_prefix('!').map(str::trim).filter(|s| !s.is_empty()) {
        app.history.push(text.clone());
        let cwd = std::path::Path::new(&app.project.path);
        match run_local_shell(shell_cmd, cwd).await {
            Ok((ok, output)) => {
                app.items.push(TranscriptItem::Tool {
                    call_id: format!("shell-{}", Uuid::new_v4()),
                    name: format!("!{shell_cmd}"),
                    summary: if ok { "ok".to_string() } else { "exit non-zero".to_string() },
                    output,
                    added: None,
                    removed: None,
                    started_at: Instant::now(),
                    duration_ms: Some(0),
                    running: false,
                    is_error: !ok,
                });
                app.expand_tools = true;
                app.scroll_from_bottom = 0;
            }
            Err(e) => {
                app.items.push(TranscriptItem::System {
                    text: format!("Shell error: {e}"),
                    is_error: true,
                });
            }
        }
        return;
    }

    // Mid-run steering: redirect a live agent turn without stopping it.
    if app.is_running {
        match rt.engine.steer_run(&app.chat.id, &text).await {
            Ok(()) => {
                app.drain_smooth_stream(true);
                app.history.push(text.clone());
                app.items.push(TranscriptItem::User { text });
                app.scroll_from_bottom = 0;
                app.set_notice("Steered active run");
            }
            Err(e) => {
                app.set_notice(format!("Failed: {e}"));
            }
        }
        return;
    }

    if app.is_compacting {
        app.set_notice("Wait for compaction to finish");
        return;
    }

    dispatch_user_prompt(rt, app, text, engine_tx).await;
}

pub(crate) fn format_token_count(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        format!("{:.1}M", tokens as f64 / 1_000_000.0)
    } else if tokens >= 1_000 {
        format!("{:.1}k", tokens as f64 / 1_000.0)
    } else {
        format!("{tokens}")
    }
}

fn format_compaction_summary(
    messages: usize,
    before: u64,
    after: u64,
    elapsed_secs: Option<f32>,
) -> (String, String) {
    let prefix = if messages > 0 {
        let noun = if messages == 1 { "message" } else { "messages" };
        format!("Compacted {messages} {noun}")
    } else {
        "Compacted context".to_string()
    };
    let time_part = elapsed_secs
        .filter(|s| *s >= 0.1)
        .map(|s| format!(" in {s:.1}s"))
        .unwrap_or_default();
    if before > 0 && after > 0 && after < before {
        let saved_pct = (((before - after) as f64 / before as f64) * 100.0).round() as u64;
        let b = format_token_count(before);
        let a = format_token_count(after);
        (
            format!("{prefix} · {b} → {a} tokens (-{saved_pct}%){time_part}."),
            format!("Compacted {b} → {a} (-{saved_pct}%)"),
        )
    } else if before > 0 && after > 0 {
        let b = format_token_count(before);
        let a = format_token_count(after);
        (
            format!("{prefix} · {b} → {a} tokens{time_part}."),
            "Context compacted".to_string(),
        )
    } else {
        (
            format!("{prefix}{time_part}."),
            "Context compacted".to_string(),
        )
    }
}

/// Strips the machine `===ARCHIVED_OBSERVATIONS===` UUID index and noisy raw
/// deterministic tool dumps from a persisted compaction checkpoint, returning
/// `(archived_observation_count, clean_optional_human_summary)`.
fn parse_checkpoint_display(raw: &str) -> (usize, String) {
    let (human_part, archive_part) = match raw.split_once("===ARCHIVED_OBSERVATIONS===") {
        Some((h, a)) => (h, Some(a)),
        None => (raw, None),
    };
    let archived_count = archive_part
        .map(|a| {
            a.lines()
                .filter(|l| l.trim_start().starts_with("- id="))
                .count()
        })
        .unwrap_or(0);

    let mut sections: Vec<(String, Vec<String>)> = Vec::new();
    let mut current_title: Option<String> = None;
    let mut current_key = String::new();
    let mut current_lines: Vec<String> = Vec::new();

    let flush_section = |title: &mut Option<String>,
                         lines: &mut Vec<String>,
                         out: &mut Vec<(String, Vec<String>)>| {
        if let Some(t) = title.take() {
            if !lines.is_empty() {
                out.push((t, std::mem::take(lines)));
            } else {
                lines.clear();
            }
        } else if !lines.is_empty() {
            out.push(("Summary".to_string(), std::mem::take(lines)));
        }
    };

    for line in human_part.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed == "[None]" || trimmed.eq_ignore_ascii_case("[CONVERSATION SUMMARY]") {
            continue;
        }
        if let Some(inner) = trimmed
            .strip_prefix("===")
            .and_then(|s| s.strip_suffix("==="))
            .filter(|s| !s.is_empty())
        {
            flush_section(&mut current_title, &mut current_lines, &mut sections);
            current_key = inner.to_ascii_uppercase();
            let pretty = match current_key.as_str() {
                "SESSION_INTENT" => "Intent",
                "CURRENT_STATE" => "State",
                "FILES_MODIFIED" => "Modified",
                "FILES_EXAMINED" => "Examined",
                "KEY_DECISIONS" => "Decisions",
                "PENDING_TASKS" => "Next",
                "ERRORS_RESOLVED" => "Resolved",
                "TECHNICAL_DETAILS" => "Notes",
                _ => inner,
            };
            current_title = Some(pretty.to_string());
            continue;
        }
        // Skip deterministic ARC raw tool-call echo lines (`- bash: ...`, `- read_file: ...`)
        // inside TECHNICAL_DETAILS so expanding never dumps raw command walls.
        if current_key == "TECHNICAL_DETAILS" {
            let item = trimmed.trim_start_matches("- ").trim_start_matches("* ");
            if ["bash:", "read_file:", "write_file:", "edit_file:", "apply_patch:", "grep:", "glob:"]
                .iter()
                .any(|p| item.starts_with(p))
            {
                continue;
            }
        }
        current_lines.push(
            trimmed
                .trim_start_matches("- ")
                .trim_start_matches("* ")
                .to_string(),
        );
    }
    flush_section(&mut current_title, &mut current_lines, &mut sections);

    let mut formatted = Vec::new();
    for (title, items) in sections {
        if items.len() == 1 {
            formatted.push(format!("{title}: {}", items[0]));
        } else {
            formatted.push(format!("{title}: {}", items.join(" · ")));
        }
    }
    (archived_count, formatted.join("\n"))
}

async fn dispatch_user_prompt(
    rt: &CliRuntime,
    app: &mut App,
    text: String,
    engine_tx: &mpsc::UnboundedSender<EngineStreamEvent>,
) {
    if !app.signed_in && app.models.is_empty() {
        app.items.push(TranscriptItem::System {
            text: "Not signed in yet — type /login to connect Ajelix Cloud, or /providers to add a local model.".to_string(),
            is_error: true,
        });
        app.set_notice("Type /login to sign in");
        return;
    }
    let cwd = std::path::Path::new(&app.project.path);
    let mut files: Vec<ajelix_desktop_lib::engine_host::AttachedFile> = Vec::new();
    let mut explicit_labels: Vec<String> = Vec::new();
    for att in std::mem::take(&mut app.pending_attachments) {
        explicit_labels.push(att.label);
        files.push(att.file);
    }
    for auto_file in extract_prompt_attachments(&text, cwd) {
        files.push(auto_file);
    }

    let display_text = if explicit_labels.is_empty() {
        text.clone()
    } else {
        format!("{text}\n[attached: {}]", explicit_labels.join(", "))
    };

    app.history.push(text.clone());
    app.items.push(TranscriptItem::User { text: display_text });
    app.scroll_from_bottom = 0;
    app.is_running = true;
    app.run_started_at = Some(Instant::now());
    app.retry_status = None;
    app.turn_tool_count = 0;
    app.turn_added = 0;
    app.turn_removed = 0;
    app.status_notice = None;
    app.status_notice_at = None;

    if let Err(e) = app.ensure_chat_persisted(rt) {
        app.is_running = false;
        app.run_started_at = None;
        app.items.push(TranscriptItem::System {
            text: format!("Failed to create chat: {e}"),
            is_error: true,
        });
        return;
    }

    let req = SendMessageRequest {
        chat_id: app.chat.id.clone(),
        content: text,
        agent_id: app.active_agent_id.clone(),
        model: app.active_model.clone(),
        parent_message_id: None,
        client_request_id: Some(Uuid::new_v4().to_string()),
        reasoning_effort: app.reasoning_effort.clone(),
        version: None,
        steer_after: false,
        files,
        mode: Some(app.mode.clone()),
        notice: false,
    };

    if let Err(e) = rt.engine.send_message_with_channel(req, engine_tx.clone()).await {
        app.is_running = false;
        app.run_started_at = None;
        app.items.push(TranscriptItem::System {
            text: format!("Failed to send: {e}"),
            is_error: true,
        });
    } else if is_default_chat_topic(&app.chat.topic) {
        if let Some(t_tx) = app.topic_tx.clone() {
            let storage = rt.storage.clone();
            let cid = app.chat.id.clone();
            tokio::spawn(async move {
                for wait_ms in [1000u64, 1800, 2800, 4500, 6000] {
                    tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                    if let Ok(updated) = storage.find_chat(&cid) {
                        if !is_default_chat_topic(&updated.topic) {
                            let _ = t_tx.send(updated);
                            break;
                        }
                    }
                }
            });
        }
    }
}

/// In-memory unsaved draft chat used on startup, `/new`, and workspace switch
/// so opening the CLI without sending a message never leaves an empty `.jsonl`
/// file on disk. Persisted lazily by `App::ensure_chat_persisted` on first send.
fn draft_chat_summary(project_id: &str, agent_id: Option<String>) -> ChatSummary {
    let now = chrono::Utc::now().to_rfc3339();
    ChatSummary {
        id: String::new(),
        project_id: project_id.to_string(),
        topic: "New chat".to_string(),
        agent_id,
        starred: false,
        created_at: now.clone(),
        updated_at: now,
        last_message_at: None,
        run: None,
        parent_chat_id: None,
        match_snippet: None,
    }
}

fn is_default_chat_topic(topic: &str) -> bool {
    matches!(
        topic.trim(),
        "" | "New chat" | "New session" | "New conversation" | "Chat" | "Untitled"
    )
}

fn rename_chat_topic(
    rt: &CliRuntime,
    app: &mut App,
    chat_id: &str,
    new_topic: &str,
) -> std::result::Result<(), String> {
    let clean = new_topic.trim();
    if clean.is_empty() {
        return Err("Title cannot be empty".to_string());
    }
    if chat_id.is_empty() {
        app.chat.topic = clean.to_string();
        return Ok(());
    }
    let mut summary = if app.chat.id == chat_id {
        app.chat.clone()
    } else {
        rt.storage.find_chat(chat_id).map_err(|e| e.to_string())?
    };
    summary.topic = clean.to_string();
    rt.storage
        .save_chat_summary(&summary)
        .map_err(|e| e.to_string())?;
    if app.chat.id == chat_id {
        app.chat = summary;
    }
    for item in &mut app.recent_chats {
        if item.id == chat_id {
            item.topic = clean.to_string();
        }
    }
    Ok(())
}

async fn execute_slash_command(
    rt: &CliRuntime,
    app: &mut App,
    cmd: &str,
    arg: &str,
    engine_tx: &mpsc::UnboundedSender<EngineStreamEvent>,
    device_tx: &mpsc::UnboundedSender<std::result::Result<Account, String>>,
) {
    match cmd {
        "/model" | "/models" => {
            if app.models.is_empty() {
                app.models = rt.models().await;
            }
            app.overlay = Overlay::ModelPicker {
                selected: app.active_model_index(),
            };
        }
        "/agent" | "/agents" => {
            app.agents = rt.agents();
            app.overlay = Overlay::AgentPicker {
                selected: app.active_agent_picker_index(),
            };
        }
        "/settings" | "/config" => {
            let settings = rt.storage.load_settings().unwrap_or_default();
            let model_idx = app
                .workspace_default_model
                .as_deref()
                .or(app.active_model.as_deref())
                .and_then(|id| app.models.iter().position(|m| m.id == id))
                .unwrap_or(0);
            let effort_idx = REASONING_EFFORTS
                .iter()
                .position(|(_, v)| v.map(str::to_string) == app.reasoning_effort)
                .unwrap_or(0);
            app.overlay = Overlay::Settings {
                field: 0,
                model_idx,
                effort_idx,
                is_plan: app.mode == "plan",
                auto_compact_pct: settings.auto_compaction_percent(),
                git_co_author: settings.git_co_author_enabled(),
                expand_tools: app.expand_tools,
                expand_reasoning: app.expand_reasoning,
            };
        }
        "/provider" | "/providers" => {
            app.providers = rt.list_providers();
            app.overlay = Overlay::ProviderManager { selected: 0 };
        }
        "/playbook" | "/playbooks" => {
            app.playbooks = rt.playbooks();
            app.daemon_service_active = crate::service::query_status().active;
            app.overlay = Overlay::PlaybooksPicker { selected: 0 };
        }
        "/hook" | "/hooks" => {
            let cwd = std::path::Path::new(&app.project.path);
            app.hooks_config = HooksConfig::load_untrusted(cwd);
            app.hooks_trusted = is_workspace_hooks_trusted(Some(rt.storage.root()), cwd);
            app.overlay = Overlay::HooksManager { selected: 0 };
        }
        "/worktree" | "/worktrees" => {
            let cwd = std::path::PathBuf::from(&app.project.path);
            if !arg.is_empty() {
                if app.is_running || app.is_compacting {
                    app.set_notice("Wait for active operation to finish");
                    return;
                }
                match ensure_git_worktree(&cwd, rt.storage.root(), arg) {
                    Ok((wt_path, branch)) => match app.switch_workspace(rt, &wt_path) {
                        Ok(()) => app.set_notice(format!("Switched to {branch}")),
                        Err(e) => app.set_notice(format!("Switch failed: {e}")),
                    },
                    Err(e) => app.set_notice(format!("Worktree error: {e}")),
                }
            } else {
                app.worktrees = list_git_worktrees(&cwd);
                app.overlay = Overlay::WorktreeManager { selected: 0 };
            }
        }
        "/attach" => {
            if arg.is_empty() {
                app.set_notice("/attach <path>");
            } else {
                let cwd = std::path::Path::new(&app.project.path);
                match build_attachment_for_path(arg, cwd) {
                    Ok(att) => {
                        let label = att.label.clone();
                        app.pending_attachments.push(att);
                        app.set_notice(format!("Attached {label}"));
                    }
                    Err(e) => app.set_notice(format!("Attach failed: {e}")),
                }
            }
        }
        "/commit" => {
            if app.is_running || app.is_compacting {
                app.set_notice("Wait for current turn to finish");
                return;
            }
            let prompt = if arg.is_empty() {
                "Inspect uncommitted changes in this workspace (`git status` / `git diff`), craft a concise, accurate commit message explaining WHY the change was made, and commit using `git_commit`.".to_string()
            } else {
                format!("Inspect uncommitted changes in this workspace and commit them using `git_commit`. Context/focus from user: {arg}")
            };
            dispatch_user_prompt(rt, app, prompt, engine_tx).await;
        }
        "/review" => {
            if app.is_running || app.is_compacting {
                app.set_notice("Wait for current turn to finish");
                return;
            }
            let prompt = if arg.is_empty() {
                "Run `git_review` (and inspect `git diff` if uncommitted changes exist) to perform a rigorous pre-push code review. Report only concrete bugs, security issues, race conditions, or regressions with file & line references.".to_string()
            } else {
                format!("Run `git_review` against base `{arg}` (and uncommitted `git diff`) to perform a rigorous pre-push code review. Report concrete bugs, security issues, and regressions.")
            };
            dispatch_user_prompt(rt, app, prompt, engine_tx).await;
        }
        "/fork" => {
            if app.is_running || app.is_compacting {
                app.set_notice("Stop active run first");
                return;
            }
            match fork_current_chat(rt, app) {
                Ok(topic) => {
                    app.items.push(TranscriptItem::System {
                        text: format!("Forked session → {topic}"),
                        is_error: false,
                    });
                    app.set_notice(format!("Forked → {topic}"));
                }
                Err(e) => app.set_notice(format!("Fork failed: {e}")),
            }
        }
        "/skill" | "/skills" => {
            app.skills = rt.products.skills().unwrap_or_default();
            app.overlay = Overlay::SkillsPicker { selected: 0 };
        }
        "/mcp" => {
            app.mcp_servers = rt.products.mcp().unwrap_or_default();
            app.discovered_mcps =
                ajelix_desktop_lib::mcp_discovery::discover_local_mcps(&app.mcp_servers);
            app.overlay = Overlay::McpManager { selected: 0 };
        }
        "/plugin" | "/plugins" => {
            app.plugins = rt.products.plugins().unwrap_or_default();
            app.overlay = Overlay::PluginsManager { selected: 0 };
        }
        "/diff" => {
            let cwd = std::path::Path::new(&app.project.path);
            let out = std::process::Command::new("git")
                .args(["diff", "--stat"])
                .current_dir(cwd)
                .output();
            match out {
                Ok(res) if res.status.success() => {
                    let stat = String::from_utf8_lossy(&res.stdout).trim().to_string();
                    if stat.is_empty() {
                        app.items.push(TranscriptItem::System {
                            text: "Working tree is clean (no uncommitted changes).".to_string(),
                            is_error: false,
                        });
                    } else {
                        let full = std::process::Command::new("git")
                            .args(["diff", "--no-color"])
                            .current_dir(cwd)
                            .output()
                            .ok()
                            .map(|d| String::from_utf8_lossy(&d.stdout).to_string())
                            .unwrap_or_default();
                        app.items.push(TranscriptItem::Tool {
                            call_id: format!("diff-{}", Uuid::new_v4()),
                            name: "git diff".to_string(),
                            summary: stat.lines().last().unwrap_or("").trim().to_string(),
                            output: if full.is_empty() { stat } else { full },
                            added: None,
                            removed: None,
                            started_at: Instant::now(),
                            duration_ms: Some(0),
                            running: false,
                            is_error: false,
                        });
                        app.expand_tools = true;
                        app.scroll_from_bottom = 0;
                    }
                }
                _ => {
                    app.items.push(TranscriptItem::System {
                        text: "Not a git repository (or git is unavailable).".to_string(),
                        is_error: true,
                    });
                }
            }
        }
        "/undo" => {
            if app.is_running || app.is_compacting {
                app.set_notice("Stop active run first");
                return;
            }
            if app.chat.id.is_empty() {
                app.set_notice("Nothing to undo yet");
                return;
            }
            let repo = std::path::Path::new(&app.project.path);
            match ajelix_desktop_lib::checkpoints::list_checkpoints(repo, &app.chat.id).await {
                Ok(list) if !list.is_empty() => {
                    let latest = &list[list.len() - 1];
                    match ajelix_desktop_lib::checkpoints::restore_checkpoint(
                        repo,
                        &app.chat.id,
                        &latest.turn_id,
                    )
                    .await
                    {
                        Ok(res) => {
                            app.items.push(TranscriptItem::System {
                                text: format!(
                                    "Restored checkpoint {} ({}).",
                                    res.turn_id,
                                    &res.tree_sha[..res.tree_sha.len().min(8)]
                                ),
                                is_error: false,
                            });
                            app.set_notice("Checkpoint restored");
                        }
                        Err(e) => {
                            app.items.push(TranscriptItem::System {
                                text: format!("Undo failed: {e}"),
                                is_error: true,
                            });
                        }
                    }
                }
                Ok(_) => {
                    app.items.push(TranscriptItem::System {
                        text: "No checkpoints found for this conversation yet.".to_string(),
                        is_error: false,
                    });
                }
                Err(e) => {
                    app.items.push(TranscriptItem::System {
                        text: format!("Could not read checkpoints: {e}"),
                        is_error: true,
                    });
                }
            }
        }
        "/init" => {
            if app.is_running || app.is_compacting {
                app.set_notice("Wait for current turn to finish");
                return;
            }
            dispatch_user_prompt(rt, app, crate::INIT_REPO_PROMPT.to_string(), engine_tx).await;
        }
        "/copy" => {
            let last_reply = app.items.iter().rev().find_map(|it| match it {
                TranscriptItem::Assistant { content, .. } if !content.trim().is_empty() => {
                    Some(content.as_str())
                }
                _ => None,
            });
            let Some(reply) = last_reply else {
                app.set_notice("Nothing to copy yet");
                return;
            };
            let to_copy = if arg.eq_ignore_ascii_case("code") {
                extract_last_code_block(reply).unwrap_or(reply)
            } else {
                reply
            };
            match copy_to_clipboard(to_copy) {
                Ok(()) => app.set_notice(if arg.eq_ignore_ascii_case("code") {
                    "Copied last code block"
                } else {
                    "Copied last response"
                }),
                Err(e) => app.set_notice(format!("Copy failed: {e}")),
            }
        }
        "/editor" | "/edit" => {
            app.open_external_editor = true;
        }
        "/update" => {
            app.set_notice("Checking for updates…");
            match crate::updater::perform_self_update(false).await {
                Ok(crate::updater::UpdateOutcome::AlreadyUpToDate(ver)) => {
                    app.update_available = None;
                    app.set_notice(format!("Up to date (v{ver})"));
                }
                Ok(crate::updater::UpdateOutcome::Updated { from, to, .. }) => {
                    app.update_available = None;
                    app.items.push(TranscriptItem::System {
                        text: format!(
                            "Updated AjelixCode CLI v{from} → v{to}. Restart ajelix to launch the new build."
                        ),
                        is_error: false,
                    });
                    app.set_notice(format!("Updated to v{to}"));
                }
                Err(e) => {
                    app.items.push(TranscriptItem::System {
                        text: format!("Update failed: {e}"),
                        is_error: true,
                    });
                    app.set_notice("Update failed");
                }
            }
        }
        "/mode" => {
            app.mode = if app.mode == "plan" {
                "code".to_string()
            } else {
                "plan".to_string()
            };
            app.set_notice(format!("Mode → {}", app.mode));
        }
        "/compact" => {
            if app.is_running {
                app.set_notice("Stop active run first");
                return;
            }
            if app.is_compacting {
                app.set_notice("Compaction already in progress…");
                return;
            }
            if app.chat.id.is_empty() {
                app.set_notice("Nothing to compact yet");
                return;
            }
            let Some(tx) = app.compact_tx.clone() else {
                return;
            };
            app.is_compacting = true;
            app.compact_started_at = Some(Instant::now());
            app.compact_before_tokens = app.context_tokens;
            app.scroll_from_bottom = 0;
            app.set_notice("Compacting context…");
            let engine = rt.engine.clone();
            let chat_id = app.chat.id.clone();
            let model = app.active_model.clone();
            tokio::spawn(async move {
                let res = engine
                    .compact_chat(&chat_id, model)
                    .await
                    .map_err(|e| e.to_string());
                let _ = tx.send(res);
            });
        }
        "/rename" | "/title" => {
            if !arg.trim().is_empty() {
                let target = arg.trim();
                match rename_chat_topic(rt, app, &app.chat.id.clone(), target) {
                    Ok(()) => app.set_notice(format!("Renamed → {target}")),
                    Err(e) => app.set_notice(format!("Rename failed: {e}")),
                }
            } else {
                let prefill = if is_default_chat_topic(&app.chat.topic) {
                    String::new()
                } else {
                    app.chat.topic.clone()
                };
                app.overlay = Overlay::RenameChat {
                    chat_id: app.chat.id.clone(),
                    title: prefill,
                    return_to_resume: None,
                };
            }
        }
        "/new" => {
            if app.is_running || app.is_compacting {
                app.set_notice("Wait for active operation to finish");
                return;
            }
            app.chat = draft_chat_summary(&app.project.id, app.active_agent_id.clone());
            app.chat_model_override = None;
            app.active_model = app.resolve_model_for_agent(app.active_agent_id.as_deref());
            app.refresh_context_window();
            app.items.clear();
            app.pending_content.clear();
            app.todos.clear();
            app.context_tokens = 0;
            app.scroll_from_bottom = 0;
            app.transcript_rev = app.transcript_rev.wrapping_add(1);
            app.set_notice("New conversation");
        }
        "/resume" | "/search" => {
            app.recent_chats = rt.search_chats_fast(&app.project.id, arg);
            app.overlay = Overlay::ResumePicker {
                selected: 0,
                query: arg.to_string(),
                all_projects: false,
            };
        }
        "/tools" => {
            app.expand_tools = !app.expand_tools;
            app.set_notice(if app.expand_tools {
                "Tool outputs expanded"
            } else {
                "Tool outputs collapsed"
            });
        }
        "/thinking" => {
            app.expand_reasoning = !app.expand_reasoning;
            app.set_notice(if app.expand_reasoning {
                "Reasoning expanded"
            } else {
                "Reasoning collapsed"
            });
        }
        "/login" => {
            app.set_notice("Requesting device code…");
            match rt.auth.begin_device_sign_in().await {
                Ok(dev) => {
                    let verification_uri = dev.verification_uri.clone();
                    let user_code = dev.user_code.clone();
                    let full_url = format!("{verification_uri}?code={user_code}");
                    if !ajelix_desktop_lib::auth::is_headless_or_ssh() {
                        tokio::spawn(async move {
                            let _ = ajelix_desktop_lib::auth::try_open_browser(full_url).await;
                        });
                    }
                    app.overlay = Overlay::DeviceLogin {
                        verification_uri: verification_uri.clone(),
                        user_code: user_code.clone(),
                    };
                    app.set_notice(format!("Open {verification_uri}?code={user_code}"));
                    let auth = rt.auth.clone();
                    let tx = device_tx.clone();
                    tokio::spawn(async move {
                        let deadline = Instant::now() + Duration::from_secs(dev.expires_in);
                        let interval = Duration::from_secs(dev.interval.max(3));
                        loop {
                            if Instant::now() >= deadline {
                                let _ = tx.send(Err("device code expired".to_string()));
                                break;
                            }
                            tokio::time::sleep(interval).await;
                            match auth.poll_device_sign_in(&dev).await {
                                Ok(Some(acc)) => {
                                    let _ = tx.send(Ok(acc));
                                    break;
                                }
                                Ok(None) => continue,
                                Err(e) => {
                                    let _ = tx.send(Err(e.to_string()));
                                    break;
                                }
                            }
                        }
                    });
                }
                Err(e) => {
                    app.items.push(TranscriptItem::System {
                        text: format!("Sign-in failed: {e}"),
                        is_error: true,
                    });
                }
            }
        }
        "/logout" => match rt.auth.sign_out().await {
            Ok(()) => {
                if ajelix_desktop_lib::auth::env_api_key().is_some() {
                    app.signed_in = true;
                    app.account_label = "API key".to_string();
                    app.billing_badge = rt.billing_label().await.unwrap_or_default();
                    app.models = rt.models().await;
                    app.set_notice("AJELIX_API_KEY remains active in shell environment");
                } else {
                    app.signed_in = false;
                    app.account_label.clear();
                    app.billing_badge.clear();
                    app.models = rt.models().await;
                    app.set_notice("Signed out");
                }
            }
            Err(e) => {
                app.items.push(TranscriptItem::System {
                    text: format!("Sign-out failed: {e}"),
                    is_error: true,
                });
            }
        },
        "/clear" => {
            app.items.clear();
            app.pending_content.clear();
            app.scroll_from_bottom = 0;
            app.transcript_rev = app.transcript_rev.wrapping_add(1);
        }
        "/help" => {
            app.items.push(TranscriptItem::System {
                text: "/ commands · @ attach · Ctrl+J newline · Ctrl+E editor · Alt+V paste image · Shift+Tab mode · Ctrl+F search · Ctrl+G model · Ctrl+T thinking · Ctrl+O output · Esc stop".to_string(),
                is_error: false,
            });
        }
        "/quit" | "/exit" => {
            app.should_quit = true;
        }
        _ => {
            if let Some(custom) = app
                .custom_commands
                .iter()
                .find(|c| c.trigger.eq_ignore_ascii_case(cmd))
                .cloned()
            {
                if app.is_running {
                    app.set_notice("Wait for current turn to finish");
                    return;
                }
                let expanded = custom.expand(arg);
                dispatch_user_prompt(rt, app, expanded, engine_tx).await;
                return;
            }
            app.items.push(TranscriptItem::System {
                text: format!("Unknown command: {cmd}. Type /help for available commands."),
                is_error: true,
            });
        }
    }
}

fn fork_current_chat(rt: &CliRuntime, app: &mut App) -> std::result::Result<String, String> {
    let hist = rt
        .storage
        .load_chat(&app.chat.id)
        .map_err(|e| e.to_string())?;
    let mut forked = rt
        .storage
        .create_chat(&app.project.id, app.active_agent_id.clone())
        .map_err(|e| e.to_string())?;
    let base_topic = hist.summary.topic.trim_end_matches(" (fork)");
    let topic = format!("{base_topic} (fork)");
    forked.topic = topic.clone();
    rt.storage
        .save_chat_summary(&forked)
        .map_err(|e| e.to_string())?;

    let mut prev_id: Option<String> = None;
    let mut cloned_msgs: Vec<ChatMessage> = Vec::with_capacity(hist.messages.len());
    for m in hist.messages {
        let new_id = Uuid::new_v4().to_string();
        cloned_msgs.push(ChatMessage {
            id: new_id.clone(),
            role: m.role,
            content: m.content,
            parent_message_id: prev_id,
            created_at: m.created_at,
            reasoning: m.reasoning,
            metadata: m.metadata,
        });
        prev_id = Some(new_id);
    }
    if !cloned_msgs.is_empty() {
        rt.storage
            .append_messages(&forked.id, &cloned_msgs)
            .map_err(|e| e.to_string())?;
    }
    app.chat = forked;
    Ok(topic)
}

async fn install_catalog_plugin(
    rt: &CliRuntime,
    entry: &CatalogPlugin,
) -> std::result::Result<InstalledPlugin, String> {
    let bytes = ajelix_desktop_lib::plugins::download_archive(&entry.source)
        .await
        .map_err(|e| e.to_string())?;
    let files = ajelix_desktop_lib::plugins::read_archive(&bytes).map_err(|e| e.to_string())?;
    let files = ajelix_desktop_lib::plugins::strip_archive_root(files);
    let label = if entry.source.is_empty() {
        format!("catalog:{}", entry.name)
    } else {
        entry.source.clone()
    };
    rt.products
        .install_plugin_from_archive(files, entry.subdirectory.as_deref(), &label)
        .map_err(|e| e.to_string())
}

async fn import_skill_from_github(
    rt: &CliRuntime,
    raw_url: &str,
    explicit_name: &str,
) -> std::result::Result<Skill, String> {
    let cleaned = raw_url.trim().trim_end_matches('/');
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .user_agent(ajelix_desktop_lib::auth::USER_AGENT)
        .build()
        .map_err(|e| e.to_string())?;

    let (inferred_name, content) = if cleaned.starts_with("https://raw.githubusercontent.com/")
        || cleaned.starts_with("http://raw.githubusercontent.com/")
    {
        let text = http
            .get(cleaned)
            .send()
            .await
            .map_err(|e| e.to_string())?
            .error_for_status()
            .map_err(|e| format!("GitHub returned HTTP {}", e.status().map(|s| s.as_u16()).unwrap_or(0)))?
            .text()
            .await
            .map_err(|e| e.to_string())?;
        let fname = cleaned
            .rsplit('/')
            .next()
            .unwrap_or("imported-skill")
            .trim_end_matches(".md")
            .to_string();
        (fname, text)
    } else {
        let stripped = cleaned
            .strip_prefix("https://github.com/")
            .or_else(|| cleaned.strip_prefix("http://github.com/"))
            .or_else(|| cleaned.strip_prefix("https://www.github.com/"))
            .unwrap_or(cleaned);
        let parts: Vec<&str> = stripped.split('/').filter(|s| !s.is_empty()).collect();
        if parts.len() < 2 {
            return Err("Expected https://github.com/owner/repo (or owner/repo)".to_string());
        }
        let owner = parts[0];
        let repo = parts[1].trim_end_matches(".git");

        if parts.len() >= 5 && parts[2] == "blob" {
            let git_ref = parts[3];
            let file_path = parts[4..].join("/");
            let raw = format!("https://raw.githubusercontent.com/{owner}/{repo}/{git_ref}/{file_path}");
            let text = http
                .get(&raw)
                .send()
                .await
                .map_err(|e| e.to_string())?
                .error_for_status()
                .map_err(|e| format!("GitHub returned HTTP {}", e.status().map(|s| s.as_u16()).unwrap_or(0)))?
                .text()
                .await
                .map_err(|e| e.to_string())?;
            let fname = parts
                .last()
                .copied()
                .unwrap_or(repo)
                .trim_end_matches(".md")
                .to_string();
            (fname, text)
        } else {
            let (archive_url, fallback_url, subdir, inferred) =
                if parts.len() >= 4 && parts[2] == "tree" {
                    let git_ref = parts[3];
                    let sub = parts[4..].join("/");
                    let name_guess = parts.last().copied().unwrap_or(repo).to_string();
                    (
                        format!("https://codeload.github.com/{owner}/{repo}/tar.gz/refs/heads/{git_ref}"),
                        Some(format!("https://codeload.github.com/{owner}/{repo}/tar.gz/{git_ref}")),
                        sub,
                        name_guess,
                    )
                } else {
                    (
                        format!("https://codeload.github.com/{owner}/{repo}/tar.gz/refs/heads/main"),
                        Some(format!("https://codeload.github.com/{owner}/{repo}/tar.gz/refs/heads/master")),
                        String::new(),
                        repo.to_string(),
                    )
                };

            let mut resp = http.get(&archive_url).send().await.map_err(|e| e.to_string())?;
            if resp.status() == reqwest::StatusCode::NOT_FOUND {
                if let Some(fb) = fallback_url {
                    resp = http.get(&fb).send().await.map_err(|e| e.to_string())?;
                }
            }
            if !resp.status().is_success() {
                return Err(format!("GitHub returned HTTP {}", resp.status().as_u16()));
            }
            let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
            let files = ajelix_desktop_lib::plugins::read_archive(&bytes).map_err(|e| e.to_string())?;
            let files = ajelix_desktop_lib::plugins::strip_archive_root(files);

            let prefix = if subdir.is_empty() {
                String::new()
            } else {
                format!("{}/", subdir.trim_matches('/'))
            };
            let mut skill_md: Option<String> = None;
            let mut any_md: Option<String> = None;
            for (path, data) in files {
                let norm = path.replace('\\', "/");
                if !prefix.is_empty() && !norm.starts_with(&prefix) {
                    continue;
                }
                let lower = norm.to_ascii_lowercase();
                if lower.ends_with("skill.md") {
                    if let Ok(s) = String::from_utf8(data) {
                        skill_md = Some(s);
                        break;
                    }
                } else if any_md.is_none() && lower.ends_with(".md") {
                    if let Ok(s) = String::from_utf8(data) {
                        any_md = Some(s);
                    }
                }
            }
            let text = skill_md
                .or(any_md)
                .ok_or_else(|| "No SKILL.md or .md file found in that GitHub path".to_string())?;
            (inferred, text)
        }
    };

    if content.trim().is_empty() {
        return Err("Skill file is empty".to_string());
    }
    let final_name = if explicit_name.is_empty() {
        inferred_name
    } else {
        explicit_name.to_string()
    };
    let sk = Skill {
        id: String::new(),
        name: final_name,
        description: format!("Imported from {cleaned}"),
        content,
        enabled: true,
        created_at: String::new(),
        updated_at: String::new(),
        extra: Default::default(),
    };
    rt.products.save_skill(sk).map_err(|e| e.to_string())
}

pub fn next_cron_preview(expr: &str) -> Option<String> {
    let cron: croner::Cron = expr.trim().parse().ok()?;
    let next = cron.find_next_occurrence(&chrono::Local::now(), false).ok()?;
    Some(next.format("%Y-%m-%d %H:%M").to_string())
}

fn open_schedule_editor(pb: &Playbook) -> Overlay {
    let (cron, mode_idx, script, enabled) = if let Some(s) = &pb.schedule {
        let m_idx = if s.mode.eq_ignore_ascii_case("script") {
            if s.escalate_to_ai { 1 } else { 2 }
        } else {
            0
        };
        (
            if s.cron.trim().is_empty() {
                "0 * * * *".to_string()
            } else {
                s.cron.clone()
            },
            m_idx,
            s.script_command.clone().unwrap_or_default(),
            s.enabled,
        )
    } else {
        ("0 * * * *".to_string(), 0, String::new(), true)
    };
    let preset_idx = SCHEDULE_PRESETS
        .iter()
        .position(|(_, e)| !e.is_empty() && *e == cron.trim())
        .unwrap_or(SCHEDULE_PRESETS.len() - 1);
    Overlay::PlaybookSchedule {
        playbook_id: pb.id.clone(),
        playbook_name: pb.name.clone(),
        preset_idx,
        field: 0,
        cron,
        mode_idx,
        script,
        enabled,
    }
}

fn parse_question_request(request_id: &str, data: &Value) -> Option<PendingQuestion> {
    let args = data
        .get("args")
        .or_else(|| data.get("Args"))
        .or_else(|| data.get("arguments"))
        .or_else(|| data.get("Arguments"))?;
    let raw_questions = args
        .get("questions")
        .or_else(|| args.get("Questions"))
        .and_then(Value::as_array)?;
    let mut items = Vec::with_capacity(raw_questions.len());
    for q in raw_questions {
        let prompt = q
            .get("question")
            .or_else(|| q.get("Question"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())?
            .to_string();
        let header = q
            .get("header")
            .or_else(|| q.get("Header"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let multiple = q
            .get("multiple")
            .or_else(|| q.get("Multiple"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let options = q
            .get("options")
            .or_else(|| q.get("Options"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|o| {
                        if let Some(s) = o.as_str() {
                            let clean = s.trim();
                            return (!clean.is_empty()).then(|| QuestionOption {
                                label: clean.to_string(),
                                description: String::new(),
                            });
                        }
                        let label = o
                            .get("label")
                            .or_else(|| o.get("Label"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())?
                            .to_string();
                        let description = o
                            .get("description")
                            .or_else(|| o.get("Description"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        Some(QuestionOption { label, description })
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        items.push(QuestionItem {
            header,
            prompt,
            options,
            multiple,
        });
    }
    if items.is_empty() {
        return None;
    }
    let count = items.len();
    Some(PendingQuestion {
        request_id: request_id.to_string(),
        items,
        current_idx: 0,
        cursor_opt: 0,
        selections: vec![Vec::new(); count],
        custom_text: vec![String::new(); count],
    })
}

/// Formats answers identically to AjelixCode Desktop (`src/composables/useQuestions.js`):
/// one `"question"="answer"` line per question.
fn format_question_answers(pq: &PendingQuestion) -> String {
    pq.items
        .iter()
        .enumerate()
        .map(|(idx, q)| {
            let picks = pq.selections.get(idx).cloned().unwrap_or_default();
            let custom = pq
                .custom_text
                .get(idx)
                .map(|s| s.trim())
                .unwrap_or("");
            let answer = if !q.multiple && !custom.is_empty() {
                custom.to_string()
            } else {
                let joined_picks = picks.join(", ");
                match (joined_picks.is_empty(), custom.is_empty()) {
                    (false, false) => format!("{joined_picks} / {custom}"),
                    (false, true) => joined_picks,
                    (true, false) => custom.to_string(),
                    (true, true) => "Unanswered".to_string(),
                }
            };
            format!("\"{}\"=\"{}\"", q.prompt, answer)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn summarize_question_answers(pq: &PendingQuestion) -> String {
    pq.items
        .iter()
        .enumerate()
        .filter_map(|(idx, q)| {
            let picks = pq.selections.get(idx).cloned().unwrap_or_default();
            let custom = pq
                .custom_text
                .get(idx)
                .map(|s| s.trim())
                .unwrap_or("");
            let ans = if !q.multiple && !custom.is_empty() {
                custom.to_string()
            } else {
                let joined = picks.join(", ");
                match (joined.is_empty(), custom.is_empty()) {
                    (false, false) => format!("{joined} / {custom}"),
                    (false, true) => joined,
                    (true, false) => custom.to_string(),
                    (true, true) => String::new(),
                }
            };
            (!ans.is_empty()).then_some(ans)
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

fn find_active_at_token(input: &str, cursor_char: usize) -> Option<usize> {
    let chars: Vec<char> = input.chars().take(cursor_char).collect();
    let mut i = chars.len();
    while i > 0 {
        i -= 1;
        let c = chars[i];
        if c == '@' {
            if i == 0 || chars[i - 1].is_whitespace() {
                return Some(i);
            }
            return None;
        }
        if c.is_whitespace() {
            return None;
        }
    }
    None
}

fn fuzzy_match(haystack: &str, needle: &str) -> bool {
    if haystack.contains(needle) {
        return true;
    }
    let mut chars = needle.chars();
    let mut cur = match chars.next() {
        Some(c) => c,
        None => return true,
    };
    for h in haystack.chars() {
        if h == cur {
            cur = match chars.next() {
                Some(c) => c,
                None => return true,
            };
        }
    }
    false
}

fn resolve_initial_agent(
    agents: &[AgentDefinition],
    requested: Option<&str>,
) -> (Option<String>, String) {
    if let Some(req) = requested {
        if let Some(found) = agents
            .iter()
            .find(|a| a.id.eq_ignore_ascii_case(req) || a.name.eq_ignore_ascii_case(req))
        {
            return (Some(found.id.clone()), found.name.clone());
        }
    }
    (None, "General".to_string())
}

fn summarize_tool_args(tool: &str, args: Option<&Value>, workspace_root: &str) -> String {
    let Some(v) = args else {
        return String::new();
    };
    let parsed: Value = match v {
        Value::String(s) => serde_json::from_str(s).unwrap_or(Value::Null),
        other => other.clone(),
    };
    if tool == "todo_write" {
        if let Some(arr) = parsed.get("todos").and_then(Value::as_array) {
            let done = arr
                .iter()
                .filter(|t| t.get("status").and_then(Value::as_str) == Some("completed"))
                .count();
            return format!("{done}/{} completed", arr.len());
        }
    }
    let pick = |k: &str| parsed.get(k).and_then(Value::as_str).map(str::to_string);
    let mut raw = pick("path")
        .or_else(|| pick("file_path"))
        .or_else(|| pick("command"))
        .or_else(|| pick("description"))
        .or_else(|| pick("pattern"))
        .or_else(|| pick("query"))
        .or_else(|| pick("url"))
        .or_else(|| pick("glob"))
        .unwrap_or_default();
    if tool == "subagent"
        && parsed.get("isolation").and_then(Value::as_str) == Some("worktree")
    {
        raw.push_str(" [worktree]");
    }
    let first_line = raw.lines().next().unwrap_or("").trim();
    if first_line.is_empty() {
        let _ = tool;
        return String::new();
    }
    // Strip current workspace root prefix from file paths for crisp readability.
    let norm_root = workspace_root.trim_end_matches(['/', '\\']);
    let shortened = if !norm_root.is_empty() && first_line.starts_with(norm_root) {
        let rest = first_line[norm_root.len()..].trim_start_matches(['/', '\\']);
        if rest.is_empty() { "." } else { rest }
    } else {
        first_line
    };
    if shortened.chars().count() > 220 {
        let short: String = shortened.chars().take(219).collect();
        format!("{short}…")
    } else {
        shortened.to_string()
    }
}

fn char_to_byte_idx(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or(s.len())
}

async fn run_local_shell(
    command: &str,
    cwd: &std::path::Path,
) -> std::result::Result<(bool, String), String> {
    #[cfg(windows)]
    let mut cmd = {
        let mut c = tokio::process::Command::new("powershell");
        c.args(["-NoProfile", "-NonInteractive", "-Command", command]);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = tokio::process::Command::new("sh");
        c.args(["-c", command]);
        c
    };
    let out = cmd
        .current_dir(cwd)
        .output()
        .await
        .map_err(|e| e.to_string())?;
    let mut combined = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr);
    if !stderr.trim().is_empty() {
        if !combined.is_empty() && !combined.ends_with('\n') {
            combined.push('\n');
        }
        combined.push_str(&stderr);
    }
    Ok((out.status.success(), combined.trim_end().to_string()))
}

fn extract_last_code_block(markdown: &str) -> Option<&str> {
    let mut last: Option<&str> = None;
    let mut rest = markdown;
    while let Some(start) = rest.find("```") {
        let after_fence = &rest[start + 3..];
        let body_start = after_fence.find('\n').map(|i| i + 1).unwrap_or(0);
        let body = &after_fence[body_start..];
        if let Some(end) = body.find("```") {
            last = Some(body[..end].trim_end());
            rest = &body[end + 3..];
        } else {
            break;
        }
    }
    last
}

fn copy_to_clipboard(text: &str) -> std::result::Result<(), String> {
    use std::process::{Command, Stdio};
    #[cfg(windows)]
    let mut child = Command::new("clip")
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    #[cfg(target_os = "macos")]
    let mut child = Command::new("pbcopy")
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let spawned = Command::new("wl-copy")
            .stdin(Stdio::piped())
            .spawn()
            .or_else(|_| {
                Command::new("xclip")
                    .args(["-selection", "clipboard"])
                    .stdin(Stdio::piped())
                    .spawn()
            });
        match spawned {
            Ok(mut child) => {
                if let Some(mut stdin) = child.stdin.take() {
                    stdin.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
                }
                let status = child.wait().map_err(|e| e.to_string())?;
                if status.success() {
                    return Ok(());
                }
                crate::copy_via_osc52(text);
                return Ok(());
            }
            Err(_) => {
                crate::copy_via_osc52(text);
                return Ok(());
            }
        }
    }

    #[cfg(any(windows, target_os = "macos"))]
    {
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
        }
        let status = child.wait().map_err(|e| e.to_string())?;
        if status.success() {
            Ok(())
        } else {
            Err("clipboard command failed".to_string())
        }
    }
}

fn line_char_spans(input: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut start = 0usize;
    for seg in input.split('\n') {
        let len = seg.chars().count();
        spans.push((start, len));
        start += len + 1;
    }
    spans
}

fn find_cursor_row_col(lines: &[(usize, usize)], cursor: usize) -> Option<(usize, usize)> {
    for (idx, &(start, len)) in lines.iter().enumerate() {
        if cursor >= start && cursor <= start + len {
            return Some((idx, cursor - start));
        }
    }
    lines.last().map(|&(start, len)| (lines.len() - 1, len.max(cursor.saturating_sub(start))))
}

fn edit_in_external_editor(initial: &str) -> std::result::Result<Option<String>, String> {
    use std::process::Command;

    let tmp_path = std::env::temp_dir().join(format!("ajelix-prompt-{}.md", Uuid::new_v4()));
    std::fs::write(&tmp_path, initial).map_err(|e| format!("Could not write temp draft: {e}"))?;

    let configured = std::env::var("VISUAL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| std::env::var("EDITOR").ok().filter(|s| !s.trim().is_empty()));

    let status = if let Some(ed) = configured {
        let parts: Vec<&str> = ed.split_whitespace().collect();
        let (bin, extra_args) = parts
            .split_first()
            .ok_or_else(|| "Empty EDITOR variable".to_string())?;
        Command::new(bin)
            .args(extra_args)
            .arg(&tmp_path)
            .status()
            .map_err(|e| format!("Failed to launch '{bin}': {e}"))?
    } else {
        #[cfg(windows)]
        {
            Command::new("notepad")
                .arg(&tmp_path)
                .status()
                .map_err(|e| format!("Failed to launch editor: {e}"))?
        }
        #[cfg(not(windows))]
        {
            let mut launched = None;
            for candidate in ["nano", "vim", "vi"] {
                if let Ok(st) = Command::new(candidate).arg(&tmp_path).status() {
                    launched = Some(st);
                    break;
                }
            }
            launched.ok_or_else(|| "Set $EDITOR (e.g. export EDITOR=nano)".to_string())?
        }
    };

    let result = if status.success() {
        let raw = std::fs::read_to_string(&tmp_path)
            .map_err(|e| format!("Could not read edited draft: {e}"))?;
        let mut normalized = raw.replace("\r\n", "\n");
        if normalized.ends_with('\n') {
            normalized.pop();
        }
        Ok(Some(normalized))
    } else {
        Ok(None)
    };
    let _ = std::fs::remove_file(&tmp_path);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_proxy_args_questions_and_formats_desktop_parity_answers() {
        let payload = json!({
            "requestId": "req-42",
            "tool": "question",
            "args": {
                "questions": [
                    {
                        "header": "Color",
                        "question": "Which color?",
                        "options": [
                            {"label": "Red", "description": "Warm"},
                            {"label": "Green", "description": "Natural"},
                            {"label": "Blue", "description": "Cool"}
                        ]
                    },
                    {
                        "question": "Which modules?",
                        "multiple": true,
                        "options": [
                            {"label": "Auth"},
                            {"label": "Billing"}
                        ]
                    }
                ]
            }
        });

        let mut pq = parse_question_request("req-42", &payload).expect("parsed question request");
        assert_eq!(pq.items.len(), 2);
        assert_eq!(pq.items[0].header, "Color");
        assert_eq!(pq.items[0].options.len(), 3);
        assert!(!pq.items[0].multiple);
        assert!(pq.items[1].multiple);

        pq.selections[0] = vec!["Green".to_string()];
        pq.selections[1] = vec!["Auth".to_string(), "Billing".to_string()];
        pq.custom_text[1] = "CLI".to_string();

        assert_eq!(
            format_question_answers(&pq),
            "\"Which color?\"=\"Green\"\n\"Which modules?\"=\"Auth, Billing / CLI\""
        );
    }

    #[test]
    fn supports_open_ended_questions_with_empty_options_list() {
        let payload = json!({
            "requestId": "req-open",
            "tool": "question",
            "args": {
                "questions": [
                    {
                        "question": "What project name should we use?",
                        "options": []
                    }
                ]
            }
        });
        let mut pq = parse_question_request("req-open", &payload).expect("open-ended question");
        assert_eq!(pq.items[0].options.len(), 0);
        pq.custom_text[0] = "ajelix-core".to_string();
        assert_eq!(
            format_question_answers(&pq),
            "\"What project name should we use?\"=\"ajelix-core\""
        );
    }

    #[test]
    fn multiline_line_spans_track_trailing_newlines_and_column_navigation() {
        let spans = line_char_spans("first\nsecond\n");
        assert_eq!(spans, vec![(0, 5), (6, 6), (13, 0)]);
        assert_eq!(find_cursor_row_col(&spans, 0), Some((0, 0)));
        assert_eq!(find_cursor_row_col(&spans, 5), Some((0, 5)));
        assert_eq!(find_cursor_row_col(&spans, 8), Some((1, 2)));
        assert_eq!(find_cursor_row_col(&spans, 13), Some((2, 0)));
    }

    #[test]
    fn windows_key_burst_coalesces_multiline_and_bulk_pastes_without_delaying_single_keys() {
        let plain = |code: KeyCode| KeyEvent::new(code, KeyModifiers::NONE);

        // Single Enter submits as a real Key event (not Paste)
        let single_enter = vec![(plain(KeyCode::Enter), '\n')];
        assert_eq!(
            coalesce_windows_key_burst(single_enter),
            vec![Event::Key(plain(KeyCode::Enter))]
        );

        // Shift+Enter is not pasteable (handled directly as newline shortcut)
        let shift_enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT);
        assert_eq!(windows_pasteable_char(&shift_enter), None);

        // Esc is never pasteable
        assert_eq!(windows_pasteable_char(&plain(KeyCode::Esc)), None);

        // Multiline paste burst ("a\nb") -> single Event::Paste("a\nb")
        let multiline = vec![
            (plain(KeyCode::Char('a')), 'a'),
            (plain(KeyCode::Enter), '\n'),
            (plain(KeyCode::Char('b')), 'b'),
        ];
        assert_eq!(
            coalesce_windows_key_burst(multiline),
            vec![Event::Paste("a\nb".to_string())]
        );

        // Single-line URL/token paste burst (>= 6 chars queued at 0ms) -> Event::Paste
        let url: Vec<(KeyEvent, char)> = "https://ajelix.com"
            .chars()
            .map(|c| (plain(KeyCode::Char(c)), c))
            .collect();
        assert_eq!(
            coalesce_windows_key_burst(url),
            vec![Event::Paste("https://ajelix.com".to_string())]
        );
    }

    #[test]
    fn formats_compaction_token_deltas_and_elapsed_time_cleanly() {
        assert_eq!(format_token_count(850), "850");
        assert_eq!(format_token_count(68_420), "68.4k");
        assert_eq!(format_token_count(1_250_000), "1.2M");

        let (line, notice) = format_compaction_summary(24, 68_400, 11_200, Some(3.62));
        assert_eq!(
            line,
            "Compacted 24 messages · 68.4k → 11.2k tokens (-84%) in 3.6s."
        );
        assert_eq!(notice, "Compacted 68.4k → 11.2k (-84%)");
    }

    #[test]
    fn parses_reloaded_checkpoint_without_leaking_archived_observations_or_bash_dumps() {
        let raw = "[CONVERSATION SUMMARY]\n\
===SESSION_INTENT===\n\
Benchmark Prelude 9B KV cache accuracy\n\
===CURRENT_STATE===\n\
FP8 container running on :8019\n\
===FILES_EXAMINED===\n\
[None]\n\
===TECHNICAL_DETAILS===\n\
- bash: for i in $(seq 1 40); do curl http://127.0.0.1:8019; done\n\
- bash: docker logs prelude-ab-fp8 2>&1\n\
- Scaling factor verified at 1.0\n\
\n\
===ARCHIVED_OBSERVATIONS===\n\
- id=769da289-ef6a-471e-b812-198abd1109dd tool=bash bytes=46 target=\"cd /data\"\n\
- id=f4a17e78-bd51-4ab3-acab-bd1c38b3dac7 tool=bash bytes=5717 target=\"git diff\"\n";

        let (count, summary) = parse_checkpoint_display(raw);
        assert_eq!(count, 2);
        assert!(!summary.contains("ARCHIVED_OBSERVATIONS"));
        assert!(!summary.contains("769da289"));
        assert!(!summary.contains("bash: for i in"));
        assert!(summary.contains("Intent: Benchmark Prelude 9B KV cache accuracy"));
        assert!(summary.contains("State: FP8 container running on :8019"));
        assert!(summary.contains("Notes: Scaling factor verified at 1.0"));
    }
}
