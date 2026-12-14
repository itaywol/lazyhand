use lazyhand_format::FormatError;
use lazyhand_policy::{LimitError, PermissionError, ResolverError};
use lazyhand_providers::ProviderError;
use lazyhand_secrets::SecretError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum RuntimeError {
    #[error("format error: {0}")]
    Format(#[from] FormatError),

    #[error("Lua error: {0}")]
    Lua(String),

    #[error("policy error: {0}")]
    Policy(#[from] PermissionError),

    #[error("limit error: {0}")]
    Limit(#[from] LimitError),

    #[error("resolver error: {0}")]
    Resolver(#[from] ResolverError),

    #[error("provider error: {0}")]
    Provider(#[from] ProviderError),

    #[error("secret error: {0}")]
    Secret(#[from] SecretError),

    #[error("{0}")]
    ApprovalScript(String),

    #[error("input validation error: {0}")]
    InputValidation(String),

    #[error("output validation error: {0}")]
    OutputValidation(String),

    #[error("run cancelled")]
    Cancelled,

    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
}

impl From<mlua::Error> for RuntimeError {
    fn from(value: mlua::Error) -> Self {
        RuntimeError::Lua(value.to_string())
    }
}
