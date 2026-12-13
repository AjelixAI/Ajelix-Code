//! Host-independent context injection.
//!
//! The SDK's injectors read HTTP/storage services. This module preserves their
//! message behavior while moving those reads behind explicit traits; hosts own
//! all IO and supply the resulting content.

use crate::context::{run_tool_active, AgentRunContext};
use crate::memory::{ContextEnvelope, ContextProvider};
use crate::message::{AgentContent, AgentContentPart, AgentMessage};
use crate::{AgentError, CancellationToken, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use uuid::Uuid;

#[async_trait]
pub trait MessageInjector: Send + Sync {
    fn name(&self) -> &str;
    fn priority(&self) -> i32;
    fn is_enabled(&self, _context: &AgentRunContext) -> bool {
        true
    }

    async fn inject(
        &self,
        messages: Vec<AgentMessage>,
        context: &AgentRunContext,
        cancellation: CancellationToken,
    ) -> Result<Vec<AgentMessage>>;
}

/// Runs injectors in ascending priority order. A failing injector is fail-open
/// and does not prevent later injectors from running, matching the SDK.
pub struct MessageInjectionContextProvider {
    injectors: Vec<Arc<dyn MessageInjector>>,
}

impl MessageInjectionContextProvider {
    pub fn new(mut injectors: Vec<Arc<dyn MessageInjector>>) -> Self {
        injectors.sort_by_key(|injector| injector.priority());
        Self { injectors }
    }

    pub fn injectors(&self) -> &[Arc<dyn MessageInjector>] {
        &self.injectors
    }
}

#[async_trait]
impl ContextProvider for MessageInjectionContextProvider {
    fn name(&self) -> &str {
        "MessageInjection"
    }
    fn priority(&self) -> i32 {
        50
    }

    async fn enrich(
        &self,
        mut envelope: ContextEnvelope,
        context: &AgentRunContext,
        cancellation: CancellationToken,
    ) -> Result<ContextEnvelope> {
        let mut messages = std::mem::take(&mut envelope.messages);
        for injector in &self.injectors {
            if !injector.is_enabled(context) {
                continue;
            }
            // Keep the previous list when an injector fails. Injectors in this
            // module are themselves fail-soft; this also protects host plugins.
            if let Ok(injected) = injector
                .inject(messages.clone(), context, cancellation.clone())
                .await
            {
                messages = injected;
            }
        }
        envelope.messages = messages;
        Ok(envelope)
    }
}

fn prepend_system_reminder(
    messages: &mut [AgentMessage],
    reminder: String,
    display_fallback: bool,
) {
    let Some(message) = messages
        .iter_mut()
        .rev()
        .find(|message| message.role == "user")
    else {
        return;
    };

    let existing = match message.content.take() {
        Some(AgentContent::Parts(parts)) => parts,
        content => {
            let text = match content {
                Some(AgentContent::Text(text)) => text,
                Some(AgentContent::Parts(_)) => unreachable!(),
                None if display_fallback => message.content_as_display_text().unwrap_or_default(),
                None => String::new(),
            };
            vec![AgentContentPart::text(text)]
        }
    };
    let mut parts = Vec::with_capacity(existing.len() + 1);
    parts.push(AgentContentPart::text(reminder));
    parts.extend(existing);
    message.content = Some(AgentContent::Parts(parts));
}

#[async_trait]
pub trait FileChangeSource: Send + Sync {
    async fn read_file_changes(
        &self,
        user_id: &str,
        project_id: Uuid,
        cancellation: CancellationToken,
    ) -> Result<Option<String>>;

    async fn sync_vm_files(
        &self,
        user_id: &str,
        project_id: Uuid,
        cancellation: CancellationToken,
    ) -> Result<()>;
}

pub struct FileChangeInjector {
    source: Arc<dyn FileChangeSource>,
}

impl FileChangeInjector {
    pub fn new(source: Arc<dyn FileChangeSource>) -> Self {
        Self { source }
    }
}

#[async_trait]
impl MessageInjector for FileChangeInjector {
    fn name(&self) -> &str {
        "FileChangeInjector"
    }
    fn priority(&self) -> i32 {
        100
    }
    fn is_enabled(&self, context: &AgentRunContext) -> bool {
        run_tool_active(context, "bash", true)
    }

    async fn inject(
        &self,
        mut messages: Vec<AgentMessage>,
        context: &AgentRunContext,
        cancellation: CancellationToken,
    ) -> Result<Vec<AgentMessage>> {
        let changes = match self
            .source
            .read_file_changes(&context.user_id, context.project_id, cancellation.clone())
            .await
        {
            Ok(Some(changes)) if !changes.is_empty() => changes,
            Ok(_) => return Ok(messages),
            Err(_) => return Ok(messages),
        };

        if !messages.iter().any(|message| message.role == "user") {
            return Ok(messages);
        }

        let reminder = format!(
            "<system-reminder>\n# File Change Notification\nThe following changes have been made to your project files since the last sync:\n\n{changes}\nIMPORTANT: this context may or may not be relevant to your tasks. You should not respond to this context unless it is highly relevant to your task.\n</system-reminder>"
        );
        prepend_system_reminder(&mut messages, reminder, false);

        // Sync failure is deliberately non-fatal and does not undo injection.
        let _ = self
            .source
            .sync_vm_files(&context.user_id, context.project_id, cancellation)
            .await;
        Ok(messages)
    }
}

#[async_trait]
pub trait SkillContentSource: Send + Sync {
    async fn load_skill_instructions(
        &self,
        skill_name: &str,
        user_id: &str,
        project_id: Uuid,
        cancellation: CancellationToken,
    ) -> Result<String>;
}

struct CachedSkill {
    loaded_at: Instant,
    instructions: String,
}

pub struct SkillContentInjector {
    source: Arc<dyn SkillContentSource>,
    cache: Mutex<HashMap<String, CachedSkill>>,
    cache_ttl: Duration,
}

impl SkillContentInjector {
    pub fn new(source: Arc<dyn SkillContentSource>) -> Self {
        Self {
            source,
            cache: Mutex::new(HashMap::new()),
            cache_ttl: Duration::from_secs(10 * 60),
        }
    }

    pub fn with_cache_ttl(source: Arc<dyn SkillContentSource>, cache_ttl: Duration) -> Self {
        Self {
            source,
            cache: Mutex::new(HashMap::new()),
            cache_ttl,
        }
    }

    async fn load(
        &self,
        skill_name: &str,
        context: &AgentRunContext,
        cancellation: CancellationToken,
    ) -> Result<String> {
        let key = format!(
            "skill_{skill_name}_instructions_{}_{}",
            context.user_id, context.project_id
        );
        {
            let cache = self.cache.lock().await;
            if let Some(cached) = cache.get(&key) {
                if cached.loaded_at.elapsed() < self.cache_ttl && !cached.instructions.is_empty() {
                    return Ok(cached.instructions.clone());
                }
            }
        }

        let instructions = self
            .source
            .load_skill_instructions(
                skill_name,
                &context.user_id,
                context.project_id,
                cancellation,
            )
            .await?;
        self.cache.lock().await.insert(
            key,
            CachedSkill {
                loaded_at: Instant::now(),
                instructions: instructions.clone(),
            },
        );
        Ok(instructions)
    }
}

#[async_trait]
impl MessageInjector for SkillContentInjector {
    fn name(&self) -> &str {
        "SkillContentInjector"
    }
    fn priority(&self) -> i32 {
        50
    }
    fn is_enabled(&self, context: &AgentRunContext) -> bool {
        run_tool_active(context, "skill", true)
    }

    async fn inject(
        &self,
        mut messages: Vec<AgentMessage>,
        context: &AgentRunContext,
        cancellation: CancellationToken,
    ) -> Result<Vec<AgentMessage>> {
        let placeholders = messages
            .iter()
            .enumerate()
            .filter_map(|(index, message)| {
                if message.role != "tool" || message.name.as_deref() != Some("skill") {
                    return None;
                }
                let content = message.content_as_string().unwrap_or_default();
                if content.starts_with('[') && content.ends_with(']') {
                    Some((
                        index,
                        content.trim_matches(|c| c == '[' || c == ']').to_owned(),
                    ))
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();

        for (index, skill_name) in placeholders {
            // Loading failure retains the persisted placeholder.
            if let Ok(instructions) = self.load(&skill_name, context, cancellation.clone()).await {
                if let Some(message) = messages.get_mut(index) {
                    message.content = Some(AgentContent::Text(instructions));
                }
            }
        }
        Ok(messages)
    }
}

#[async_trait]
pub trait TodoStore: Send + Sync {
    async fn load_json(
        &self,
        user_id: &str,
        project_id: Uuid,
        chat_id: Uuid,
        cancellation: CancellationToken,
    ) -> Result<Option<String>>;
}

pub struct TodoListInjector {
    todos: Arc<dyn TodoStore>,
}

impl TodoListInjector {
    pub fn new(todos: Arc<dyn TodoStore>) -> Self {
        Self { todos }
    }

    /// Render the raw stored JSON array into the SDK's compact task list.
    /// Malformed JSON, a non-array root, or a non-string present field makes
    /// the entire render a no-op; items missing id/content are skipped.
    pub fn render_todos_json(raw: &str) -> Option<String> {
        let value = serde_json::from_str::<Value>(raw).ok()?;
        let items = value.as_array()?;
        let mut rendered = String::new();
        for item in items {
            let object = item.as_object()?;
            let id = match object.get("id") {
                Some(value) => value.as_str()?,
                None => continue,
            };
            let content = match object.get("content") {
                Some(value) => value.as_str()?,
                None => continue,
            };
            let _ = id; // Presence is required; the compact rendering omits it.
            let status = match object.get("status") {
                Some(value) => Some(value.as_str()?),
                None => None,
            };
            let mark = match status {
                Some("in_progress") => "→",
                Some("completed") => "✓",
                Some("cancelled") => "×",
                _ => "·",
            };
            rendered.push_str(&format!("{mark} [{}] {content}\n", status.unwrap_or("")));
        }
        (!rendered.is_empty()).then_some(rendered)
    }
}

#[async_trait]
impl MessageInjector for TodoListInjector {
    fn name(&self) -> &str {
        "TodoListInjector"
    }
    fn priority(&self) -> i32 {
        105
    }

    async fn inject(
        &self,
        mut messages: Vec<AgentMessage>,
        context: &AgentRunContext,
        cancellation: CancellationToken,
    ) -> Result<Vec<AgentMessage>> {
        let rendered = match self
            .todos
            .load_json(
                &context.user_id,
                context.project_id,
                context.chat_id,
                cancellation,
            )
            .await
        {
            Ok(Some(raw)) => Self::render_todos_json(&raw),
            Ok(None) | Err(_) => None,
        };
        let Some(rendered) = rendered else {
            return Ok(messages);
        };
        if !messages.iter().any(|message| message.role == "user") {
            return Ok(messages);
        }

        let reminder = format!(
            "<system-reminder>\n# Current Todo List\nThis is the live task list for this chat session. Items were added either by\nyou (via todo_write) or DIRECTLY BY THE USER through the chat's task panel.\nTreat user-added items as explicit instructions — short user messages like\n\"go\", \"continue\", \"start\" or \"next\" refer to working this list: pick up the\nfirst pending item, keep exactly ONE item in_progress at a time, and update\nthe list via todo_write as you go.\n\n{rendered}\n</system-reminder>"
        );
        prepend_system_reminder(&mut messages, reminder, false);
        Ok(messages)
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct WebSearchContextInjector;

impl WebSearchContextInjector {
    pub const REMINDER: &'static str = "<system-reminder>\n# Web Search Enabled\nYou have web search capability enabled for this request.\nUse the `web_search` tool to search the internet when needed.\nAlways cite sources when using information from web search results.\n</system-reminder>";
}

#[async_trait]
impl MessageInjector for WebSearchContextInjector {
    fn name(&self) -> &str {
        "WebSearchContextInjector"
    }
    fn priority(&self) -> i32 {
        110
    }
    fn is_enabled(&self, context: &AgentRunContext) -> bool {
        run_tool_active(context, "web_search", context.web_search_enabled)
    }

    async fn inject(
        &self,
        mut messages: Vec<AgentMessage>,
        _context: &AgentRunContext,
        _cancellation: CancellationToken,
    ) -> Result<Vec<AgentMessage>> {
        prepend_system_reminder(&mut messages, Self::REMINDER.to_owned(), true);
        Ok(messages)
    }
}

/// Convenience source for hosts/tests that already have file-change content.
pub struct StaticFileChangeSource {
    pub changes: Option<String>,
}

#[async_trait]
impl FileChangeSource for StaticFileChangeSource {
    async fn read_file_changes(
        &self,
        _user_id: &str,
        _project_id: Uuid,
        _cancellation: CancellationToken,
    ) -> Result<Option<String>> {
        Ok(self.changes.clone())
    }

    async fn sync_vm_files(
        &self,
        _user_id: &str,
        _project_id: Uuid,
        _cancellation: CancellationToken,
    ) -> Result<()> {
        Ok(())
    }
}

/// Convenience skill source backed entirely by supplied values.
pub struct StaticSkillContentSource {
    pub skills: HashMap<String, String>,
}

#[async_trait]
impl SkillContentSource for StaticSkillContentSource {
    async fn load_skill_instructions(
        &self,
        skill_name: &str,
        _user_id: &str,
        _project_id: Uuid,
        _cancellation: CancellationToken,
    ) -> Result<String> {
        self.skills
            .get(skill_name)
            .cloned()
            .ok_or_else(|| AgentError::invalid(format!("unknown skill: {skill_name}")))
    }
}

/// Messages queued for a RUNNING agent.
///
/// Distinct from `SteeringStop`, which is a one-shot "stop at the next boundary"
/// bool carrying no content. This holds what the parent actually wants said, and
/// the loop drains it into the conversation as a user turn.
pub const STEERING_QUEUE_KEY: &str = "SteeringQueue";

#[derive(Default, Clone)]
pub struct SteeringQueue {
    pending: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    /// Wakes a running tool that is waiting on an event.
    ///
    /// Steering used to be read only AFTER a tool finished, so a message sent
    /// during a long wait — or during a 600-second `wait_for_jobs` — sat in the
    /// queue until the wait expired. The user was talking to a tool that could
    /// not hear them. This lets the wait return the moment something arrives.
    signal: std::sync::Arc<tokio::sync::Notify>,
}

impl SteeringQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&self, message: impl Into<String>) {
        let text = message.into();
        if text.trim().is_empty() {
            return;
        }
        if let Ok(mut pending) = self.pending.lock() {
            pending.push(text);
        }
        // A stored NOTICE is kept, so a waiter registered after the push still
        // sees it — `notify_waiters` alone would be missed.
        self.signal.notify_one();
    }

    /// Wait until a message is queued, or the cap elapses.
    ///
    /// Returns `true` when steering arrived, so a caller can stop waiting and
    /// let the loop deliver it.
    pub async fn wait_for_message(&self, cap: std::time::Duration) -> bool {
        if !self.is_empty() {
            return true;
        }
        let deadline = tokio::time::Instant::now() + cap;
        loop {
            let notified = self.signal.notified();
            if !self.is_empty() {
                return true;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return !self.is_empty();
            }
        }
    }

    /// Take everything queued. Exactly once: the loop calls this per turn.
    pub fn drain(&self) -> Vec<String> {
        match self.pending.lock() {
            Ok(mut pending) => std::mem::take(&mut *pending),
            Err(_) => Vec::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.pending.lock().map(|p| p.len()).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Results that finished while the agent was busy, waiting to be delivered.
///
/// omp auto-delivers a finished background job or subagent as a message. This
/// is the channel for that: producers push a one-line summary when work
/// completes, and the loop drains it at a turn boundary and appends it to the
/// conversation. Without it the model must poll — so a run that starts a build
/// and then does nothing useful is behaving correctly for the rules it was
/// given, which is not what we want.
pub const ASYNC_RESULTS_KEY: &str = "AsyncResults";

#[derive(Default, Clone)]
pub struct AsyncResults {
    pending: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    signal: std::sync::Arc<tokio::sync::Notify>,
}

impl AsyncResults {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&self, summary: impl Into<String>) {
        let text = summary.into();
        if text.trim().is_empty() {
            return;
        }
        if let Ok(mut pending) = self.pending.lock() {
            pending.push(text);
        }
        self.signal.notify_one();
    }

    pub fn drain(&self) -> Vec<String> {
        match self.pending.lock() {
            Ok(mut pending) => std::mem::take(&mut *pending),
            Err(_) => Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.pending.lock().map(|p| p.is_empty()).unwrap_or(true)
    }

    /// Wait until a result lands or the cap elapses. `true` means one is ready.
    pub async fn wait_for_result(&self, cap: std::time::Duration) -> bool {
        if !self.is_empty() {
            return true;
        }
        let deadline = tokio::time::Instant::now() + cap;
        loop {
            let notified = self.signal.notified();
            if !self.is_empty() {
                return true;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return !self.is_empty();
            }
        }
    }
}

#[cfg(test)]
mod steering_queue_tests {
    use super::*;

    #[test]
    fn a_message_is_delivered_exactly_once() {
        let queue = SteeringQueue::new();
        queue.push("focus on auth");
        assert_eq!(queue.drain(), vec!["focus on auth".to_owned()]);
        // A second drain must not replay it: the model would answer twice.
        assert!(queue.drain().is_empty());
    }

    #[test]
    fn messages_keep_their_order() {
        let queue = SteeringQueue::new();
        queue.push("first");
        queue.push("second");
        assert_eq!(queue.drain(), vec!["first".to_owned(), "second".to_owned()]);
    }

    #[test]
    fn blank_messages_are_ignored() {
        let queue = SteeringQueue::new();
        queue.push("   ");
        queue.push("");
        assert!(queue.is_empty());
    }

    #[test]
    fn clones_share_one_queue() {
        let queue = SteeringQueue::new();
        let clone = queue.clone();
        clone.push("from the clone");
        // The context is cloned per tool call, so a clone that copied the vec
        // would silently drop every steering message.
        assert_eq!(queue.drain(), vec!["from the clone".to_owned()]);
    }
}

#[cfg(test)]
mod async_results_tests {
    use super::*;
    use std::time::Duration;

    /// A result queued while the agent was busy is delivered exactly once.
    ///
    /// Without this channel the model had to poll, so a run that started a build
    /// and then did nothing was behaving correctly for the rules it was given.
    #[test]
    fn a_result_is_delivered_exactly_once() {
        let channel = AsyncResults::new();
        channel.push("job-1 finished");
        assert!(!channel.is_empty());
        assert_eq!(channel.drain(), vec!["job-1 finished".to_owned()]);
        assert!(channel.is_empty(), "drained results do not repeat");
    }

    #[test]
    fn blank_results_are_ignored() {
        let channel = AsyncResults::new();
        channel.push("   ");
        assert!(channel.is_empty());
    }

    /// A waiter returns as soon as something lands, not at the cap.
    #[tokio::test]
    async fn a_waiter_wakes_on_arrival() {
        let channel = AsyncResults::new();
        let producer = channel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            producer.push("done");
        });
        let started = tokio::time::Instant::now();
        assert!(channel.wait_for_result(Duration::from_secs(5)).await);
        assert!(started.elapsed() < Duration::from_secs(2), "woke early");
    }

    /// An empty channel waits out the cap and reports nothing ready.
    #[tokio::test]
    async fn an_empty_channel_times_out_without_a_false_positive() {
        let channel = AsyncResults::new();
        assert!(!channel.wait_for_result(Duration::from_millis(120)).await);
    }
}
