use ajelix_agent::memory::{BranchResolver, InMemoryMessageStore, MessageStore};
use ajelix_agent::message::AgentMessage;
use ajelix_agent::tokenizer::Tokenizer;
use ajelix_agent::CancellationToken;
use chrono::{DateTime, Duration, Utc};
use std::sync::Arc;
use uuid::Uuid;

fn user(text: &str, parent: Option<Uuid>, version: Option<i32>, at: DateTime<Utc>) -> AgentMessage {
    let mut message = AgentMessage::user(text);
    message.parent_message_id = parent;
    message.version = version;
    message.created_at = at;
    message
}

fn assistant(text: &str, parent: Uuid, at: DateTime<Utc>) -> AgentMessage {
    let mut message = AgentMessage::assistant(text);
    message.parent_message_id = Some(parent);
    message.created_at = at;
    message
}

#[tokio::test]
async fn selected_version_replaces_slot_root_without_duplicating_it() {
    let store = Arc::new(InMemoryMessageStore::new(Tokenizer::default()));
    let resolver = BranchResolver::new(store.clone());
    let chat_id = Uuid::new_v4();
    let at = Utc::now();

    let root = user("hey", None, None, at - Duration::seconds(10));
    let root_reply = assistant("reply-orig", root.id, at - Duration::seconds(9));
    let v1 = user("hey", Some(root.id), Some(1), at - Duration::seconds(8));
    let v1_reply = assistant("reply-v1", v1.id, at - Duration::seconds(7));
    let v2 = user("hey", Some(root.id), Some(2), at - Duration::seconds(6));
    let v2_reply = assistant("reply-v2", v2.id, at - Duration::seconds(5));
    let next = user("hey2", Some(v2.id), None, at - Duration::seconds(4));

    store
        .save_messages(
            "user",
            chat_id,
            vec![
                root.clone(),
                root_reply.clone(),
                v1,
                v1_reply.clone(),
                v2.clone(),
                v2_reply.clone(),
                next.clone(),
            ],
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let result = resolver
        .resolve("user", chat_id, Some(next.id), CancellationToken::new())
        .await
        .unwrap();
    let ids = result
        .messages
        .iter()
        .map(|message| message.id)
        .collect::<Vec<_>>();
    let user_texts = result
        .messages
        .iter()
        .filter(|message| message.role == "user")
        .filter_map(|message| message.content_as_display_text())
        .collect::<Vec<_>>();

    assert_eq!(user_texts, vec!["hey", "hey2"]);
    assert!(ids.contains(&v2.id));
    assert!(!ids.contains(&root.id));
    assert!(!ids.contains(&root_reply.id));
    assert!(!ids.contains(&v1_reply.id));
    assert!(ids.contains(&v2_reply.id));
}

#[tokio::test]
async fn selected_version_preserves_turns_above_the_replaced_root() {
    let store = Arc::new(InMemoryMessageStore::new(Tokenizer::default()));
    let resolver = BranchResolver::new(store.clone());
    let chat_id = Uuid::new_v4();
    let at = Utc::now();

    let earlier = user("earlier", None, None, at - Duration::seconds(5));
    let root = user(
        "original",
        Some(earlier.id),
        None,
        at - Duration::seconds(4),
    );
    let selected = user(
        "replacement",
        Some(root.id),
        Some(1),
        at - Duration::seconds(3),
    );
    let selected_reply = assistant("selected reply", selected.id, at - Duration::seconds(2));
    let next = user("next", Some(selected.id), None, at - Duration::seconds(1));
    store
        .save_messages(
            "user",
            chat_id,
            vec![
                earlier.clone(),
                root.clone(),
                selected.clone(),
                selected_reply,
                next.clone(),
            ],
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let result = resolver
        .resolve("user", chat_id, Some(next.id), CancellationToken::new())
        .await
        .unwrap();
    let user_texts = result
        .messages
        .iter()
        .filter(|message| message.role == "user")
        .filter_map(|message| message.content_as_display_text())
        .collect::<Vec<_>>();
    assert_eq!(user_texts, vec!["earlier", "replacement", "next"]);
    assert!(!result.messages.iter().any(|message| message.id == root.id));
}

#[tokio::test]
async fn retry_from_slot_root_does_not_duplicate_the_question() {
    let store = Arc::new(InMemoryMessageStore::new(Tokenizer::default()));
    let resolver = BranchResolver::new(store.clone());
    let chat_id = Uuid::new_v4();
    let at = Utc::now();
    let question = "what are previous messages?";

    let root = user(question, None, None, at - Duration::seconds(30));
    let root_reply = assistant("first answer", root.id, at - Duration::seconds(29));
    let retry = user(question, Some(root.id), Some(1), at - Duration::seconds(20));
    let retry_reply = assistant("retry answer", retry.id, at - Duration::seconds(19));
    store
        .save_messages(
            "user",
            chat_id,
            vec![root.clone(), root_reply.clone(), retry.clone(), retry_reply],
            CancellationToken::new(),
        )
        .await
        .unwrap();

    // Production resolves at the slot root before appending the new retry row.
    let mut result = resolver
        .resolve("user", chat_id, Some(root.id), CancellationToken::new())
        .await
        .unwrap();
    result
        .messages
        .push(user(question, Some(root.id), Some(2), at));

    let question_count = result
        .messages
        .iter()
        .filter(|message| {
            message.role == "user" && message.content_as_display_text().as_deref() == Some(question)
        })
        .count();
    assert_eq!(question_count, 1);
    assert!(!result.messages.iter().any(|message| message.id == root.id));
    assert!(!result
        .messages
        .iter()
        .any(|message| message.id == root_reply.id));
    assert!(!result.messages.iter().any(|message| message.id == retry.id));
}
