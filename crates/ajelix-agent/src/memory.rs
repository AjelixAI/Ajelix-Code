//! Message persistence, branch/history resolution, context preparation,
//! summarizing compaction, and hard input-budget enforcement.

use crate::context::AgentRunContext;
use crate::defaults;
use crate::message::{AgentContent, AgentMessage, AgentToolCall};
use crate::provider::AIProvider;
use crate::tokenizer::Tokenizer;
use crate::tools::ToolMetadata;
use crate::{AgentError, CancellationToken, Result};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::Arc;
use tokio::sync::{Mutex, MutexGuard};
use uuid::Uuid;

#[async_trait]
pub trait MessageStore: Send + Sync {
    /// Full UI history, optionally restricted to the newest `limit` rows.
    async fn get_history(
        &self,
        user_id: &str,
        chat_id: Uuid,
        limit: Option<usize>,
        cancellation: CancellationToken,
    ) -> Result<Vec<AgentMessage>>;

    /// Latest checkpoint (inclusive) and all following rows, or full history.
    async fn get_history_for_model(
        &self,
        user_id: &str,
        chat_id: Uuid,
        cancellation: CancellationToken,
    ) -> Result<Vec<AgentMessage>>;

    async fn save_messages(
        &self,
        user_id: &str,
        chat_id: Uuid,
        messages: Vec<AgentMessage>,
        cancellation: CancellationToken,
    ) -> Result<()>;

    async fn delete_chat(
        &self,
        user_id: &str,
        chat_id: Uuid,
        cancellation: CancellationToken,
    ) -> Result<()>;
}

/// Thread-safe append-only store suitable for development, tests, and hosts
/// that provide their own durability elsewhere. Tokenization is a separate
/// utility; the store owns an instance only for its display-token metric.
pub struct InMemoryMessageStore {
    messages: Mutex<HashMap<(String, Uuid), Vec<AgentMessage>>>,
    tokenizer: Tokenizer,
}

impl InMemoryMessageStore {
    pub fn new(tokenizer: Tokenizer) -> Self {
        Self {
            messages: Mutex::new(HashMap::new()),
            tokenizer,
        }
    }

    async fn lock(
        &self,
        cancellation: &CancellationToken,
    ) -> Result<MutexGuard<'_, HashMap<(String, Uuid), Vec<AgentMessage>>>> {
        if cancellation.is_cancelled() {
            return Err(AgentError::cancelled());
        }
        tokio::select! {
            _ = cancellation.cancelled() => Err(AgentError::cancelled()),
            guard = self.messages.lock() => Ok(guard),
        }
    }

    pub fn count_tokens(&self, content: &str) -> u64 {
        if content.is_empty() {
            0
        } else {
            self.tokenizer.count(content) as u64
        }
    }

    /// Display/metric count retained from the SDK. Budget decisions instead
    /// serialize the complete messages through [`Tokenizer::count_messages`].
    pub async fn get_token_count(
        &self,
        user_id: &str,
        chat_id: Uuid,
        cancellation: CancellationToken,
    ) -> Result<u64> {
        let history = self
            .get_history(user_id, chat_id, None, cancellation)
            .await?;
        let text = history
            .iter()
            .map(|message| message.content_as_display_text().unwrap_or_default())
            .collect::<Vec<_>>()
            .join("\n");
        Ok(self.count_tokens(&text))
    }
}

impl Default for InMemoryMessageStore {
    fn default() -> Self {
        Self::new(Tokenizer::default())
    }
}

#[async_trait]
impl MessageStore for InMemoryMessageStore {
    async fn get_history(
        &self,
        user_id: &str,
        chat_id: Uuid,
        limit: Option<usize>,
        cancellation: CancellationToken,
    ) -> Result<Vec<AgentMessage>> {
        let store = self.lock(&cancellation).await?;
        let Some(messages) = store.get(&(user_id.to_owned(), chat_id)) else {
            return Ok(Vec::new());
        };
        let start = limit.map_or(0, |limit| messages.len().saturating_sub(limit));
        Ok(messages[start..].to_vec())
    }

    async fn get_history_for_model(
        &self,
        user_id: &str,
        chat_id: Uuid,
        cancellation: CancellationToken,
    ) -> Result<Vec<AgentMessage>> {
        let store = self.lock(&cancellation).await?;
        let Some(messages) = store.get(&(user_id.to_owned(), chat_id)) else {
            return Ok(Vec::new());
        };
        let start = messages
            .iter()
            .rposition(|message| message.is_checkpoint == Some(true))
            .unwrap_or(0);
        Ok(messages[start..].to_vec())
    }

    async fn save_messages(
        &self,
        user_id: &str,
        chat_id: Uuid,
        messages: Vec<AgentMessage>,
        cancellation: CancellationToken,
    ) -> Result<()> {
        let mut store = self.lock(&cancellation).await?;
        store
            .entry((user_id.to_owned(), chat_id))
            .or_default()
            .extend(messages);
        Ok(())
    }

