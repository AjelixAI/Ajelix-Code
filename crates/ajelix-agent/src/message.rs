use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AgentContent {
    Text(String),
    Parts(Vec<AgentContentPart>),
}

impl AgentContent {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Text(value) => Some(value),
            Self::Parts(_) => None,
        }
    }

    pub fn parts(&self) -> Option<&[AgentContentPart]> {
        match self {
            Self::Text(_) => None,
            Self::Parts(parts) => Some(parts),
        }
    }

    /// Display text omits injected system-reminder parts, matching the SDK.
    pub fn display_text(&self) -> Option<String> {
        match self {
            Self::Text(text) => Some(text.clone()),
            Self::Parts(parts) => {
                let text = parts
                    .iter()
                    .filter_map(|part| match part {
                        AgentContentPart::Text { text, .. }
                            if !text.contains("<system-reminder>") =>
                        {
                            Some(text.as_str())
                        }
                        _ => None,
                    })
                    .collect::<String>();
                (!text.is_empty()).then_some(text)
            }
        }
    }
}

impl From<String> for AgentContent {
    fn from(value: String) -> Self {
        Self::Text(value)
    }
}
impl From<&str> for AgentContent {
    fn from(value: &str) -> Self {
        Self::Text(value.to_owned())
    }
}
impl From<Vec<AgentContentPart>> for AgentContent {
    fn from(value: Vec<AgentContentPart>) -> Self {
        Self::Parts(value)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum AgentContentPart {
    #[serde(rename = "text")]
    Text { text: String },
    #[serde(rename = "file")]
    File { file: AgentFileData },
    #[serde(rename = "image_url")]
    ImageUrl { image_url: AgentImageUrlData },
}

impl AgentContentPart {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text { text: text.into() }
    }

    pub fn file(filename: impl Into<String>, file_data: impl Into<String>) -> Self {
        Self::File {
            file: AgentFileData {
                filename: filename.into(),
                file_data: file_data.into(),
            },
        }
    }

    pub fn image_url(url: impl Into<String>, detail: Option<String>) -> Self {
        Self::ImageUrl {
            image_url: AgentImageUrlData {
                url: url.into(),
                detail,
            },
        }
    }

    pub fn image_base64(data: &str, media_type: &str, detail: Option<String>) -> Self {
        Self::image_url(format!("data:{media_type};base64,{data}"), detail)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentFileData {
    pub filename: String,
    pub file_data: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentImageUrlData {
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Durable metadata attached to compaction checkpoints and Tier-1 epoch
/// watermarks so model history reconstruction is deterministic, prefix-cache
/// stable, and never drops the protected recent tail across turns.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CompactionMeta {
    /// For Tier-2 checkpoints: UUID of the first protected-tail message kept
    /// verbatim after the checkpoint. History reconstruction places the
    /// checkpoint before this message so recent turns are never lost.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protected_tail_start_id: Option<Uuid>,
    /// For persisted Tier-1 epoch watermarks: tool message IDs archived to
    /// compact stubs (full outputs remain intact on disk for `recall`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pruned_tool_ids: Vec<Uuid>,
    /// Assistant message IDs from completed earlier turns whose reasoning
    /// trace was cleared at a persisted Tier-1 epoch boundary.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cleared_reasoning_ids: Vec<Uuid>,
    /// Hierarchical L2 LSM epoch pyramid (`levels[0]` = recent epoch deltas,
    /// `levels[1]` = 12-epoch super-epochs, `levels[2]` = chapters, ...).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lsm_levels: Vec<Vec<String>>,
    /// Monotonic compaction epoch number (1, 2, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epoch_number: Option<u32>,
}

/// Internal sentinel role for persisted Tier-1 compaction watermarks.
/// Ignored by provider serialization and UI transcript rendering; consumed
/// by `reconstruct_model_history` so Tier-1 pruning is prefix-cache stable.
pub const COMPACTION_WATERMARK_ROLE: &str = "compaction_watermark";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentMessage {
    #[serde(default = "Uuid::new_v4")]
    pub id: Uuid,
    #[serde(rename = "Version", skip_serializing_if = "Option::is_none")]
    pub version: Option<i32>,
    #[serde(rename = "ParentMessageId", skip_serializing_if = "Option::is_none")]
    pub parent_message_id: Option<Uuid>,
    #[serde(rename = "CreatedAt", default = "Utc::now")]
    pub created_at: DateTime<Utc>,
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<AgentContent>,
    #[serde(rename = "ToolCalls", skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<AgentToolCall>>,
    #[serde(rename = "ToolCallId", skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(rename = "ToolName", skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refusal: Option<Value>,
    #[serde(rename = "Reasoning", skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    #[serde(rename = "ReasoningContent", skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
    #[serde(rename = "IsCheckpoint", skip_serializing_if = "Option::is_none")]
    pub is_checkpoint: Option<bool>,
    #[serde(rename = "Model", skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction_meta: Option<CompactionMeta>,
}

impl AgentMessage {
    pub fn new(role: impl Into<String>, content: impl Into<AgentContent>) -> Self {
        Self {
            id: Uuid::new_v4(),
            version: None,
            parent_message_id: None,
            created_at: Utc::now(),
            role: role.into(),
            content: Some(content.into()),
            tool_calls: None,
            tool_call_id: None,
            name: None,
            refusal: None,
            reasoning: None,
            reasoning_content: None,
            is_checkpoint: None,
            model: None,
            compaction_meta: None,
        }
    }

    pub fn system(content: impl Into<String>) -> Self {
        Self::new("system", AgentContent::Text(content.into()))
    }
    pub fn user(content: impl Into<String>) -> Self {
        Self::new("user", AgentContent::Text(content.into()))
    }
    pub fn user_parts(parts: Vec<AgentContentPart>) -> Self {
        Self::new("user", AgentContent::Parts(parts))
    }
    pub fn assistant(content: impl Into<String>) -> Self {
        Self::new("assistant", AgentContent::Text(content.into()))
    }

    pub fn user_with_file(text: &str, filename: &str, file_data: &str) -> Self {
        Self::user_parts(vec![
            AgentContentPart::text(text),
            AgentContentPart::file(filename, file_data),
        ])
    }

    pub fn user_with_image_url(text: &str, url: &str) -> Self {
        Self::user_parts(vec![
            AgentContentPart::text(text),
            AgentContentPart::image_url(url, None),
        ])
    }

    pub fn user_with_image_base64(text: &str, data: &str, media_type: &str) -> Self {
        Self::user_parts(vec![
            AgentContentPart::text(text),
            AgentContentPart::image_base64(data, media_type, None),
        ])
    }

    pub fn tool(
        call_id: impl Into<String>,
        name: impl Into<String>,
        content: impl Into<String>,
    ) -> Self {
        let mut message = Self::new("tool", AgentContent::Text(content.into()));
        message.tool_call_id = Some(call_id.into());
        message.name = Some(name.into());
        message
    }

    pub fn content_as_string(&self) -> Option<&str> {
        self.content.as_ref().and_then(AgentContent::as_str)
    }
    pub fn content_parts(&self) -> Option<&[AgentContentPart]> {
        self.content.as_ref().and_then(AgentContent::parts)
    }
    pub fn is_multipart_content(&self) -> bool {
        matches!(self.content, Some(AgentContent::Parts(_)))
    }
    pub fn content_as_display_text(&self) -> Option<String> {
        self.content.as_ref().and_then(AgentContent::display_text)
    }
    pub fn text(&self) -> String {
        self.content_as_display_text().unwrap_or_default()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentToolCall {
    pub id: String,
    #[serde(default)]
    pub index: usize,
    #[serde(rename = "type", default = "function_type")]
    pub kind: String,
    pub function: AgentToolCallFunction,
}

fn function_type() -> String {
    "function".to_owned()
}

impl AgentToolCall {
    pub fn new(
        id: impl Into<String>,
        index: usize,
        name: impl Into<String>,
        arguments: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            index,
            kind: function_type(),
            function: AgentToolCallFunction {
                name: name.into(),
                arguments: arguments.into(),
            },
        }
    }

    pub fn arguments<T: serde::de::DeserializeOwned>(&self) -> crate::Result<Option<T>> {
        if self.function.arguments.is_empty() {
            return Ok(None);
        }
        Ok(Some(serde_json::from_str(&self.function.arguments)?))
    }

    pub fn arguments_json(&self) -> crate::Result<Option<Value>> {
        self.arguments()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentToolCallFunction {
    pub name: String,
    pub arguments: String,
}
