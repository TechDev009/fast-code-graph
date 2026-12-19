use std::path::PathBuf;
use thiserror::Error;

/// Structured error type for `fcg-lsp` operations.
#[derive(Debug, Error)]
pub enum LspError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("invalid path: {0}")]
    InvalidPath(String),

    #[error("path escapes workspace root: {0}")]
    PathEscape(PathBuf),

    #[error("unsupported language for path: {0}")]
    UnsupportedLanguage(String),

    #[error("language server `{server}` not found on PATH (install `{hint}`)")]
    ServerNotFound { server: String, hint: String },

    #[error("language server `{server}` is temporarily unavailable after repeated crashes")]
    ServerUnhealthy { server: String },

    #[error("language server `{server}` is still indexing; retry shortly")]
    ServerStillLoading { server: String },

    #[error("LSP frame exceeded maximum size ({limit} bytes)")]
    FrameTooLarge { limit: usize },

    #[error("LSP protocol error: {0}")]
    Protocol(String),

    #[error("LSP request `{method}` timed out after {timeout_ms} ms")]
    Timeout { method: String, timeout_ms: u64 },

    #[error("LSP server returned RPC error {code}: {message}")]
    RpcError { code: i64, message: String },

    #[error("language server closed its connection unexpectedly")]
    ServerClosed,

    #[error("invalid input: {0}")]
    InvalidInput(String),

    #[error("internal lock poisoned")]
    LockPoisoned,
}

impl LspError {
    /// Returns a stable, machine-readable error code suitable for JSON-RPC/Tauri bridges.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Io(_) => "LSP_IO_ERROR",
            Self::Json(_) => "LSP_INVALID_JSON",
            Self::InvalidPath(_) => "LSP_INVALID_PATH",
            Self::PathEscape(_) => "LSP_PATH_ESCAPE",
            Self::UnsupportedLanguage(_) => "LSP_UNSUPPORTED_LANGUAGE",
            Self::ServerNotFound { .. } => "LSP_SERVER_NOT_FOUND",
            Self::ServerUnhealthy { .. } => "LSP_SERVER_UNHEALTHY",
            Self::ServerStillLoading { .. } => "LSP_SERVER_STILL_LOADING",
            Self::FrameTooLarge { .. } => "LSP_FRAME_TOO_LARGE",
            Self::Protocol(_) => "LSP_PROTOCOL_ERROR",
            Self::Timeout { .. } => "LSP_TIMEOUT",
            Self::RpcError { .. } => "LSP_RPC_ERROR",
            Self::ServerClosed => "LSP_SERVER_CLOSED",
            Self::InvalidInput(_) => "LSP_INVALID_INPUT",
            Self::LockPoisoned => "LSP_LOCK_POISONED",
        }
    }
}
