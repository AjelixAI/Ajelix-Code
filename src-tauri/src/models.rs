use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

pub type JsonObject = Map<String, Value>;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomProviderConfig {
    #[serde(default)]
    pub enabled: bool,
    /// Preset identifier: "ollama" | "lmstudio" | "vllm" | "llamacpp" | "openrouter" | "custom"
    #[serde(default)]
    pub preset: String,
    /// OpenAI-compatible base URL, e.g. "http://localhost:11434/v1" or "https://openrouter.ai/api/v1"
    #[serde(default)]
    pub base_url: String,
    /// Default model ID (also used as fallback if the endpoint omits /models).
    #[serde(default)]
    pub default_model: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderEntry {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub preset: String,
    pub base_url: String,
    #[serde(default)]
    pub default_model: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub active_project_id: Option<String>,
    pub active_chat_id: Option<String>,
    pub default_agent_id: Option<String>,
    pub default_model: Option<String>,
    pub theme: Option<String>,
    /// Append `Co-Authored-By: Ajelix <noreply@ajelix.com>` to agent git commits.
    /// `None` (absent) defaults to `true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_co_author: Option<bool>,
    /// Context fill percentage at which auto-compaction triggers (50..=95).
    /// `None` (absent) defaults to `90`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_compaction_percent: Option<usize>,
    /// Show a desktop notification when an agent run finishes in the background.
    /// `None` (absent) defaults to `true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify_on_complete: Option<bool>,
    /// Show a small notification dot on the app taskbar/dock icon when finished.
    /// `None` (absent) defaults to `true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify_taskbar_badge: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub providers: Vec<ProviderEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_provider: Option<CustomProviderConfig>,
    #[serde(flatten)]
    pub extra: JsonObject,
}

impl Settings {
    pub fn git_co_author_enabled(&self) -> bool {
        self.git_co_author.unwrap_or(true)
    }

    pub fn auto_compaction_percent(&self) -> usize {
        self.auto_compaction_percent
            .unwrap_or(ajelix_agent::defaults::memory::COMPACTION_TRIGGER_PERCENT)
            .clamp(
                ajelix_agent::defaults::memory::COMPACTION_TRIGGER_MIN_PERCENT,
                ajelix_agent::defaults::memory::COMPACTION_TRIGGER_MAX_PERCENT,
            )
    }

    pub fn notify_on_complete_enabled(&self) -> bool {
        self.notify_on_complete.unwrap_or(true)
    }

    pub fn notify_taskbar_badge_enabled(&self) -> bool {
        self.notify_taskbar_badge.unwrap_or(true)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub id: String,
    pub name: String,
    pub path: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(flatten)]
    pub extra: JsonObject,
}

/// A workspace is an INSTRUCTION SCOPE, not a folder: it owns the agents,
/// skills, playbooks and knowledge that sessions inherit, plus workspace-wide
/// instructions. Projects (picked folders) live inside it; a session is one
/// conversation inside a project.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Workspace {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub instructions: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(flatten)]
    pub extra: JsonObject,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunState {
    Running,
    Completed,
    Failed,
    Cancelled,
}

impl RunState {
    pub fn is_terminal(self) -> bool {
        self != Self::Running
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSnapshot {
    pub run_id: String,
    pub state: RunState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunEvent {
    pub run_id: String,
    pub chat_id: String,
    pub event: String,
    pub data: String,
    pub sequence: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<RunState>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunDone {
    pub run_id: String,
    pub chat_id: String,
    pub sequence: String,
    pub state: RunState,
}

impl RunDone {
    pub fn from_event(event: &RunEvent) -> Option<Self> {
        Some(Self {
            run_id: event.run_id.clone(),
            chat_id: event.chat_id.clone(),
            sequence: event.sequence.clone(),
            state: event.state?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSummary {
    pub id: String,
    pub project_id: String,
    pub topic: String,
    pub agent_id: Option<String>,
    pub starred: bool,
    pub created_at: String,
    pub updated_at: String,
    pub last_message_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunSnapshot>,
    /// The chat that spawned this one, when this is a subagent's session.
    ///
    /// Without it a subagent chat is indistinguishable from a user chat, so the
    /// sidebar lists them as siblings and a long session fills with children
    /// nobody asked to see. The link is what lets the UI nest them under their
    /// parent, and it is also how a stale child gets cleaned up with its parent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_chat_id: Option<String>,
    /// Transient excerpt from the best matching message when returned by a
    /// search query (`chats_list` / `chats_list_all`). Never persisted on disk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub match_snippet: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessage {
    pub id: String,
    pub role: String,
    pub content: String,
    pub parent_message_id: Option<String>,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatHistory {
    #[serde(rename = "chat")]
    pub summary: ChatSummary,
    pub messages: Vec<ChatMessage>,
    pub updates: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BootstrapState {
    pub settings: Settings,
    pub projects: Vec<Project>,
    pub active_project: Option<Project>,
    pub active_chat: Option<ChatSummary>,
    /// The instruction scope (agents, skills, playbooks, instructions) that
    /// every project in this app-data root inherits.
    pub workspace: Workspace,
    /// The user's home directory, so the UI can render `~/code/repo` instead of
    /// an absolute path that overflows the sidebar. Resolved natively (Windows
    /// and POSIX differ); empty when it cannot be determined.
    #[serde(default)]
    pub home_dir: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TodoItem {
    pub id: String,
    pub content: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_form: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Skill {
    #[serde(default)]
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub content: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(flatten)]
    pub extra: JsonObject,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentDefinition {
    #[serde(default)]
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub instructions: String,
    pub model: Option<String>,
    #[serde(default)]
    pub skill_ids: Vec<String>,
    /// Plugins this agent may use.
    ///
    /// A plugin is ONE capability: selecting `remotion` grants every skill the
    /// bundle ships, without the agent listing fourteen skill ids. Resolved at
    /// run time from the live bundle — never copied into `skill_ids` — so a
    /// plugin update or removal cannot leave a stale grant behind.
    ///
    /// Absent/empty keeps the historical meaning: no plugin scoping, so every
    /// enabled and non-disabled bundle is available.
    #[serde(default)]
    pub plugin_ids: Vec<String>,
    #[serde(default)]
    pub mcp_ids: Vec<String>,
    #[serde(default)]
    pub playbook_ids: Vec<String>,
    /// LEGACY allowlist. Still read (an agent's saved list is shown in the
    /// editor) but no longer authoritative: entitlement is opt-OUT via
    /// `disabled_tools`. Kept so existing definitions parse unchanged.
    #[serde(default)]
    pub tools: Option<Vec<String>>,
    /// Tools this agent must NOT call.
    ///
    /// The reverse of the old allowlist, and the reason for the change: an
    /// allowlist makes every NEW tool invisible until a hand-maintained
    /// migration list is updated, which silently denied `web_search`, `ocr`,
    /// `transcribe` and `memory` to every agent saved before they shipped.
    /// Opt-out means a new tool works everywhere the moment it is registered.
    #[serde(default)]
    pub disabled_tools: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(flatten)]
    pub extra: JsonObject,
}

impl AgentDefinition {
    /// True when the agent replaces the built-in system prompt with its own
    /// `instructions` (`promptMode: "custom"`). Workspace and repository
    /// instructions are still appended when present.
    pub fn is_custom_prompt(&self) -> bool {
        self.extra
            .get("promptMode")
            .and_then(|value| value.as_str())
            .is_some_and(|mode| mode.eq_ignore_ascii_case("custom"))
    }

    pub fn temperature(&self) -> Option<f64> {
        self.extra
            .get("temperature")
            .and_then(|value| value.as_f64())
            .filter(|v| v.is_finite() && (0.0..=2.0).contains(v))
    }

    pub fn top_p(&self) -> Option<f64> {
        self.extra
            .get("topP")
            .and_then(|value| value.as_f64())
            .filter(|v| v.is_finite() && *v > 0.0 && *v <= 1.0)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretRef {
    pub secret_ref: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum McpTransport {
    Stdio,
    StreamableHttp,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpManifest {
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub transport: McpTransport,
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, SecretRef>,
    pub cwd: Option<String>,
    pub url: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, SecretRef>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(flatten)]
    pub extra: JsonObject,
}

fn default_schedule_mode() -> String {
    "agent".to_owned()
}

fn default_notify_policy() -> String {
    "on_significant".to_owned()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybookSchedule {
    #[serde(default)]
    pub enabled: bool,
    /// Standard 5-field cron expression in local system time, e.g. "0 * * * *".
    #[serde(default)]
    pub cron: String,
    /// Execution mode: "agent" | "script".
    #[serde(default = "default_schedule_mode")]
    pub mode: String,
    /// Shell command executed first when `mode == "script"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_command: Option<String>,
    /// When `mode == "script"`, hand non-empty output or non-zero exit to the AI playbook.
    #[serde(default)]
    pub escalate_to_ai: bool,
    /// Bound project ID (working directory + inherited tool/shell permissions).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// Optional agent ID/key to run this playbook with (defaults to General agent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// Optional model override for scheduled runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Notification policy: "on_significant" | "always" | "on_error" | "never".
    #[serde(default = "default_notify_policy")]
    pub notify_policy: String,
    /// If the machine was asleep across a scheduled tick, run once on wake.
    #[serde(default)]
    pub run_on_missed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_status: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybookRunRecord {
    pub id: String,
    pub playbook_id: String,
    pub playbook_name: String,
    pub trigger: String,
    pub mode: String,
    pub started_at: String,
    pub finished_at: String,
    pub duration_ms: u64,
    pub status: String,
    pub notified: bool,
    #[serde(default)]
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Playbook {
    #[serde(default)]
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<PlaybookSchedule>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(flatten)]
    pub extra: JsonObject,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeBase {
    #[serde(default)]
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(flatten)]
    pub extra: JsonObject,
}

fn default_true() -> bool {
    true
}