    async fn delete_chat(
        &self,
        user_id: &str,
        chat_id: Uuid,
        cancellation: CancellationToken,
    ) -> Result<()> {
        self.lock(&cancellation)
            .await?
            .remove(&(user_id.to_owned(), chat_id));
        Ok(())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchResolution {
    pub messages: Vec<AgentMessage>,
    pub tip_message_id: Option<Uuid>,
    pub started_from_checkpoint: bool,
    pub total_branch_messages: usize,
}

pub struct BranchResolver {
    store: Arc<dyn MessageStore>,
}

impl BranchResolver {
    pub fn new(store: Arc<dyn MessageStore>) -> Self {
        Self { store }
    }

    pub async fn resolve(
        &self,
        user_id: &str,
        chat_id: Uuid,
        edited_message_id: Option<Uuid>,
        cancellation: CancellationToken,
    ) -> Result<BranchResolution> {
        let all = self
            .store
            .get_history(user_id, chat_id, None, cancellation)
            .await?;
        if all.is_empty() {
            return Ok(BranchResolution::default());
        }

        let mut path = if let Some(target) = edited_message_id {
            Self::walk_edge_path(&all, target)
        } else {
            // max_by_key selects the last stored row when timestamps tie.
            let newest = all
                .iter()
                .max_by_key(|message| message.created_at)
                .expect("nonempty history");
            if newest.parent_message_id.is_none() {
                let mut chronological = all.clone();
                chronological.sort_by_key(|message| message.created_at);
                chronological
            } else {
                Self::walk_edge_path(&all, newest.id)
            }
        };

        let total_branch_messages = path.len();
        let checkpoint = path
            .iter()
            .rposition(|message| message.is_checkpoint == Some(true));
        let started_from_checkpoint = checkpoint.is_some();
        if let Some(index) = checkpoint {
            path = path.split_off(index);
        }
        let tip_message_id = path.last().map(|message| message.id);

        Ok(BranchResolution {
            messages: path,
            tip_message_id,
            started_from_checkpoint,
            total_branch_messages,
        })
    }

    fn walk_edge_path(all: &[AgentMessage], start_row_id: Uuid) -> Vec<AgentMessage> {
        let by_id = all
            .iter()
            .map(|message| (message.id, message))
            .collect::<HashMap<_, _>>();
        let Some(start) = by_id.get(&start_row_id).copied() else {
            let mut chronological = all.to_vec();
            chronological.sort_by_key(|message| message.created_at);
            return chronological;
        };

        let mut chain = Vec::new();
        let mut visited = HashSet::new();
        let mut current = Some(start);
        while let Some(message) = current {
            if !visited.insert(message.id) {
                break;
            }
            chain.push(message);
            let Some(parent_id) = message.parent_message_id else {
                break;
            };
            let Some(parent) = by_id.get(&parent_id).copied() else {
                // Missing parent: fail soft and retain the reachable tail.
                break;
            };
            // A versioned resend replaces its unversioned slot root. Skip the
            // root row and continue from its parent so only the selected version
            // and earlier turns enter the model prompt.
            if message.role == "user"
                && message.version.is_some()
                && parent.role == "user"
                && parent.version.is_none()
            {
                let Some(above_id) = parent.parent_message_id else {
                    break;
                };
                let Some(above) = by_id.get(&above_id).copied() else {
                    break;
                };
                current = Some(above);
                continue;
            }
            current = Some(parent);
        }

        // Legacy multi-root chats: earlier parentless user threads and their
        // run children belong to the visible history of a later root.
        let oldest_chain_user = chain
            .iter()
            .filter(|message| message.role == "user")
            .min_by_key(|message| message.created_at)
            .copied();
        if let Some(oldest) = oldest_chain_user {
            if oldest.parent_message_id.is_none() {
                let mut earlier_roots = all
                    .iter()
                    .filter(|message| {
                        message.role == "user"
                            && message.parent_message_id.is_none()
                            && message.created_at < oldest.created_at
                    })
                    .collect::<Vec<_>>();
                earlier_roots.sort_by_key(|message| message.created_at);
                for root in earlier_roots {
                    if visited.insert(root.id) {
                        chain.push(root);
                    }
                }
            }
        }

        // A retry starts at the unversioned slot root even though a version
        // sibling supersedes it. Drop that root before folding run rows so its
        // question and answer are not stacked beside the retry branch.
        let replaced_root = chain.first().is_some_and(|root| {
            root.role == "user"
                && root.version.is_none()
                && all.iter().any(|message| {
                    message.role == "user"
                        && message.version.is_some()
                        && message.parent_message_id == Some(root.id)
                })
        });
        if replaced_root {
            chain.remove(0);
        }

        let chain_user_ids = chain
            .iter()
            .filter(|message| message.role == "user")
            .map(|message| message.id)
            .collect::<HashSet<_>>();
        let mut path = chain;
        for message in all {
            if message.role != "user"
                && message
                    .parent_message_id
                    .is_some_and(|parent| chain_user_ids.contains(&parent))
                && visited.insert(message.id)
            {
                path.push(message);
            }
        }
        path.sort_by_key(|message| message.created_at);
        path.into_iter().cloned().collect()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextEnvelope {
    pub system_prompt: Option<String>,
    pub messages: Vec<AgentMessage>,
    pub tools: Vec<ToolMetadata>,
    pub metadata: BTreeMap<String, Value>,
    pub estimated_tokens: u64,
    pub requires_compaction: bool,
}

#[async_trait]
pub trait ContextProvider: Send + Sync {
    fn name(&self) -> &str;
    fn priority(&self) -> i32;

    async fn enrich(
        &self,
        envelope: ContextEnvelope,
        context: &AgentRunContext,
        cancellation: CancellationToken,
    ) -> Result<ContextEnvelope>;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionResult {
    pub was_compacted: bool,
    pub compacted_messages: Vec<AgentMessage>,
    pub summary: Option<MessageSummary>,
    pub tokens_saved: i64,
    pub original_token_count: u64,
    pub compacted_token_count: u64,
}

impl CompactionResult {
    pub fn no_compaction_needed() -> Self {
        Self {
            was_compacted: false,
            compacted_messages: Vec::new(),
            summary: None,
            tokens_saved: 0,
            original_token_count: 0,
            compacted_token_count: 0,
        }
    }

    pub fn success(
        compacted_messages: Vec<AgentMessage>,
        summary: MessageSummary,
        tokens_saved: i64,
        original_token_count: u64,
        compacted_token_count: u64,
    ) -> Self {
        Self {
            was_compacted: true,
            compacted_messages,
            summary: Some(summary),
            tokens_saved,
            original_token_count,
            compacted_token_count,
        }
    }
}

impl Default for CompactionResult {
    fn default() -> Self {
        Self::no_compaction_needed()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageSummary {
    #[serde(default)]
    pub session_intent: String,
    #[serde(default)]
    pub current_state: String,
    #[serde(default)]
    pub files_modified: Vec<String>,
    #[serde(default)]
    pub files_examined: Vec<String>,
    #[serde(default)]
    pub key_decisions: Vec<String>,
    #[serde(default)]
    pub pending_tasks: Vec<String>,
    #[serde(default)]
    pub errors_resolved: Vec<String>,
    #[serde(default)]
    pub technical_details: Vec<String>,
    #[serde(default = "Utc::now")]
    pub created_at: DateTime<Utc>,
    #[serde(default = "Uuid::new_v4")]
    pub message_id: Uuid,
}

impl Default for MessageSummary {
    fn default() -> Self {
        Self {
            session_intent: String::new(),
            current_state: String::new(),
            files_modified: Vec::new(),
            files_examined: Vec::new(),
            key_decisions: Vec::new(),
            pending_tasks: Vec::new(),
            errors_resolved: Vec::new(),
            technical_details: Vec::new(),
            created_at: Utc::now(),
            message_id: Uuid::new_v4(),
        }
    }
}

impl MessageSummary {
    pub fn to_formatted_string(&self) -> String {
        fn section(output: &mut String, name: &str, value: &str) {
            let _ = writeln!(output, "\n==={name}===");
            let _ = writeln!(
                output,
                "{}",
                if value.is_empty() { "[None]" } else { value }
            );
        }
        fn list_section(output: &mut String, name: &str, values: &[String]) {
            let rendered = if values.is_empty() {
                "[None]".to_owned()
            } else {
                values
                    .iter()
                    .map(|value| format!("- {value}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            section(output, name, &rendered);
        }

        let mut output = String::new();
        let _ = writeln!(output, "===SESSION_INTENT===");
        let _ = writeln!(
            output,
            "{}",
            if self.session_intent.is_empty() {
                "[None]"
            } else {
                &self.session_intent
            }
        );
        section(&mut output, "CURRENT_STATE", &self.current_state);
        list_section(&mut output, "FILES_MODIFIED", &self.files_modified);
        list_section(&mut output, "FILES_EXAMINED", &self.files_examined);
        list_section(&mut output, "KEY_DECISIONS", &self.key_decisions);
        list_section(&mut output, "PENDING_TASKS", &self.pending_tasks);
        list_section(&mut output, "ERRORS_RESOLVED", &self.errors_resolved);
        list_section(&mut output, "TECHNICAL_DETAILS", &self.technical_details);
        output
    }
}

#[async_trait]
pub trait ContextCompactor: Send + Sync {
    fn reserved_tokens(&self) -> usize {
        defaults::memory::RESERVED_TOKENS
    }
    fn protected_recent_tokens(&self) -> usize {
        defaults::memory::PROTECTED_RECENT_MESSAGES
    }

    async fn compact_if_needed(
        &self,
        messages: &mut [AgentMessage],
        current_tokens: u64,
        max_tokens: u64,
        context: &AgentRunContext,
        cancellation: CancellationToken,
    ) -> Result<CompactionResult>;

    async fn force_compact(
        &self,
        messages: &[AgentMessage],
        context: &AgentRunContext,
        cancellation: CancellationToken,
    ) -> Result<CompactionResult>;

    async fn generate_summary(
        &self,
        messages: &[AgentMessage],
        context: &AgentRunContext,
        cancellation: CancellationToken,
    ) -> Result<MessageSummary>;
}

/// Deterministic addressable compaction (ARC) with optional token-budgeted
/// recent-tail protection and rolling LLM handoff summarization. Durable
/// observations stay in the message store while the active prompt keeps
/// informative citations and a verbatim recent tail.
pub struct SummarizingContextCompactor {
    message_store: Arc<dyn MessageStore>,
    tokenizer: Tokenizer,
    /// When > 0, protect up to this many recent tokens verbatim (capped to 40%
    /// of the model's context window) instead of only `PROTECTED_RECENT_MESSAGES`.
    protected_recent_tokens: usize,
    /// Optional active provider used to synthesize a rolling structured handoff
    /// during full checkpoint compaction (falls back deterministically on error).
    summarizer: Option<Arc<dyn AIProvider>>,
}

impl SummarizingContextCompactor {
    pub fn new(message_store: Arc<dyn MessageStore>) -> Self {
        Self::with_tokenizer(message_store, Tokenizer::default())
    }

    pub fn with_tokenizer(message_store: Arc<dyn MessageStore>, tokenizer: Tokenizer) -> Self {
        Self {
            message_store,
            tokenizer,
            protected_recent_tokens: 0,
            summarizer: None,
        }
    }

    /// Protect up to `tokens` of the newest conversation verbatim during both
    /// in-place observation folding and checkpoint compaction.
    pub fn with_protected_recent_tokens(mut self, tokens: usize) -> Self {
        self.protected_recent_tokens = tokens;
        self
    }

    /// Attach the active provider for rolling structured summarization during
    /// checkpoint compaction, with automatic deterministic fallback.
    pub fn with_summarizer(mut self, provider: Arc<dyn AIProvider>) -> Self {
        self.summarizer = Some(provider);
        self
    }

    pub fn reserved_tokens(&self) -> usize {
        defaults::memory::RESERVED_TOKENS
    }
    pub fn protected_recent_tokens(&self) -> usize {
        if self.protected_recent_tokens > 0 {
            self.protected_recent_tokens
        } else {
            defaults::memory::PROTECTED_RECENT_MESSAGES
        }
    }

    pub async fn compact_if_needed(
        &self,
        messages: &mut [AgentMessage],
        mut current_tokens: u64,
        max_tokens: u64,
        context: &AgentRunContext,
        cancellation: CancellationToken,
    ) -> Result<CompactionResult> {
        let pruned = self.prune_old_tool_outputs(messages, context);
        if pruned {
            current_tokens = self.tokenizer.count_messages(messages) as u64;
        }

        let trigger_at = compaction_trigger_tokens_at(max_tokens, context.auto_compaction_percent);
        if current_tokens < trigger_at {
            return Ok(if pruned {
                CompactionResult::success(
                    messages.to_vec(),
                    MessageSummary {
                        session_intent: "Pruned tool outputs".to_owned(),
                        ..MessageSummary::default()
                    },
                    0,
                    current_tokens,
                    current_tokens,
                )
            } else {
                CompactionResult::no_compaction_needed()
            });
        }
        self.force_compact(messages, context, cancellation).await
    }

    fn prune_old_tool_outputs(
        &self,
        messages: &mut [AgentMessage],
        context: &AgentRunContext,
    ) -> bool {
        const DEFAULT_PRUNE_PROTECT_TOKENS: usize = 40_000;
        const PRUNE_MINIMUM_FREE: usize = 20_000;

        let protect_tokens = if self.protected_recent_tokens > 0 {
            let cap = if context.max_context_tokens > 0 {
                let usable = input_budget_tokens(context, 4_000);
                ((usable as u128 * 35) / 100) as usize
            } else {
                self.protected_recent_tokens
            };
            self.protected_recent_tokens.min(cap.max(4_000))
        } else {
            DEFAULT_PRUNE_PROTECT_TOKENS
        };

        let call_targets = Self::tool_call_targets(messages);

        let mut accumulated = 0usize;
        let mut candidates = Vec::new();
        let mut freeable = 0usize;
        for (index, message) in messages.iter().enumerate().rev() {
            if message.role != "tool" {
                continue;
            }
            let Some(content) = message.content_as_display_text() else {
                continue;
            };
            if content.is_empty() || content.starts_with("[Archived tool output") {
                continue;
            }
            if message
                .name
                .as_deref()
                .is_some_and(|name| name.eq_ignore_ascii_case("skill"))
            {
                continue;
            }
            let estimate = content.chars().count() / defaults::tokenizer::FALLBACK_CHARS_PER_TOKEN;
            accumulated = accumulated.saturating_add(estimate);
            if accumulated > protect_tokens {
                candidates.push(index);
                freeable = freeable.saturating_add(estimate);
            }
        }
        if freeable < PRUNE_MINIMUM_FREE || candidates.is_empty() {
            return false;
        }

        for index in candidates {
            let old = &messages[index];
            let tool = old.name.as_deref().unwrap_or("tool");
            let original = old.content_as_display_text().unwrap_or_default();
            let target = old
                .tool_call_id
                .as_deref()
                .and_then(|id| call_targets.get(id))
                .map(String::as_str);
            let preview = Self::observation_preview(tool, &original, 140);
            let mut meta = format!("id={} tool={tool}", old.id);
            if let Some(target) = target.filter(|t| !t.is_empty()) {
                let _ = write!(meta, " target=\"{target}\"");
            }
            let _ = write!(meta, " chars={}", original.chars().count());
            let stub = if preview.is_empty() {
                format!(
                    "[Archived tool output {meta}. Call the recall tool with id=\"{}\" to retrieve the original observation.]",
                    old.id
                )
            } else {
                format!(
                    "[Archived tool output {meta} | preview: \"{preview}\". Call the recall tool with id=\"{}\" to retrieve the original observation.]",
                    old.id
                )
            };
            let mut replacement = AgentMessage::new(old.role.clone(), stub);
            replacement.id = old.id;
            replacement.tool_call_id = old.tool_call_id.clone();
            replacement.name = old.name.clone();
            replacement.model = old.model.clone();
            replacement.created_at = old.created_at;
            replacement.is_checkpoint = old.is_checkpoint;
            replacement.parent_message_id = old.parent_message_id;
            messages[index] = replacement;
        }
        true
    }

    pub async fn force_compact(
        &self,
        messages: &[AgentMessage],
        context: &AgentRunContext,
        cancellation: CancellationToken,
    ) -> Result<CompactionResult> {
        if messages.len() <= defaults::memory::PROTECTED_RECENT_MESSAGES + 1 {
            return Ok(CompactionResult::no_compaction_needed());
        }

        let system_messages = messages
            .iter()
            .filter(|message| message.role == "system")
            .cloned()
            .collect::<Vec<_>>();
        let non_system = messages
            .iter()
            .filter(|message| message.role != "system")
            .cloned()
            .collect::<Vec<_>>();
        let raw_split = self.choose_split_index(&non_system, context);
        let split = Self::adjust_split_for_tool_call_groups(&non_system, raw_split);
        if split == 0 {
            return Ok(CompactionResult::no_compaction_needed());
        }

        let compactable = &non_system[..split];
        let protected = &non_system[split..];
        let summary = self
            .generate_summary(compactable, context, cancellation.clone())
            .await?;

        let call_targets = Self::tool_call_targets(compactable);
        let mut observation_archive = Self::prior_archived_observations(compactable);
        let mut seen_ids: HashSet<String> = observation_archive
            .iter()
            .filter_map(|line| {
                line.strip_prefix("- id=")
                    .and_then(|rest| rest.split_whitespace().next())
                    .map(str::to_owned)
            })
            .collect();
        for message in compactable.iter().filter(|m| m.role == "tool") {
            let id_str = message.id.to_string();
            if !seen_ids.insert(id_str.clone()) {
                continue;
            }
            let tool = message.name.as_deref().unwrap_or("tool");
            let content = message.content_as_display_text().unwrap_or_default();
            let target = message
                .tool_call_id
                .as_deref()
                .and_then(|id| call_targets.get(id))
                .map(String::as_str)
                .unwrap_or("");
            let preview = Self::observation_preview(tool, &content, 100);
            let mut line = format!("- id={id_str} tool={tool} bytes={}", content.chars().count());
            if !target.is_empty() {
                let _ = write!(line, " target=\"{target}\"");
            }
            if !preview.is_empty() {
                let _ = write!(line, " preview=\"{preview}\"");
            }
            observation_archive.push(line);
        }
        const MAX_ARCHIVE_INDEX_LINES: usize = 80;
        if observation_archive.len() > MAX_ARCHIVE_INDEX_LINES {
            let drain = observation_archive.len() - MAX_ARCHIVE_INDEX_LINES;
            observation_archive.drain(0..drain);
        }

        let producing_user_turn = messages.iter().rev().find(|message| message.role == "user");
        let mut checkpoint = AgentMessage::assistant(format!(
            "[CONVERSATION SUMMARY]\n{}{}",
            summary.to_formatted_string(),
            if observation_archive.is_empty() {
                String::new()
            } else {
                format!(
                    "\n\n===ARCHIVED_OBSERVATIONS===\n{}",
                    observation_archive.join("\n")
                )
            }
        ));
        checkpoint.id = summary.message_id;
        checkpoint.is_checkpoint = Some(true);
        checkpoint.model = Some(context.model.clone());
        checkpoint.created_at = Utc::now();
        checkpoint.parent_message_id = producing_user_turn.map(|message| message.id);

        // Persistence failure is non-fatal for this turn.
        let _ = self
            .message_store
            .save_messages(
                &context.user_id,
                context.chat_id,
                vec![checkpoint.clone()],
                cancellation,
            )
            .await;

        let mut compacted = Vec::with_capacity(system_messages.len() + 1 + protected.len());
        compacted.extend(system_messages);
        compacted.push(checkpoint);
        compacted.extend_from_slice(protected);
        let original_tokens = self.tokenizer.count_messages(messages) as u64;
        let compacted_tokens = self.tokenizer.count_messages(&compacted) as u64;
        Ok(CompactionResult::success(
            compacted,
            summary,
            original_tokens as i64 - compacted_tokens as i64,
            original_tokens,
            compacted_tokens,
        ))
    }

    /// Pick how many leading non-system messages to compact.
    ///
    /// When `protected_recent_tokens == 0`, uses the legacy fixed count
    /// (`PROTECTED_RECENT_MESSAGES`) for SDK parity. Otherwise protects a
    /// token-budgeted recent tail (capped at 30% of usable `input_budget_tokens`
    /// so 128K models keep ~26K verbatim with ~45K runway for prefix caching,
    /// while 200K+ models keep the full 48K budget).
    fn choose_split_index(&self, non_system: &[AgentMessage], context: &AgentRunContext) -> usize {
        let min_protected = defaults::memory::PROTECTED_RECENT_MESSAGES.min(non_system.len());
        if self.protected_recent_tokens == 0 || non_system.len() <= min_protected {
            return non_system.len().saturating_sub(min_protected);
        }
        let context_cap = if context.max_context_tokens > 0 {
            let usable = input_budget_tokens(context, 4_000);
            ((usable as u128 * 30) / 100) as usize
        } else {
            self.protected_recent_tokens
        };
        let tail_budget = self.protected_recent_tokens.min(context_cap.max(4_000));

        let mut tail_tokens = 0usize;
        let mut protected_count = 0usize;
        for message in non_system.iter().rev() {
            let msg_tokens = self.tokenizer.count_messages(std::slice::from_ref(message));
            if protected_count >= min_protected && tail_tokens.saturating_add(msg_tokens) > tail_budget {
                break;
            }
            // Never protect the entire conversation; leave at least 1 message
            // (and prefer leaving >= 25% of messages) to compact.
            if protected_count + 1 >= non_system.len() {
                break;
            }
            tail_tokens = tail_tokens.saturating_add(msg_tokens);
            protected_count += 1;
        }
        non_system.len().saturating_sub(protected_count)
    }

    pub fn adjust_split_for_tool_call_groups(messages: &[AgentMessage], mut split: usize) -> usize {
        if split == 0 || split >= messages.len() {
            return split;
        }
        while split > 0 && messages[split].role == "tool" {
            split -= 1;
        }

        if split > 0
            && messages[split].role == "assistant"
            && messages[split]
                .tool_calls
                .as_ref()
                .is_some_and(|calls| !calls.is_empty())
            && messages
                .get(split + 1)
                .is_some_and(|message| message.role == "tool")
        {
            return split;
        }

        // Normally case 1 has already handled this. Retain the SDK's explicit
        // defensive case for structural changes to the walk above.
        if split > 0
            && messages[split - 1].role == "assistant"
            && messages[split - 1]
                .tool_calls
                .as_ref()
                .is_some_and(|calls| !calls.is_empty())
            && messages
                .get(split)
                .is_some_and(|message| message.role == "tool")
        {
            split -= 1;
        }
        split
    }

    pub async fn generate_summary(
        &self,
        messages: &[AgentMessage],
        context: &AgentRunContext,
        cancellation: CancellationToken,
    ) -> Result<MessageSummary> {
        let deterministic = Self::deterministic_summary(messages);
        let Some(provider) = &self.summarizer else {
            return Ok(deterministic);
        };
        match tokio::time::timeout(
            std::time::Duration::from_secs(25),
            Self::llm_rolling_summary(provider.as_ref(), messages, &deterministic, context, cancellation),
        )
        .await
        {
            Ok(Ok(merged)) => Ok(merged),
            _ => Ok(deterministic),
        }
    }

    fn deterministic_summary(messages: &[AgentMessage]) -> MessageSummary {
        let prior = messages
            .iter()
            .find(|m| m.is_checkpoint == Some(true))
            .and_then(|m| m.content_as_display_text())
            .map(|text| Self::parse_formatted_summary(&text));

        let first_user = messages
            .iter()
            .filter(|message| message.role == "user")
            .filter_map(|message| message.content_as_display_text())
            .find(|text| !text.trim().is_empty());
        let last_text = messages
            .last()
            .and_then(|message| message.content_as_display_text())
            .unwrap_or_default();

        let session_intent = prior
            .as_ref()
            .map(|p| p.session_intent.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                Self::truncate_summary_text(first_user.as_deref().unwrap_or(&last_text), 240)
            });

        let mut files_modified = prior
            .as_ref()
            .map(|p| p.files_modified.clone())
            .unwrap_or_default();
        for path in Self::tool_paths(messages, &["write_file", "edit_file", "apply_patch"]) {
            if !files_modified.iter().any(|existing| existing == &path) {
                files_modified.push(path);
            }
        }

        let mut files_examined = prior
            .as_ref()
            .map(|p| p.files_examined.clone())
            .unwrap_or_default();
        for path in Self::tool_paths(messages, &["read_file"]) {
            if !files_examined.iter().any(|existing| existing == &path) {
                files_examined.push(path);
            }
        }

        let mut key_decisions = prior
            .as_ref()
            .map(|p| p.key_decisions.clone())
            .unwrap_or_default();
        for msg in messages.iter().filter(|m| m.is_checkpoint != Some(true)) {
            if msg.role == "user" {
                if let Some(text) = msg.content_as_display_text() {
                    let line = Self::compact_line(&text, 160);
                    if !line.is_empty() && !line.eq(&session_intent) {
                        let entry = format!("User: {line}");
                        if !key_decisions.iter().any(|e| e == &entry) {
                            key_decisions.push(entry);
                        }
                    }
                }
            } else if msg.role == "assistant"
                && msg.tool_calls.as_ref().is_none_or(|c| c.is_empty())
            {
                if let Some(text) = msg.content_as_display_text() {
                    let line = Self::compact_line(&text, 200);
                    if !line.is_empty() {
                        let entry = format!("Assistant: {line}");
                        if !key_decisions.iter().any(|e| e == &entry) {
                            key_decisions.push(entry);
                        }
                    }
                }
            }
        }
        if key_decisions.len() > 16 {
            let drain = key_decisions.len() - 16;
            key_decisions.drain(0..drain);
        }

        let mut technical_details = prior
            .as_ref()
            .map(|p| p.technical_details.clone())
            .unwrap_or_default();
        let targets = Self::tool_call_targets(messages);
        for msg in messages.iter().filter(|m| m.role == "tool") {
            let tool = msg.name.as_deref().unwrap_or("tool");
            if matches!(tool, "bash" | "job_start" | "web_search") {
                if let Some(target) = msg
                    .tool_call_id
                    .as_deref()
                    .and_then(|id| targets.get(id))
                    .filter(|t| !t.is_empty())
                {
                    let entry = format!("{tool}: {target}");
                    if !technical_details.iter().any(|e| e == &entry) {
                        technical_details.push(entry);
                    }
                }
            }
        }
        if technical_details.len() > 20 {
            let drain = technical_details.len() - 20;
            technical_details.drain(0..drain);
        }

        MessageSummary {
            session_intent,
            current_state: Self::truncate_summary_text(&last_text, 400),
            files_modified,
            files_examined,
            key_decisions,
            pending_tasks: prior
                .as_ref()
                .map(|p| p.pending_tasks.clone())
                .unwrap_or_default(),
            errors_resolved: prior
                .as_ref()
                .map(|p| p.errors_resolved.clone())
                .unwrap_or_default(),
            technical_details,
            ..MessageSummary::default()
        }
    }

    async fn llm_rolling_summary(
        provider: &dyn AIProvider,
        messages: &[AgentMessage],
        fallback: &MessageSummary,
        context: &AgentRunContext,
        cancellation: CancellationToken,
    ) -> Result<MessageSummary> {
        let mut transcript = String::new();
        let targets = Self::tool_call_targets(messages);
        const MAX_TRANSCRIPT_CHARS: usize = 60_000;
        for message in messages {
            let role = message.role.as_str();
            let raw = message.content_as_display_text().unwrap_or_default();
            let snippet = if role == "tool" {
                let tool = message.name.as_deref().unwrap_or("tool");
                let target = message
                    .tool_call_id
                    .as_deref()
                    .and_then(|id| targets.get(id))
                    .map(String::as_str)
                    .unwrap_or("");
                format!(
                    "[tool={tool} id={} target=\"{target}\"] {}",
                    message.id,
                    Self::head_tail_excerpt(&raw, 450, 450)
                )
            } else if message.is_checkpoint == Some(true) {
                Self::truncate_summary_text(&raw, 6_000)
            } else {
                let mut text = Self::head_tail_excerpt(&raw, 800, 400);
                if let Some(calls) = &message.tool_calls {
                    let names: Vec<String> = calls
                        .iter()
                        .map(|c| {
                            let t = targets.get(&c.id).map(String::as_str).unwrap_or("");
                            if t.is_empty() {
                                c.function.name.clone()
                            } else {
                                format!("{}({})", c.function.name, t)
                            }
                        })
                        .collect();
                    if !names.is_empty() {
                        if !text.is_empty() {
                            text.push(' ');
                        }
                        let _ = write!(text, "[calls: {}]", names.join(", "));
                    }
                }
                text
            };
            if snippet.trim().is_empty() {
                continue;
            }
            let line = format!("[{role}]: {snippet}\n");
            if transcript.len() + line.len() > MAX_TRANSCRIPT_CHARS {
                // Keep the tail of the transcript by dropping oldest middle lines
                // while preserving the very first entry (prior checkpoint / goal).
                let drop_at = transcript
                    .find('\n')
                    .map(|i| i + 1)
                    .unwrap_or(0)
                    .min(transcript.len());
                let keep_from = (transcript.len() / 2).max(drop_at);
                let mut boundary = keep_from;
                while boundary < transcript.len() && !transcript.is_char_boundary(boundary) {
                    boundary += 1;
                }
                if let Some(nl) = transcript[boundary..].find('\n') {
                    let header = transcript[..drop_at].to_owned();
                    let tail = transcript[boundary + nl + 1..].to_owned();
                    transcript = format!("{header}[...earlier middle turns omitted...]\n{tail}");
                }
            }
            transcript.push_str(&line);
        }

        let sys = concat!(
            "You are compacting an ongoing engineering session into a lossless rolling handoff checkpoint. ",
            "Preserve EVERY concrete fact the agent will need to continue seamlessly without re-asking or forgetting: ",
            "original user goals & constraints, exact hostnames/IPs/ports/paths, exact CLI flags, benchmark metrics & numbers, ",
            "configurations that worked vs dead ends that failed, decisions made, errors resolved, and pending next steps. ",
            "If an earlier [CONVERSATION SUMMARY] is present, CARRY FORWARD all still-relevant goals, constraints, and facts from it.\n\n",
            "Output ONLY these exact section headers (use '- ' bullet lists for list sections, or '[None]' if empty):\n",
            "===SESSION_INTENT===\n",
            "===CURRENT_STATE===\n",
            "===FILES_MODIFIED===\n",
            "===FILES_EXAMINED===\n",
            "===KEY_DECISIONS===\n",
            "===PENDING_TASKS===\n",
            "===ERRORS_RESOLVED===\n",
            "===TECHNICAL_DETAILS===\n"
        );
        let req = vec![
            AgentMessage::system(sys),
            AgentMessage::user(format!(
                "Compact this conversation segment into the rolling checkpoint:\n\n{transcript}"
            )),
        ];
        let mut sum_ctx = context.clone();
        // Omit tools on the summary call so the provider returns plain structured text.
        sum_ctx.current_agent_id = None;
        sum_ctx.allowed_tools = None;
        sum_ctx.run_tools = None;
        // Omit temperature so reasoning models (o1/o3/gpt-5/thinking) don't 400.
        sum_ctx.temperature = None;
        sum_ctx.max_output_tokens = Some(4_096);

        let response = provider.send_message(req, sum_ctx, cancellation).await?;
        let text = response.content.trim();
        if text.is_empty() || !text.contains("===SESSION_INTENT===") {
            return Ok(fallback.clone());
        }
        let mut parsed = Self::parse_formatted_summary(text);
        if parsed.session_intent.is_empty() {
            parsed.session_intent = fallback.session_intent.clone();
        }
        if parsed.current_state.is_empty() {
            parsed.current_state = fallback.current_state.clone();
        }
        for path in &fallback.files_modified {
            if !parsed.files_modified.iter().any(|p| p == path) {
                parsed.files_modified.push(path.clone());
            }
        }
        for path in &fallback.files_examined {
            if !parsed.files_examined.iter().any(|p| p == path) {
                parsed.files_examined.push(path.clone());
            }
        }
        if parsed.key_decisions.is_empty() {
            parsed.key_decisions = fallback.key_decisions.clone();
        }
        if parsed.technical_details.is_empty() {
            parsed.technical_details = fallback.technical_details.clone();
        }
        Ok(parsed)
    }

    fn parse_formatted_summary(text: &str) -> MessageSummary {
        let mut summary = MessageSummary::default();
        let mut current_section = "";
        let mut buf: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for raw in text.lines() {
            let line = raw.trim();
            if line.starts_with("===") && line.ends_with("===") && line.len() > 6 {
                current_section = &line[3..line.len() - 3];
                continue;
            }
            if current_section.is_empty()
                || current_section == "ARCHIVED_OBSERVATIONS"
                || line.is_empty()
                || line == "[None]"
                || line == "[CONVERSATION SUMMARY]"
            {
                continue;
            }
            buf.entry(current_section)
                .or_default()
                .push(line.to_owned());
        }
        let join_scalar = |key: &str| -> String {
            buf.get(key)
                .map(|lines| lines.join("\n").trim().to_owned())
                .unwrap_or_default()
        };
        let to_list = |key: &str| -> Vec<String> {
            buf.get(key)
                .map(|lines| {
                    lines
                        .iter()
                        .map(|l| l.trim_start_matches("- ").trim_start_matches("* ").trim().to_owned())
                        .filter(|l| !l.is_empty() && l != "[None]")
                        .collect()
                })
                .unwrap_or_default()
        };
        summary.session_intent = join_scalar("SESSION_INTENT");
        summary.current_state = join_scalar("CURRENT_STATE");
        summary.files_modified = to_list("FILES_MODIFIED");
        summary.files_examined = to_list("FILES_EXAMINED");
        summary.key_decisions = to_list("KEY_DECISIONS");
        summary.pending_tasks = to_list("PENDING_TASKS");
        summary.errors_resolved = to_list("ERRORS_RESOLVED");
        summary.technical_details = to_list("TECHNICAL_DETAILS");
        summary
    }

    fn prior_archived_observations(messages: &[AgentMessage]) -> Vec<String> {
        let mut out = Vec::new();
        for msg in messages.iter().filter(|m| m.is_checkpoint == Some(true)) {
            let Some(text) = msg.content_as_display_text() else {
                continue;
            };
            let Some((_, rest)) = text.split_once("===ARCHIVED_OBSERVATIONS===") else {
                continue;
            };
            for line in rest.lines() {
                let trimmed = line.trim();
                if trimmed.starts_with("- id=") {
                    out.push(trimmed.to_owned());
                }
            }
        }
        if out.len() > 30 {
            let drain = out.len() - 30;
            out.drain(0..drain);
        }
        out
    }

    fn tool_call_targets(messages: &[AgentMessage]) -> HashMap<String, String> {
        let mut map = HashMap::new();
        for call in messages
            .iter()
            .flat_map(|message| message.tool_calls.iter().flatten())
        {
            if call.id.is_empty() {
                continue;
            }
            if let Ok(args) = serde_json::from_str::<Value>(&call.function.arguments) {
                let target = [
                    "path",
                    "file_path",
                    "command",
                    "description",
                    "pattern",
                    "query",
                    "url",
                    "name",
                ]
                .iter()
                .find_map(|key| args.get(*key).and_then(Value::as_str))
                .map(|s| Self::compact_line(s, 80))
                .unwrap_or_default();
                if !target.is_empty() {
                    map.insert(call.id.clone(), target);
                }
            }
        }
        map
    }

    fn observation_preview(tool: &str, content: &str, max_chars: usize) -> String {
        let trimmed = content.trim();
        if trimmed.is_empty() || trimmed.starts_with("[Archived tool output") {
            return String::new();
        }
        // For command outputs, the tail usually carries the exit summary / metrics.
        let is_shell = matches!(tool, "bash" | "job_output" | "job_start" | "wait_for_jobs");
        let chosen: String = if is_shell && trimmed.chars().count() > max_chars {
            let lines: Vec<&str> = trimmed
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .collect();
            let first = lines.first().copied().unwrap_or("");
            let last = lines.last().copied().unwrap_or("");
            if first != last && !last.is_empty() {
                format!("{first} … {last}")
            } else {
                last.to_owned()
            }
        } else {
            trimmed.to_owned()
        };
        Self::compact_line(&chosen, max_chars)
    }

    fn compact_line(value: &str, maximum: usize) -> String {
        let mut flat = String::new();
        for word in value.split_whitespace() {
            if !flat.is_empty() {
                flat.push(' ');
            }
            flat.push_str(word);
            if flat.chars().count() > maximum + 8 {
                break;
            }
        }
        Self::truncate_summary_text(&flat.replace('"', "'"), maximum)
    }

    fn head_tail_excerpt(value: &str, head_chars: usize, tail_chars: usize) -> String {
        let total = value.chars().count();
        if total <= head_chars + tail_chars + 20 {
            return value.to_owned();
        }
        let head: String = value.chars().take(head_chars).collect();
        let tail: String = value.chars().skip(total - tail_chars).collect();
        format!("{head}\n[...{} chars omitted...]\n{tail}", total - head_chars - tail_chars)
    }

    fn truncate_summary_text(value: &str, maximum: usize) -> String {
        let mut chars = value.chars();
        let mut output = chars.by_ref().take(maximum).collect::<String>();
        if chars.next().is_some() {
            output.push('…');
        }
        output
    }

    fn tool_paths(messages: &[AgentMessage], tool_names: &[&str]) -> Vec<String> {
        let mut result = Vec::new();
        for call in messages
            .iter()
            .flat_map(|message| message.tool_calls.iter().flatten())
        {
            if !tool_names
                .iter()
                .any(|name| call.function.name.eq_ignore_ascii_case(name))
            {
                continue;
            }
            let Ok(arguments) = serde_json::from_str::<Value>(&call.function.arguments) else {
                continue;
            };
            for key in ["file_path", "path"] {
                let Some(path) = arguments.get(key).and_then(Value::as_str) else {
                    continue;
                };
                if !path.trim().is_empty() && !result.iter().any(|item| item == path) {
                    result.push(path.to_owned());
                }
            }
        }
        result
    }
}

#[async_trait]
impl ContextCompactor for SummarizingContextCompactor {
    async fn compact_if_needed(
        &self,
        messages: &mut [AgentMessage],
        current_tokens: u64,
        max_tokens: u64,
        context: &AgentRunContext,
        cancellation: CancellationToken,
    ) -> Result<CompactionResult> {
        Self::compact_if_needed(
            self,
            messages,
            current_tokens,
            max_tokens,
            context,
            cancellation,
        )
        .await
    }

    async fn force_compact(
        &self,
        messages: &[AgentMessage],
        context: &AgentRunContext,
        cancellation: CancellationToken,
    ) -> Result<CompactionResult> {
        Self::force_compact(self, messages, context, cancellation).await
    }

    async fn generate_summary(
        &self,
        messages: &[AgentMessage],
        context: &AgentRunContext,
        cancellation: CancellationToken,
    ) -> Result<MessageSummary> {
        Self::generate_summary(self, messages, context, cancellation).await
    }
}

/// Keep the first system message and drop every later one. As in the SDK, a
/// single system message is left in place; when dedupe occurs the retained
/// prompt is moved to the front and non-system order is preserved.
pub fn dedupe_system_messages(messages: &[AgentMessage]) -> Vec<AgentMessage> {
    let mut systems = messages.iter().filter(|message| message.role == "system");
    let Some(first) = systems.next() else {
        return messages.to_vec();
    };
    if systems.next().is_none() {
        return messages.to_vec();
    }
    let mut result = Vec::with_capacity(messages.len() - systems.count());
    result.push(first.clone());
    result.extend(
        messages
            .iter()
            .filter(|message| message.role != "system")
            .cloned(),
    );
    result
}

/// Provider-message projection: drop persistence metadata and unknown roles,
/// preserve multipart content and zero-argument tool calls, then repair pairs.
pub fn preprocess_messages(messages: &[AgentMessage]) -> Vec<AgentMessage> {
    let mut processed = Vec::with_capacity(messages.len());
    for message in messages {
        let mut projected = match message.role.as_str() {
            "system" | "user" => AgentMessage::new(
                message.role.clone(),
                message
                    .content
                    .clone()
                    .unwrap_or(AgentContent::Text(String::new())),
            ),
            "assistant" => {
                let mut value = AgentMessage::new(
                    "assistant",
                    message
                        .content
                        .clone()
                        .unwrap_or(AgentContent::Text(String::new())),
                );
                value.tool_calls = message
                    .tool_calls
                    .as_ref()
                    .filter(|calls| !calls.is_empty())
                    .cloned();
                value.reasoning_content = message.reasoning.clone();
                value
            }
            "tool" => {
                let mut value = AgentMessage::new(
                    "tool",
                    message
                        .content
                        .clone()
                        .unwrap_or(AgentContent::Text(String::new())),
                );
                value.name = message.name.clone();
                value.tool_call_id = message.tool_call_id.clone();
                value
            }
            _ => continue,
        };
        // AgentMessage::new wraps Some(content); preserve a genuinely null
        // content field rather than manufacturing an empty string.
        if message.content.is_none() {
            projected.content = None;
        }
        if message.role == "user" {
            // message_start must identify the persisted user row, not a fresh
            // provider-projection UUID, or optimistic history cannot reconcile.
            projected.id = message.id;
        }
        processed.push(projected);
    }
    sanitize_tool_call_pairs(&processed)
}

/// Drop orphaned results, strip/filter unmatched calls, and place every result
/// immediately after its declaring assistant in tool-call declaration order.
pub fn sanitize_tool_call_pairs(messages: &[AgentMessage]) -> Vec<AgentMessage> {
    let mut results_by_id = HashMap::<&str, &AgentMessage>::new();
    for message in messages {
        if message.role == "tool" {
            if let Some(id) = message.tool_call_id.as_deref().filter(|id| !id.is_empty()) {
                results_by_id.insert(id, message); // last duplicate wins
            }
        }
    }

    let mut placed = HashSet::<String>::new();
    let mut result = Vec::with_capacity(messages.len());
    for message in messages {
        if message.role == "tool" {
            continue;
        }
        if message.role == "assistant"
            && message
                .tool_calls
                .as_ref()
                .is_some_and(|calls| !calls.is_empty())
        {
            let calls = message.tool_calls.as_ref().expect("checked");
            let valid = calls
                .iter()
                .filter(|call| {
                    !call.id.is_empty()
                        && results_by_id.contains_key(call.id.as_str())
                        && !placed.contains(call.id.as_str())
                })
                .cloned()
                .collect::<Vec<AgentToolCall>>();
            if valid.is_empty() {
                let mut plain = AgentMessage::new(
                    "assistant",
                    message
                        .content
                        .clone()
                        .unwrap_or(AgentContent::Text(String::new())),
                );
                if message.content.is_none() {
                    plain.content = None;
                }
                plain.reasoning_content = message.reasoning_content.clone();
                result.push(plain);
                continue;
            }

            if valid.len() == calls.len() {
                result.push(message.clone());
            } else {
                let mut filtered = AgentMessage::new(
                    "assistant",
                    message
                        .content
                        .clone()
                        .unwrap_or(AgentContent::Text(String::new())),
                );
                if message.content.is_none() {
                    filtered.content = None;
                }
                filtered.tool_calls = Some(valid.clone());
                filtered.reasoning_content = message.reasoning_content.clone();
                result.push(filtered);
            }
            for call in valid {
                if placed.insert(call.id.clone()) {
                    // The filter above proves this entry exists.
                    result.push(results_by_id[call.id.as_str()].clone());
                }
            }
            continue;
        }
        result.push(message.clone());
    }
    result
}

pub const BUDGET_SAFETY_MARGIN_TOKENS: usize = 4_096;

/// Serialized schema cost. Serialization failure is fail-open (zero), matching
/// the SDK's rule that schema counting must never block a run.
pub fn count_tool_schema_tokens<T: Serialize>(tools: &[T], tokenizer: &Tokenizer) -> u64 {
    if tools.is_empty() {
        return 0;
    }
    serde_json::to_string(tools)
        .map(|json| tokenizer.count(&json) as u64)
        .unwrap_or(0)
}

pub fn trim_to_input_budget_with_schemas<T: Serialize>(
    messages: &[AgentMessage],
    context: &mut AgentRunContext,
    tokenizer: &Tokenizer,
    tool_schemas: &[T],
) -> Vec<AgentMessage> {
    let schema_tokens = count_tool_schema_tokens(tool_schemas, tokenizer);
    trim_to_input_budget(messages, context, tokenizer, schema_tokens)
}

/// Usable input budget shared by ARC and the hard trim: context window minus
/// response reserve, tokenizer safety margin, and tool schemas.
pub fn input_budget_tokens(context: &AgentRunContext, tool_schema_tokens: u64) -> u64 {
    let max_tokens = context.max_context_tokens;
    if max_tokens == 0 {
        return 0;
    }
    let output_reserve = context
        .max_output_tokens
        .filter(|value| *value > 0)
        .unwrap_or(defaults::provider::MAX_OUTPUT_TOKENS);
    let raw_budget =
        max_tokens as i128 - output_reserve as i128 - BUDGET_SAFETY_MARGIN_TOKENS as i128;
    let initial_budget = if raw_budget <= 0 {
        (max_tokens / 2) as i128
    } else {
        raw_budget
    };
    let budget = initial_budget - tool_schema_tokens as i128;
    if budget <= 0 {
        (raw_budget.max(1) / 2) as u64
    } else {
        budget as u64
    }
}

/// Enforce `context - output - safety - schemas` by dropping oldest whole
/// turns. The newest turn and all system rows survive; an oversized sole turn
/// is sent as-is. A previously successful cut is reused for prefix-cache reuse.
pub fn trim_to_input_budget(
    messages: &[AgentMessage],
    context: &mut AgentRunContext,
    tokenizer: &Tokenizer,
    tool_schema_tokens: u64,
) -> Vec<AgentMessage> {
    let max_tokens = context.max_context_tokens;
    if max_tokens == 0 {
        return messages.to_vec();
    }
    let input_budget = input_budget_tokens(context, tool_schema_tokens) as i128;

    let token_count = tokenizer.count_messages(messages) as i128;
    if token_count <= input_budget {
        return messages.to_vec();
    }

    let mut pinned = Vec::new();
    let mut turns: Vec<Vec<AgentMessage>> = Vec::new();
    for message in messages {
        if message.role == "system" {
            pinned.push(message.clone());
            continue;
        }
        if message.role == "user" || turns.is_empty() {
            turns.push(Vec::new());
        }
        turns
            .last_mut()
            .expect("turn created")
            .push(message.clone());
    }
    if turns.len() <= 1 {
        return messages.to_vec();
    }

    fn flatten(
        pinned: &[AgentMessage],
        turns: &[Vec<AgentMessage>],
        keep_from: usize,
    ) -> Vec<AgentMessage> {
        let mut result = pinned.to_vec();
        for turn in &turns[keep_from..] {
            result.extend_from_slice(turn);
        }
        result
    }

    let cache_key = format!("InputBudget.DroppedTurns.{}", context.chat_id);
    let previous_drop = context.state.u64(&cache_key).unwrap_or(0) as usize;
    let mut keep_from;
    if previous_drop > 0 && previous_drop < turns.len() {
        let candidate = flatten(&pinned, &turns, previous_drop);
        if tokenizer.count_messages(&candidate) as i128 <= input_budget {
            keep_from = previous_drop;
        } else {
            keep_from = 0;
        }
    } else {
        keep_from = 0;
    }

    if keep_from == 0 {
        let target = (input_budget / 2).max(1);
        while keep_from < turns.len() - 1 {
            keep_from += 1;
            let candidate = flatten(&pinned, &turns, keep_from);
            if tokenizer.count_messages(&candidate) as i128 <= target {
                break;
            }
        }
    }
    context.set_state(cache_key, keep_from);
    flatten(&pinned, &turns, keep_from)
}

/// ARC trigger computed from the same usable input budget as the hard trim,
/// using a caller-specified percentage clamped to the safe `[50, 95]` range.
pub fn compaction_trigger_tokens_at(input_budget: u64, percent: usize) -> u64 {
    let pct = percent.clamp(
        defaults::memory::COMPACTION_TRIGGER_MIN_PERCENT,
        defaults::memory::COMPACTION_TRIGGER_MAX_PERCENT,
    );
    ((input_budget as u128 * pct as u128) / 100) as u64
}

/// ARC trigger computed from the same usable input budget as the hard trim.
pub fn compaction_trigger_tokens(input_budget: u64) -> u64 {
    compaction_trigger_tokens_at(input_budget, defaults::memory::COMPACTION_TRIGGER_PERCENT)
}
