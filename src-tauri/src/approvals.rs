use crate::error::{error, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalRequest {
    pub request_id: String,
    pub chat_id: String,
    pub tool: String,
    pub summary: String,
}

#[derive(Clone, Default)]
pub struct ApprovalBroker {
    inner: Arc<Mutex<HashMap<String, oneshot::Sender<bool>>>>,
}

impl ApprovalBroker {
    pub fn register(&self) -> Result<(String, oneshot::Receiver<bool>)> {
        let request_id = Uuid::new_v4().to_string();
        let (sender, receiver) = oneshot::channel();
        self.inner
            .lock()
            .map_err(|_| error("approval lock is poisoned"))?
            .insert(request_id.clone(), sender);
        Ok((request_id, receiver))
    }

    pub fn resolve(&self, request_id: &str, granted: bool) -> Result<()> {
        let sender = self
            .inner
            .lock()
            .map_err(|_| error("approval lock is poisoned"))?
            .remove(request_id)
            .ok_or_else(|| error("approval request not found or already resolved"))?;
        sender
            .send(granted)
            .map_err(|_| error("approval request is no longer active"))
    }

    pub fn remove(&self, request_id: &str) {
        if let Ok(mut pending) = self.inner.lock() {
            pending.remove(request_id);
        }
    }

    pub async fn wait(
        &self,
        request: ApprovalRequest,
        receiver: oneshot::Receiver<bool>,
        cancellation: Option<&CancellationToken>,
    ) -> Result<()> {
        let request_id = request.request_id.clone();
        let decision = async {
            if let Some(token) = cancellation {
                tokio::select! {
                    decision = receiver => decision.map_err(|_| error("approval request was closed")),
                    _ = token.cancelled() => Err(error("operation cancelled")),
                }
            } else {
                receiver
                    .await
                    .map_err(|_| error("approval request was closed"))
            }
        };
        let granted = match decision.await {
            Ok(granted) => granted,
            Err(e) => {
                self.remove(&request_id);
                return Err(e);
            }
        };
        self.remove(&request_id);
        if granted {
            Ok(())
        } else {
            Err(error("operation denied by user"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn approval_can_be_granted_or_denied() {
        let broker = ApprovalBroker::default();
        let (id, receiver) = broker.register().unwrap();
        broker.resolve(&id, true).unwrap();
        let request = ApprovalRequest {
            request_id: id,
            chat_id: "chat".into(),
            tool: "write".into(),
            summary: "Write".into(),
        };
        assert!(broker.wait(request, receiver, None).await.is_ok());
        assert!(broker.resolve("missing", false).is_err());
    }
}
