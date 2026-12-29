mod sandbox;
mod stream;
#[cfg(test)]
mod tests;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::agent::{
    AgentBackend, AgentCompletion, AgentMessage, AgentRole, AgentToolCall, AgentTurn, TurnFinish,
};
use crate::chat_schema::{decide_chat_json, strip_code_fences};
use crate::types::{
    CallContext, DecisionProvider, DecisionRequest, DecisionResponse, ProviderCaps, ProviderError,
    TokenLimits,
};

pub(crate) fn preflight() -> Result<(), String> {
    sandbox::Launcher::discover().map(|_| ())
}

pub(crate) async fn check_login() -> Result<(), String> {
    sandbox::Launcher::discover()?.check_login().await
}

pub(crate) fn valid_effort(value: &str) -> bool {
    matches!(
        value,
        "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
    )
}

pub(crate) struct GrokBuildProvider {
    id: String,
    model: String,
    effort: Option<String>,
    limits: TokenLimits,
    #[cfg(test)]
    launcher: Option<sandbox::Launcher>,
}

impl GrokBuildProvider {
    pub(crate) fn new(
        id: String,
        model: String,
        effort: Option<String>,
        limits: TokenLimits,
    ) -> Self {
        Self {
            id,
            model,
            effort,
            limits,
            #[cfg(test)]
            launcher: None,
        }
    }

    async fn invoke(
        &self,
        prompt: String,
        cx: &CallContext,
        progress: &(dyn Fn(usize) + Send + Sync),
    ) -> Result<stream::Reply, ProviderError> {
        if cx.cancel.is_cancelled() {
            return Err(ProviderError::Cancelled {
                provider: self.id.clone(),
            });
        }
        let failed = |message: String| ProviderError::Unsupported {
            provider: self.id.clone(),
            message: cx.redactor.redact(&message),
        };
        #[cfg(test)]
        let launcher = self
            .launcher
            .clone()
            .map(Ok)
            .unwrap_or_else(sandbox::Launcher::discover);
        #[cfg(not(test))]
        let launcher = sandbox::Launcher::discover();
        let launcher = launcher.map_err(failed)?;
        let response = launcher.run(&self.model, self.effort.as_deref(), prompt, progress);
        tokio::select! {
            biased;
            _ = cx.cancel.cancelled() => Err(ProviderError::Cancelled { provider: self.id.clone() }),
            result = response => result.map_err(failed),
        }
    }

    async fn turn(
        &self,
        req: AgentCompletion,
        cx: &CallContext,
        progress: &(dyn Fn(usize) + Send + Sync),
    ) -> Result<AgentTurn, ProviderError> {
        let input = json!({
            "messages": req.messages, "tools": req.tools, "max_output_tokens": req.max_tokens,
        });
        let prompt = format!(
            "Act as one model turn in Lazyhand. Follow the supplied conversation, starting with its system instructions. \
             Never use any local tools. Only Lazyhand executes the tools in the list below. \
             Respond with exactly one JSON object, no prose or fences. To request one listed tool return \
             {{\"type\":\"tool\",\"name\":\"exact.name\",\"arguments\":{{}}}}. \
             To finish return {{\"type\":\"final\",\"artifact\":{{}}}}, where artifact is the JSON object matching the requested output schema. \
             Do not invent tool results. The next turn will contain them.\n{input}"
        );
        let reply = self.invoke(prompt, cx, progress).await?;
        let invalid = |message: &str| {
            ProviderError::InvalidOutput {
                provider: self.id.clone(),
                message: message.to_owned(),
            }
            .with_usage(reply.usage.clone())
        };
        let mut message = AgentMessage {
            role: AgentRole::Assistant,
            content: String::new(),
            name: None,
            tool_call_id: None,
            tool_calls: Vec::new(),
        };
        let finish = if reply.truncated
            || req
                .max_tokens
                .zip(reply.usage.output_tokens)
                .is_some_and(|(cap, used)| used > cap)
        {
            TurnFinish::Length
        } else {
            let response: Response =
                serde_json::from_str(strip_code_fences(&reply.text)).map_err(|_| {
                    invalid("Grok Build did not return a valid tool request or final artifact")
                })?;
            match response {
                Response::Tool { name, arguments } => {
                    if !req.tools.iter().any(|t| t.name == name) || !arguments.is_object() {
                        return Err(invalid(
                            "Grok Build requested an unavailable tool or invalid arguments",
                        ));
                    }
                    message.tool_calls.push(AgentToolCall {
                        id: format!("call_{}", req.messages.len()),
                        name,
                        arguments,
                    });
                    TurnFinish::ToolCalls
                }
                Response::Final { artifact } => {
                    message.content = artifact.to_string();
                    TurnFinish::Stop
                }
            }
        };
        Ok(AgentTurn {
            message,
            finish,
            model: reply.model,
            usage: reply.usage,
            reasoning: None,
        })
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
enum Response {
    Final { artifact: Value },
    Tool { name: String, arguments: Value },
}

#[async_trait]
impl DecisionProvider for GrokBuildProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn capabilities(&self) -> ProviderCaps {
        ProviderCaps::from_limits(false, true, self.limits, None, true)
    }

    fn as_agent(&self) -> Option<&dyn AgentBackend> {
        Some(self)
    }

    async fn decide(
        &self,
        req: DecisionRequest,
        cx: &CallContext,
    ) -> Result<DecisionResponse, ProviderError> {
        decide_chat_json(&self.id, req, |messages, schema| async move {
            let prompt = crate::prompt_with_schema(
                &format!(
                    "Answer this decision request without using tools. Conversation:\n{}",
                    Value::Array(messages)
                ),
                &schema,
            );
            let reply = self.invoke(prompt, cx, &|_| {}).await?;
            if reply.truncated {
                return Err(ProviderError::InvalidOutput {
                    provider: self.id.clone(),
                    message: "Grok Build reached its output limit".into(),
                }
                .with_usage(reply.usage));
            }
            let raw = json!({"model": reply.model, "usage": reply.usage});
            Ok((reply.text, reply.usage, reply.model, raw))
        })
        .await
    }
}

#[async_trait]
impl AgentBackend for GrokBuildProvider {
    fn id(&self) -> &str {
        &self.id
    }
    fn model(&self) -> &str {
        &self.model
    }
    async fn complete(
        &self,
        req: AgentCompletion,
        cx: &CallContext,
    ) -> Result<AgentTurn, ProviderError> {
        self.turn(req, cx, &|_| {}).await
    }
    async fn complete_with_progress(
        &self,
        req: AgentCompletion,
        cx: &CallContext,
        progress: &(dyn Fn(usize) + Send + Sync),
    ) -> Result<AgentTurn, ProviderError> {
        self.turn(req, cx, progress).await
    }
}
