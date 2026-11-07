use crate::message::AgentMessage;
use std::collections::VecDeque;
use tokio::sync::Mutex;

/// Run-local FIFO for user messages accepted while an agent run is active.
#[derive(Debug, Default)]
pub struct SteeringInbox {
    messages: Mutex<VecDeque<AgentMessage>>,
}

impl SteeringInbox {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn push(&self, message: AgentMessage) {
        self.messages.lock().await.push_back(message);
    }

    /// Returns all currently pending messages in FIFO order and removes them.
    pub async fn claim(&self) -> Vec<AgentMessage> {
        self.messages.lock().await.drain(..).collect()
    }

    pub async fn clear(&self) {
        self.messages.lock().await.clear();
    }
}
