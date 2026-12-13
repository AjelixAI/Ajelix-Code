use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// One observation per provider attempt, including failed and cancelled calls.
#[async_trait]
pub trait LlmCallObserver: Send + Sync {
    async fn on_llm_call(&self, record: LlmCallRecord, cancellation: CancellationToken);
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LlmCallRecord {
    pub provider_name: String,
    pub model_id: String,
    pub api_base: Option<String>,
    pub started_at: DateTime<Utc>,
    pub first_token_at: Option<DateTime<Utc>>,
    pub request_sent_at: Option<DateTime<Utc>>,
    pub ended_at: DateTime<Utc>,
    /// `Completed`, `Cancelled`, or `Failed`.
    pub status: String,
    pub error_code: Option<String>,
    pub request_bytes: usize,
    pub upstream_id: Option<String>,
    pub attempt: Option<u32>,
    pub prompt_tokens: Option<u64>,
    pub cached_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
    pub provider_reported_cost_usd: Option<f64>,
    pub explicit_cost_usd: Option<f64>,
    pub image_count: Option<u32>,
    pub image_size_px: Option<u32>,
    pub page_count: Option<u32>,
    pub audio_seconds: Option<u64>,
    pub user_agent: Option<String>,
    pub completion_text: Option<String>,
    pub reasoning_text: Option<String>,
    pub tenant_id: Option<String>,
    pub chat_id: Option<Uuid>,
    pub run_id: Option<Uuid>,
    pub agent_name: Option<String>,
    pub end_user_id: Option<String>,
    pub internal_user_id: Option<String>,
    pub workflow_definition_id: Option<String>,
    pub workflow_name: Option<String>,
    pub workflow_instance_id: Option<String>,
    pub project_id: Option<Uuid>,
    pub tags_csv: Option<String>,
    pub key_alias: Option<String>,
    pub provider_id: Option<Uuid>,
    pub operation: String,
    pub source: String,
}

impl LlmCallRecord {
    pub fn new(
        provider_name: impl Into<String>,
        model_id: impl Into<String>,
        started_at: DateTime<Utc>,
    ) -> Self {
        Self {
            provider_name: provider_name.into(),
            model_id: model_id.into(),
            api_base: None,
            started_at,
            first_token_at: None,
            request_sent_at: None,
            ended_at: Utc::now(),
            status: "Completed".into(),
            error_code: None,
            request_bytes: 0,
            upstream_id: None,
            attempt: None,
            prompt_tokens: None,
            cached_read_tokens: None,
            cache_write_tokens: None,
            completion_tokens: None,
            provider_reported_cost_usd: None,
            explicit_cost_usd: None,
            image_count: None,
            image_size_px: None,
            page_count: None,
            audio_seconds: None,
            user_agent: None,
            completion_text: None,
            reasoning_text: None,
            tenant_id: None,
            chat_id: None,
            run_id: None,
            agent_name: None,
            end_user_id: None,
            internal_user_id: None,
            workflow_definition_id: None,
            workflow_name: None,
            workflow_instance_id: None,
            project_id: None,
            tags_csv: None,
            key_alias: None,
            provider_id: None,
            operation: "chat".into(),
            source: "agent".into(),
        }
    }
}
