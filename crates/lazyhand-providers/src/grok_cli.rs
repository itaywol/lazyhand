use async_trait::async_trait;
use serde_json::Value;

use crate::chat_schema::decide_chat_json;
use crate::types::{
    CallContext, CliAgent, DecisionProvider, DecisionRequest, DecisionResponse, ProviderCaps,
    ProviderError, TokenLimits,
};

mod invoke;
mod launch;

pub use invoke::{
    DEFAULT_GROK_COMMAND, GrokAuth, SCHEMA_FALLBACK_NOTE, extract_json_payload, format_cli_failure,
    json_schema_rejected, probe_auth, prompt_with_schema, resolve_command,
};
pub use launch::{
    CURSOR_MANAGED_GROK_MODEL, GROK_DISALLOWED_TOOLS, GROK_SYSTEM_PROMPT_MODEL, apply_isolated_env,
    apply_model_arg, cursor_managed_inference, disallowed_tools_for, grok_model_id,
    max_turns_reached, prompt_with_system, system_prompt_override_applies,
    system_prompt_override_rejected,
};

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
        req: DecisionRequest,
        cx: &CallContext,
    ) -> Result<DecisionResponse, ProviderError> {
        decide_chat_json(&self.id, req, |messages, schema| {
            let command = self.command.clone();
            let model = self.model.clone();
            let provider = self.id.clone();
            let cancel = cx.cancel.clone();
            async move {
                let system = message_content(&messages, 0);
                let user = message_content(&messages, 1);
                let reply = invoke::run_structured_prompt(
                    &command, &model, &system, &user, &schema, &cancel,
                )
                .await
                .map_err(|message| {
                    if message.contains("cancelled") {
                        ProviderError::Cancelled {
                            provider: provider.clone(),
                        }
                    } else if message.starts_with("grok exited")
                        || message.starts_with("grok CLI")
                        || message.starts_with("failed to spawn grok")
                    {
                        ProviderError::Unsupported {
                            provider: provider.clone(),
                            message,
                        }
                    } else {
                        ProviderError::InvalidOutput {
                            provider: provider.clone(),
                            message,
                        }
                    }
                })?;
                let content = reply
                    .structured
                    .as_ref()
                    .map(Value::to_string)
                    .unwrap_or(reply.text);
                Ok((
                    content,
                    reply.usage,
                    reply.model.unwrap_or(model),
                    reply.raw,
                ))
            }
        })
        .await
    }
}

