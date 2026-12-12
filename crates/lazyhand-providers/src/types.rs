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
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DecisionResponse {
    pub answers: IndexMap<String, Answer>,
    pub usage: Usage,
    pub model: String,
    pub raw: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderCaps {
    pub native_probabilities: bool,
    pub structured_output: bool,
    pub max_context: Option<u32>,
    pub uses_network: bool,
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
}
