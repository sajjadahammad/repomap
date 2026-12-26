//! Error type and its mapping onto the CLI's exit-code contract.

use thiserror::Error;

pub type Result<T> = std::result::Result<T, CtxError>;

#[derive(Debug, Error)]
pub enum CtxError {
    #[error("{0}")]
    InvalidArgs(String),
    #[error("path is outside the workspace: {0}")]
    OutsideWorkspace(String),
    #[error("access to this path is blocked: {0}")]
    Blocked(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    PatchFailed(String),
    #[error("{0}")]
    ChecksFailed(String),
    #[error("{context}: {source}")]
    Io {
        context: String,
        source: std::io::Error,
    },
    #[error("index error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("serialization error: {0}")]
    Json(#[from] serde_json::Error),
}

impl CtxError {
    pub fn io(context: impl Into<String>, source: std::io::Error) -> Self {
        Self::Io {
            context: context.into(),
            source,
        }
    }

    /// Process exit code: 1 runtime, 2 invalid input, 3 not found, 4 patch/verify.
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Io { .. } | Self::Sqlite(_) | Self::Json(_) => 1,
            Self::InvalidArgs(_) | Self::OutsideWorkspace(_) | Self::Blocked(_) => 2,
            Self::NotFound(_) => 3,
            Self::PatchFailed(_) | Self::ChecksFailed(_) => 4,
        }
    }

    /// Stable machine-readable identifier.
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidArgs(_) => "invalid_args",
            Self::OutsideWorkspace(_) => "outside_workspace",
            Self::Blocked(_) => "blocked_path",
            Self::NotFound(_) => "not_found",
            Self::PatchFailed(_) => "patch_failed",
            Self::ChecksFailed(_) => "checks_failed",
            Self::Io { .. } => "io",
            Self::Sqlite(_) => "index",
            Self::Json(_) => "serialization",
        }
    }
}