fn message_content(messages: &[Value], index: usize) -> String {
    messages
        .get(index)
        .and_then(|message| message.get("content"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use indexmap::IndexMap;
    use lazyhand_format::Question;
    use serde_json::json;

    use super::*;
    use crate::test_support::write_stub;
    use crate::types::Answer;

    fn judge_request() -> DecisionRequest {
        DecisionRequest {
            prompt_name: "triage".into(),
            prompt_hash: "h".into(),
            fixture_key_hash: "k".into(),
            state: json!("item"),
            instructions: None,
            questions: IndexMap::from([(
                "ok".into(),
                Question::Noul {
                    instructions: "ok?".into(),
                    criteria: None,
                },
            )]),
            sanitized_inputs: IndexMap::new(),
        }
    }

    fn write_mode_stub(dir: &Path, mode: &str) -> PathBuf {
        std::fs::write(dir.join("mode"), mode).unwrap();
        write_stub(
            dir,
            r#"#!/usr/bin/env python3
import json, os, sys, time
mode = open(os.path.join(os.path.dirname(__file__), "mode")).read().strip()
argv = sys.argv[1:]
log_path = os.path.join(os.path.dirname(__file__), "calls.json")
calls = json.loads(open(log_path).read()) if os.path.exists(log_path) else []
calls.append(argv)
open(log_path, "w").write(json.dumps(calls))
if argv[:1] == ["whoami"]:
    print("You are not authenticated." if mode == "unauth" else "user@example.test")
    sys.exit(0)
if mode == "stderr":
    sys.stderr.write("auth failed: token expired\n")
    sys.exit(1)
if mode == "invalid":
    print(json.dumps({"text": "not-json", "model": "grok"}))
    sys.exit(0)
if "--json-schema" in argv and mode == "reject-schema":
    sys.stderr.write("outputSchema (--json-schema) does not apply to Cursor-managed inference\n")
    sys.exit(1)
text = "note: --json-schema mentioned in model prose" if mode == "schema-in-output" else "{\"ok\": true}"
print(json.dumps({
    "text": text,
    "structured_output": {"ok": True} if "--json-schema" in argv or mode == "schema-in-output" else None,
    "model": "grok",
    "usage": {"input_tokens": 3, "output_tokens": 2},
}))
"#,
        )
    }

    #[tokio::test]
    async fn grok_cli_judge_parses_structured_output_and_rejects_invalid_json() {
        let tmp = tempfile::tempdir().unwrap();
        let ok = write_mode_stub(tmp.path(), "ok");
        let provider = GrokCliProvider::new("grok", ok.to_string_lossy(), "grok");
        let resp = provider
            .decide(judge_request(), &CallContext::default())
            .await
            .unwrap();
        assert_eq!(
            resp.answers["ok"],
            Answer::Noul {
                value: true,
                probability: None
            }
        );

        let bad_dir = tempfile::tempdir().unwrap();
        let bad = write_mode_stub(bad_dir.path(), "invalid");
        let err = GrokCliProvider::new("grok", bad.to_string_lossy(), "grok")
            .decide(judge_request(), &CallContext::default())
            .await
            .unwrap_err();
        let text = err.to_string();
        assert!(
            text.contains("not valid JSON") || text.contains("invalid structured output"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn grok_cli_surfaces_stderr_and_falls_back_when_json_schema_is_rejected() {
        let fail_dir = tempfile::tempdir().unwrap();
        let fail = write_mode_stub(fail_dir.path(), "stderr");
        let err = GrokCliProvider::new("grok", fail.to_string_lossy(), "grok")
            .decide(judge_request(), &CallContext::default())
            .await
            .unwrap_err();
        let text = err.to_string();
        assert!(text.contains("auth failed: token expired"), "{text}");
        assert!(!text.contains("invalid structured output"), "{text}");
        assert!(!text.contains("EOF while parsing"), "{text}");

        let fallback_dir = tempfile::tempdir().unwrap();
        let fallback = write_mode_stub(fallback_dir.path(), "reject-schema");
        let resp = GrokCliProvider::new("grok", fallback.to_string_lossy(), "grok")
            .decide(judge_request(), &CallContext::default())
            .await
            .unwrap();
        assert_eq!(
            resp.answers["ok"],
            Answer::Noul {
                value: true,
                probability: None
            }
        );
        let calls: Vec<Vec<String>> = serde_json::from_str(
            &std::fs::read_to_string(fallback_dir.path().join("calls.json")).unwrap(),
        )
        .unwrap();
        assert!(
            calls
                .iter()
                .any(|argv| argv.iter().any(|a| a == "--json-schema"))
        );
        assert!(
            calls
                .iter()
                .any(|argv| !argv.iter().any(|a| a == "--json-schema"))
        );
        assert!(calls.iter().any(|argv| {
            argv.windows(2).any(|pair| {
                pair[0] == "-p" && pair[1].contains("JSON Schema") && pair[1].contains("\"ok\"")
            })
        }));
    }

    #[tokio::test]
    async fn grok_cli_judge_keeps_valid_output_that_mentions_json_schema() {
        let tmp = tempfile::tempdir().unwrap();
        let command = write_mode_stub(tmp.path(), "schema-in-output");
        let resp = GrokCliProvider::new("grok", command.to_string_lossy(), "grok")
            .decide(judge_request(), &CallContext::default())
            .await
            .unwrap();
        assert_eq!(
            resp.answers["ok"],
            Answer::Noul {
                value: true,
                probability: None
            }
        );
        let calls: Vec<Vec<String>> =
            serde_json::from_str(&std::fs::read_to_string(tmp.path().join("calls.json")).unwrap())
                .unwrap();
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert!(calls[0].iter().any(|arg| arg == "--json-schema"));
    }
}
