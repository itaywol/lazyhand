use async_trait::async_trait;

use crate::config::ProviderKind;
use crate::types::{
    CallContext, CliAgent, DecisionProvider, DecisionRequest, DecisionResponse, ProviderCaps,
    ProviderError, TokenLimits,
};

pub const DEFAULT_GROK_COMMAND: &str = "grok";

#[derive(Debug, Clone)]
pub struct GrokCliProvider {
    id: String,
    command: String,
    model: String,
    limits: TokenLimits,
}

impl GrokCliProvider {
    pub fn new(
        id: impl Into<String>,
        command: impl Into<String>,
        model: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            command: command.into(),
            model: model.into(),
            limits: TokenLimits::default(),
        }
    }

    pub fn with_token_limits(mut self, limits: TokenLimits) -> Self {
        self.limits = limits;
        self
    }

    pub fn command(&self) -> &str {
        &self.command
    }
}

#[async_trait]
impl DecisionProvider for GrokCliProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn capabilities(&self) -> ProviderCaps {
        ProviderCaps::from_limits(false, true, self.limits, None, false)
    }

    fn cli_agent(&self) -> Option<CliAgent> {
        Some(CliAgent {
            command: self.command.clone(),
            model: self.model.clone(),
        })
    }

    async fn decide(
        &self,
        _req: DecisionRequest,
        _cx: &CallContext,
    ) -> Result<DecisionResponse, ProviderError> {
        Err(ProviderError::Unsupported {
            provider: self.id.clone(),
            message: format!(
                "{} ({:?}) runs agent.run through the Grok CLI and does not implement judge",
                self.id,
                ProviderKind::GrokCli
            ),
        })
    }
}
