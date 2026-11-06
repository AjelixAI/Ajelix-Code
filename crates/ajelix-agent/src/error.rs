use serde::{Deserialize, Serialize};
use std::time::Duration;

pub type Result<T, E = AgentError> = std::result::Result<T, E>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    Provider,
    RateLimit,
    Http,
    Serialization,
    Timeout,
    Cancelled,
    Tool,
    ToolNotFound,
    ToolNotAllowed,
    Store,
    InvalidInput,
    CircuitOpen,
    BudgetExceeded,
    Orchestration,
}

/// Error information kept explicit so hosts never need to parse display text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentError {
    pub kind: ErrorKind,
    pub message: String,
    pub code: Option<String>,
    pub http_status: Option<u16>,
    pub recoverable: bool,
    pub retry_after_ms: Option<u64>,
}

impl AgentError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            code: None,
            http_status: None,
            recoverable: false,
            retry_after_ms: None,
        }
    }

    pub fn provider(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Provider, message)
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::InvalidInput, message)
    }

    pub fn cancelled() -> Self {
        Self::new(ErrorKind::Cancelled, "operation cancelled")
    }

    pub fn timeout(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Timeout, message)
    }

    pub fn recoverable(mut self, value: bool) -> Self {
        self.recoverable = value;
        self
    }

    pub fn with_code(mut self, code: impl Into<String>) -> Self {
        self.code = Some(code.into());
        self
    }

    pub fn with_status(mut self, status: u16) -> Self {
        self.http_status = Some(status);
        self
    }

    pub fn with_retry_after(mut self, delay: Duration) -> Self {
        self.retry_after_ms = Some(delay.as_millis().min(u64::MAX as u128) as u64);
        self
    }

    pub fn retry_after(&self) -> Option<Duration> {
        self.retry_after_ms.map(Duration::from_millis)
    }

    /// Matches the SDK's transient HTTP classes: 429, 502, 503 and 504.
    pub fn is_transient(&self) -> bool {
        self.recoverable
            || matches!(self.kind, ErrorKind::Timeout | ErrorKind::RateLimit)
            || matches!(self.http_status, Some(429 | 502 | 503 | 504))
    }
}

impl std::fmt::Display for AgentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for AgentError {}

impl From<serde_json::Error> for AgentError {
    fn from(value: serde_json::Error) -> Self {
        Self::new(ErrorKind::Serialization, value.to_string())
    }
}

impl From<reqwest::Error> for AgentError {
    fn from(value: reqwest::Error) -> Self {
        let status = value.status().map(|s| s.as_u16());
        let mut error = Self::new(ErrorKind::Http, value.to_string()).recoverable(true);
        error.http_status = status;
        error
    }
}
