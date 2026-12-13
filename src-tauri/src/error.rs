use std::fmt::{Display, Formatter};

#[derive(Debug, Clone)]
pub struct AppError(pub String);

impl Display for AppError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for AppError {}

impl From<std::io::Error> for AppError {
    fn from(value: std::io::Error) -> Self {
        Self(value.to_string())
    }
}

impl From<serde_json::Error> for AppError {
    fn from(value: serde_json::Error) -> Self {
        Self(value.to_string())
    }
}

impl From<reqwest::Error> for AppError {
    fn from(value: reqwest::Error) -> Self {
        Self(value.to_string())
    }
}

impl From<crate::auth::AuthError> for AppError {
    fn from(value: crate::auth::AuthError) -> Self {
        Self(value.to_string())
    }
}

pub type Result<T, E = AppError> = std::result::Result<T, E>;

pub fn error(message: impl Into<String>) -> AppError {
    AppError(message.into())
}
