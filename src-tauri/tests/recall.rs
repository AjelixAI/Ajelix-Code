use ajelix_agent::context::AgentRunContext;
use ajelix_agent::message::AgentToolCall;
use ajelix_agent::tools::{AgentTool, ToolExecutionContext};
use ajelix_agent::CancellationToken;
use ajelix_desktop_lib::engine_host::RecallTool;
use ajelix_desktop_lib::models::{ChatMessage, Project};
use ajelix_desktop_lib::storage::Storage;
use chrono::Utc;
use serde_json::json;
use std::sync::Arc;
use tempfile::TempDir;
use uuid::Uuid;

struct Fixture {
    _temp: TempDir,
    storage: Arc<Storage>,
    chat_id: String,
    other_chat_id: String,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let storage = Arc::new(Storage::new(temp.path().join("app-data")).unwrap());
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
        let chat_id = storage.create_chat("project", None).unwrap().id;
        let other_chat_id = storage.create_chat("project", None).unwrap().id;
        Self {
            _temp: temp,
            storage,
            chat_id,
            other_chat_id,
        }
    }

    fn add(&self, chat_id: &str, role: &str, content: &str, checkpoint: bool) -> String {
        let id = Uuid::new_v4().to_string();
        self.storage
            .append_message(
                chat_id,
                &ChatMessage {
                    id: id.clone(),
                    role: role.into(),
                    content: content.into(),
                    parent_message_id: None,
                    created_at: Utc::now().to_rfc3339(),
                    reasoning: None,
                    metadata: Some(json!({"Name": "read_file", "IsCheckpoint": checkpoint})),
                },
            )
            .unwrap();
        id
    }

    fn tool(&self) -> RecallTool {
        RecallTool::new(self.storage.clone())
    }

    fn context(&self, chat_id: &str) -> ToolExecutionContext {
        let run_context = AgentRunContext {
            user_id: "user".into(),
            chat_id: Uuid::parse_str(chat_id).unwrap(),
            project_id: Uuid::new_v4(),
            ..AgentRunContext::default()
        };
        ToolExecutionContext::new(
            &AgentToolCall::new("call-1", 0, "recall", "{}"),
            &run_context,
            CancellationToken::new(),
        )
    }
}

#[tokio::test]
async fn recall_by_id_returns_the_complete_original_observation() {
    let fixture = Fixture::new();
    let original = (1..=100)
        .map(|line| format!("line {line}: exact original text"))
        .collect::<Vec<_>>()
        .join("\n");
    let id = fixture.add(&fixture.chat_id.clone(), "tool", &original, false);

    let result = fixture
        .tool()
        .execute(
            json!({"id": id}),
            fixture.context(&fixture.chat_id.clone()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(!result.is_error);
    assert_eq!(result.output, original);
}

#[tokio::test]
async fn recall_by_id_cannot_read_another_chat() {
    let fixture = Fixture::new();
    let other_id = fixture.add(&fixture.other_chat_id.clone(), "tool", "secret", false);

    let result = fixture
        .tool()
        .execute(
            json!({"id": other_id}),
            fixture.context(&fixture.chat_id.clone()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(result.is_error);
    assert_eq!(result.error_code.as_deref(), Some("RECALL_NOT_FOUND"));
}

#[tokio::test]
async fn recall_search_returns_ids_and_snippets_but_not_checkpoints() {
    let fixture = Fixture::new();
    let needle = "needle: q52eN3Gee5NppVo";
    let wanted = fixture.add(&fixture.chat_id.clone(), "tool", needle, false);
    let checkpoint = fixture.add(&fixture.chat_id.clone(), "assistant", needle, true);

    let result = fixture
        .tool()
        .execute(
            json!({"query": "q52eN3Gee5NppVo"}),
            fixture.context(&fixture.chat_id.clone()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(!result.is_error);
    assert!(result.output.contains(&wanted));
    assert!(result.output.contains(needle));
    assert!(result.output.contains("tool=read_file"));
    assert!(!result.output.contains(&checkpoint));
}

#[tokio::test]
async fn recall_rejects_invalid_or_missing_arguments() {
    let fixture = Fixture::new();
    let invalid = fixture
        .tool()
        .execute(
            json!({"id": "not-a-guid"}),
            fixture.context(&fixture.chat_id.clone()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(invalid.error_code.as_deref(), Some("RECALL_INVALID_ID"));

    let missing = fixture
        .tool()
        .execute(
            json!({}),
            fixture.context(&fixture.chat_id.clone()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        missing.error_code.as_deref(),
        Some("RECALL_MISSING_ARGUMENT")
    );
}
