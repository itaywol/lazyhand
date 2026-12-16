use async_trait::async_trait;
use indexmap::IndexMap;
use lazyhand_format::Question;
use lazyhand_secrets::Redactor;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecisionRequest {
    pub prompt_name: String,
    pub prompt_hash: String,
    pub fixture_key_hash: String,
    pub state: Value,
    pub instructions: Option<String>,
    pub questions: IndexMap<String, Question>,
    pub sanitized_inputs: IndexMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Answer {
    Noul {
        value: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        probability: Option<f64>,
    },
    Choice {
        value: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        probabilities: Option<IndexMap<String, f64>>,
    },
    Score {
        value: f64,
        #[serde(skip_serializing_if = "Option::is_none")]
        probabilities: Option<Vec<f64>>,
    },
    Refusal,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DecisionResponse {
    pub answers: IndexMap<String, Answer>,
    pub usage: Usage,
    pub model: String,
    pub raw: Value,
}

/// Configured per-model token ceilings from `lazyhand.toml`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TokenLimits {
    pub max_context_tokens: Option<u64>,
    pub max_output_tokens: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderCaps {
    pub native_probabilities: bool,
    pub structured_output: bool,
    /// Context window when it fits in `u32`. Prefer [`Self::context_tokens`].
    pub max_context: Option<u32>,
    /// Context window in tokens. Unset means the runtime keeps the manifest ceiling.
    pub max_context_tokens: Option<u64>,
    /// Per-turn completion cap sent as `max_tokens` / `num_predict`.
    pub max_output_tokens: Option<u64>,
    pub uses_network: bool,
}

impl ProviderCaps {
    pub fn from_limits(
        native_probabilities: bool,
        structured_output: bool,
        limits: TokenLimits,
        default_context: Option<u64>,
        uses_network: bool,
    ) -> Self {
        let context = limits.max_context_tokens.or(default_context);
        Self {
            native_probabilities,
            structured_output,
            max_context: context.and_then(|n| u32::try_from(n).ok()),
            max_context_tokens: context,
            max_output_tokens: limits.max_output_tokens,
            uses_network,
        }
    }

    pub fn context_tokens(self) -> Option<u64> {
        self.max_context_tokens
            .or_else(|| self.max_context.map(u64::from))
    }
}

#[derive(Debug, Clone)]
pub struct CallContext {
    pub cancel: CancellationToken,
    pub redactor: Redactor,
}

impl Default for CallContext {
    fn default() -> Self {
        Self {
            cancel: CancellationToken::new(),
            redactor: Redactor::new(),
        }
    }
}

#[derive(Debug, Error)]
pub enum ProviderError {
    #[error("provider `{provider}` HTTP error: {message}")]
    Http { provider: String, message: String },

    #[error("provider `{provider}` returned HTTP {status}: {body}")]
    ApiStatus {
        provider: String,
        status: u16,
        body: String,
    },

    #[error("provider `{provider}` returned invalid structured output: {message}")]
    InvalidOutput { provider: String, message: String },

    #[error("provider `{provider}` secret error: {message}")]
    Secret { provider: String, message: String },

    #[error(
        "provider `{provider}` cannot send tools `{first}` and `{second}`: both map to wire name `{wire}`"
    )]
    ToolNameCollision {
        provider: String,
        first: String,
        second: String,
        wire: String,
    },

    #[error("fixture error for prompt `{prompt}`: {message}")]
    Fixture { prompt: String, message: String },

    #[error("provider `{provider}` call cancelled")]
    Cancelled { provider: String },

    #[error("unknown provider alias `{0}`")]
    UnknownProvider(String),
}

#[async_trait]
pub trait DecisionProvider: Send + Sync {
    fn id(&self) -> &str;
    fn capabilities(&self) -> ProviderCaps;

    fn base_url(&self) -> Option<&str> {
        None
    }

    /// Tool-calling backend when this provider can run an agent loop.
    fn as_agent(&self) -> Option<&dyn crate::agent::AgentBackend> {
        None
    }

    async fn decide(
        &self,
        req: DecisionRequest,
        cx: &CallContext,
    ) -> Result<DecisionResponse, ProviderError>;

    /// Caps after optional discovery. The default is [`Self::capabilities`].
    async fn resolved_capabilities(&self) -> ProviderCaps {
        self.capabilities()
    }
}
