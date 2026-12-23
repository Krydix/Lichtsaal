//! Domain errors shared by every module. The HTTP adapter maps them to the
//! same status codes and error bodies as the original Go backend.

use std::fmt;

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    /// HTTP 404, code `not_found`.
    #[error("not found")]
    NotFound,
    /// HTTP 503, code `not_configured`.
    #[error("not configured")]
    NotConfigured,
    /// HTTP 409, code `conflict`. The message is rendered as `conflict: <detail>`
    /// (or just `conflict` when empty), like Go's wrapped `ErrConflict`.
    #[error("{}", conflict_message(.0))]
    Conflict(String),
    /// HTTP 503, code `vpn_unavailable`. Acquisition traffic may only leave
    /// through the tunnel; the string is the gate's human-readable reason.
    #[error("{0}")]
    VpnClosed(String),
    /// HTTP 503, code `sources_unreachable`. No release source answered; the
    /// same request can succeed a moment later.
    #[error("{0}")]
    Unreachable(String),
    /// Work was abandoned because its owner shut down or was cancelled.
    #[error("operation cancelled")]
    Cancelled,
    /// HTTP 400, code `invalid_request`. Also used for every other failure,
    /// matching the Go API where unclassified errors were reported as 400.
    #[error("{0}")]
    Invalid(String),
}

fn conflict_message(detail: &str) -> String {
    if detail.is_empty() { "conflict".to_string() } else { format!("conflict: {detail}") }
}

pub type AppResult<T> = Result<T, AppError>;

impl AppError {
    pub fn invalid(message: impl fmt::Display) -> Self {
        Self::Invalid(message.to_string())
    }

    pub fn conflict(message: impl fmt::Display) -> Self {
        Self::Conflict(message.to_string())
    }

    pub fn is_not_found(&self) -> bool {
        matches!(self, Self::NotFound)
    }

    pub fn is_conflict(&self) -> bool {
        matches!(self, Self::Conflict(_))
    }

    pub fn is_cancelled(&self) -> bool {
        matches!(self, Self::Cancelled)
    }

    pub fn is_vpn_closed(&self) -> bool {
        matches!(self, Self::VpnClosed(_))
    }

    /// Prefixes the message of unclassified errors while keeping the class of
    /// classified ones, like `fmt.Errorf("context: %w", err)`.
    pub fn context(self, context: impl fmt::Display) -> Self {
        match self {
            Self::Invalid(message) => Self::Invalid(format!("{context}: {message}")),
            other => other,
        }
    }
}

impl From<rusqlite::Error> for AppError {
    fn from(error: rusqlite::Error) -> Self {
        match error {
            rusqlite::Error::QueryReturnedNoRows => Self::NotFound,
            other => Self::Invalid(other.to_string()),
        }
    }
}

impl From<serde_json::Error> for AppError {
    fn from(error: serde_json::Error) -> Self {
        Self::Invalid(error.to_string())
    }
}

impl From<std::io::Error> for AppError {
    fn from(error: std::io::Error) -> Self {
        Self::Invalid(error.to_string())
    }
}

impl From<anyhow::Error> for AppError {
    fn from(error: anyhow::Error) -> Self {
        match error.downcast::<AppError>() {
            Ok(app) => app,
            Err(other) => Self::Invalid(format!("{other:#}")),
        }
    }
}
