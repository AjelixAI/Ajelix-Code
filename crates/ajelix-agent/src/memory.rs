//! Message persistence, branch/history resolution, context preparation,
//! summarizing compaction, and hard input-budget enforcement.

use crate::context::AgentRunContext;
use crate::defaults;
use crate::message::{AgentContent, AgentMessage, AgentToolCall};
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

/// Deterministic addressable compaction (ARC): durable observations stay in
/// the message store while the active prompt keeps citations and a recent tail.
pub struct SummarizingContextCompactor {
    message_store: Arc<dyn MessageStore>,
    tokenizer: Tokenizer,
}

impl SummarizingContextCompactor {
    pub fn new(message_store: Arc<dyn MessageStore>) -> Self {
        Self::with_tokenizer(message_store, Tokenizer::default())
    }

    pub fn with_tokenizer(message_store: Arc<dyn MessageStore>, tokenizer: Tokenizer) -> Self {
        Self {
            message_store,
            tokenizer,
        }
    }

    pub fn reserved_tokens(&self) -> usize {
        defaults::memory::RESERVED_TOKENS
    }
    pub fn protected_recent_tokens(&self) -> usize {
        defaults::memory::PROTECTED_RECENT_MESSAGES
    }

    pub async fn compact_if_needed(
        &self,
        messages: &mut [AgentMessage],
        mut current_tokens: u64,
        max_tokens: u64,
        context: &AgentRunContext,
        cancellation: CancellationToken,
    ) -> Result<CompactionResult> {
        let pruned = Self::prune_old_tool_outputs(messages);
        if pruned {
            current_tokens = self.tokenizer.count_messages(messages) as u64;
        }

        let trigger_at = ((max_tokens as u128
            * defaults::memory::COMPACTION_TRIGGER_PERCENT as u128)
            / 100) as u64;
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

    fn prune_old_tool_outputs(messages: &mut [AgentMessage]) -> bool {
        const PRUNE_PROTECT_TOKENS: usize = 40_000;
        const PRUNE_MINIMUM_FREE: usize = 20_000;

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
            if accumulated > PRUNE_PROTECT_TOKENS {
                candidates.push(index);
                freeable = freeable.saturating_add(estimate);
            }
        }
        if freeable < PRUNE_MINIMUM_FREE || candidates.is_empty() {
            return false;
        }

        for index in candidates {
            let old = &messages[index];
            let mut replacement = AgentMessage::new(
                old.role.clone(),
                format!(
                    "[Archived tool output id={}. Call the recall tool with id=\"{}\" to retrieve the original observation.]",
                    old.id, old.id
                ),
            );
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
        let protected_count = defaults::memory::PROTECTED_RECENT_MESSAGES.min(non_system.len());
        let split = Self::adjust_split_for_tool_call_groups(
            &non_system,
            non_system.len() - protected_count,
        );
        if split == 0 {
            return Ok(CompactionResult::no_compaction_needed());
        }

        let compactable = &non_system[..split];
        let protected = &non_system[split..];
        let summary = self
            .generate_summary(compactable, context, cancellation.clone())
            .await?;
        let observation_archive = compactable
            .iter()
            .filter(|message| message.role == "tool")
            .map(|message| {
                format!(
                    "- id={} tool={} bytes={}",
                    message.id,
                    message.name.as_deref().unwrap_or("tool"),
                    message
                        .content_as_display_text()
                        .unwrap_or_default()
                        .chars()
                        .count()
                )
            })
            .collect::<Vec<_>>();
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
        _context: &AgentRunContext,
        _cancellation: CancellationToken,
    ) -> Result<MessageSummary> {
        let first_user = messages
            .iter()
            .filter(|message| message.role == "user")
            .filter_map(|message| message.content_as_display_text())
            .find(|text| !text.trim().is_empty());
        let last_text = messages
            .last()
            .and_then(|message| message.content_as_display_text())
            .unwrap_or_default();

        Ok(MessageSummary {
            session_intent: Self::truncate_summary_text(
                first_user.as_deref().unwrap_or(&last_text),
                240,
            ),
            current_state: Self::truncate_summary_text(&last_text, 400),
            files_modified: Self::tool_paths(messages, &["write_file", "edit_file"]),
            files_examined: Self::tool_paths(messages, &["read_file"]),
            ..MessageSummary::default()
        })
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

/// ARC trigger computed from the same usable input budget as the hard trim.
pub fn compaction_trigger_tokens(input_budget: u64) -> u64 {
    ((input_budget as u128 * defaults::memory::COMPACTION_TRIGGER_PERCENT as u128) / 100) as u64
}
