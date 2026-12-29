mod agent;
mod bedrock;
mod bindings;
mod chat_schema;
mod config;
mod doctor;
mod grok_build;
mod grok_cli;
mod hints;
mod mock;
mod ollama;
mod openai_compat;
mod presets;
mod registry;
mod systemone;
mod tool_names;
mod types;

pub use agent::{
    AgentBackend, AgentCompletion, AgentMessage, AgentRole, AgentToolCall, AgentTurn,
    ToolDefinition, TurnFinish, ensure_json_schema, parse_validated_json, schema_validation_errors,
};
pub use bindings::{
    provider_inventory, role_bindings, validate_draft_bindings, validate_run_bindings,
};
pub use chat_schema::{
    build_chat_system_prompt, build_questions_json_schema, parse_chat_structured_answers,
};
pub use config::{
    ApiKeyConfig, DEFAULT_OLLAMA_MODEL, DEFAULT_OLLAMA_URL, ProviderDef, ProviderKind, UserConfig,
    UserDefaults, resolve_ollama_env_url,
};
pub use doctor::{DoctorEntry, run_providers_doctor};
pub use grok_cli::{
    DEFAULT_GROK_COMMAND, GrokCliProvider, apply_isolated_env, apply_model_arg,
    disallowed_tools_for_route, extract_json_payload, format_cli_failure, json_schema_rejected,
    max_turns_reached, prompt_with_schema, prompt_with_system, system_prompt_override_applies,
    system_prompt_override_rejected,
};
pub use hints::{
    ConfigHint, HintFix, HintSeverity, apply_hint_fix, collect_config_hints, format_config_hints,
};
pub use mock::{
    AgentScriptStep, MockProvider, RecordedFixture, RecordingProvider, fixture_filename,
};
pub use ollama::{OllamaProvider, wsl_ollama_hints};
pub use openai_compat::OpenAiCompatProvider;
pub use presets::{PresetSpec, ProviderPreset, valid_alias};
pub use registry::{ProviderRegistry, extract_host_from_url};
pub use systemone::SystemOneProvider;
pub fn missing_provider_message() -> &'static str {
    "no model provider is configured; set providers.default in manifest.yaml and add [providers.<alias>] to lazyhand.toml"
}

pub use tool_names::{WireNames, wire_name};
pub use types::{
    Answer, CallContext, CliAgent, DecisionProvider, DecisionRequest, DecisionResponse,
    ProviderCaps, ProviderError, TokenLimits, Usage,
};

#[cfg(test)]
pub(crate) mod test_support {
    use std::path::{Path, PathBuf};

    pub fn write_stub(dir: &Path, body: &str) -> PathBuf {
        let path = dir.join("fake-grok");
        std::fs::write(&path, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&path).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&path, perms).unwrap();
        }
        path
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use indexmap::IndexMap;
    use lazyhand_format::{NoulCriteria, Question};
    use lazyhand_secrets::{MapSecretProvider, SecretName};
    use serde_json::json;
    use wiremock::matchers::{body_partial_json, header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    fn sample_request() -> DecisionRequest {
        let mut questions = IndexMap::new();
        questions.insert(
            "needs_attention".into(),
            Question::Noul {
                instructions: "Needs attention?".into(),
                criteria: Some(NoulCriteria {
                    yes: Some("Actionable".into()),
                    no: Some("Benign".into()),
                }),
            },
        );
        questions.insert(
            "severity".into(),
            Question::Choice {
                instructions: "Severity?".into(),
                criteria: IndexMap::from([
                    ("low".into(), "Minor".into()),
                    ("high".into(), "Serious".into()),
                ]),
            },
        );
        questions.insert(
            "confidence".into(),
            Question::Score {
                instructions: "Confidence 0..2".into(),
                criteria: vec!["low".into(), "med".into(), "high".into()],
            },
        );
        DecisionRequest {
            prompt_name: "triage-finding".into(),
            prompt_hash: "abc123".into(),
            fixture_key_hash: "key999".into(),
            state: json!("Advisory RUSTSEC-0001"),
            instructions: Some("Be conservative.".into()),
            questions,
            sanitized_inputs: IndexMap::from([
                ("id".into(), json!("RUSTSEC-0001")),
                ("api_response".into(), json!("[sensitive]")),
            ]),
        }
    }

    #[tokio::test]
    async fn systemone_provider_sends_bearer_and_returns_native_probabilities() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/systemone"))
            .and(header("authorization", "Bearer jev-secret-key"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "model": "jev-1.14",
                "answers": {
                    "needs_attention": { "value": true, "probability": 0.91 },
                    "severity": { "value": "high", "probabilities": { "low": 0.09, "high": 0.91 } },
                    "confidence": { "value": 2, "probabilities": [0.05, 0.15, 0.80] }
                },
                "usage": { "input_tokens": 120 }
            })))
            .mount(&server)
            .await;

        let secrets = Arc::new(MapSecretProvider::new().with("JEV_KEY", "jev-secret-key"));
        let prov = SystemOneProvider::new(
            "jev",
            format!("{}/v1/systemone", server.uri()),
            "jev-1.14",
            Some(SecretName::from("JEV_KEY")),
            secrets,
        );

        let resp = prov
            .decide(sample_request(), &CallContext::default())
            .await
            .unwrap();
        assert_eq!(resp.model, "jev-1.14");
        assert_eq!(
            resp.answers["needs_attention"],
            Answer::Noul {
                value: true,
                probability: Some(0.91)
            }
        );
        assert!(matches!(
            &resp.answers["severity"],
            Answer::Choice { value, probabilities: Some(_) } if value == "high"
        ));
        assert!(matches!(
            &resp.answers["confidence"],
            Answer::Score { value, probabilities: Some(_) } if (*value - 2.0).abs() < 1e-9
        ));
    }

    #[tokio::test]
    async fn ollama_provider_retries_once_on_invalid_json_and_omits_probability() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/chat"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "model": "gpt-oss:20b",
                "message": { "content": "not json at all" }
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;

        Mock::given(method("POST"))
            .and(path("/api/chat"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "model": "gpt-oss:20b",
                "message": { "content": "```json\n{\"needs_attention\": true, \"severity\": \"high\", \"confidence\": 2}\n```" },
                "prompt_eval_count": 50,
                "eval_count": 12
            })))
            .mount(&server)
            .await;

        let prov = OllamaProvider::new("ollama", server.uri(), "gpt-oss:20b");
        let resp = prov
            .decide(sample_request(), &CallContext::default())
            .await
            .unwrap();
        assert_eq!(
            resp.answers["needs_attention"],
            Answer::Noul {
                value: true,
                probability: None
            }
        );
        assert_eq!(
            resp.answers["severity"],
            Answer::Choice {
                value: "high".into(),
                probabilities: None
            }
        );
    }

    #[tokio::test]
    async fn openai_compat_provider_falls_back_on_400_and_omits_probabilities() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(body_partial_json(json!({ "reasoning_effort": "none" })))
            .respond_with(ResponseTemplate::new(400).set_body_string("json_schema unsupported"))
            .up_to_n_times(1)
            .expect(1)
            .mount(&server)
            .await;

        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(header("authorization", "Bearer groq-token"))
            .and(body_partial_json(json!({ "reasoning_effort": "none" })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "model": "openai/gpt-oss-20b",
                "choices": [{
                    "message": {
                        "content": "{\"needs_attention\": false, \"severity\": \"low\", \"confidence\": 1}"
                    }
                }],
                "usage": { "prompt_tokens": 80, "completion_tokens": 10, "cost": 0 }
            })))
            .mount(&server)
            .await;

        let secrets = Arc::new(MapSecretProvider::new().with("GROQ_KEY", "groq-token"));
        let config: UserConfig = toml::from_str(&format!(
            r#"
[providers.groq]
kind = "openai_compat"
base_url = "{}/v1"
model = "openai/gpt-oss-20b"
api_key = {{ secret = "GROQ_KEY" }}
reasoning_effort = "none"
"#,
            server.uri()
        ))
        .unwrap();
        let prov = ProviderRegistry::from_user_config(&config, secrets)
            .get("groq")
            .unwrap();

        let resp = prov
            .decide(sample_request(), &CallContext::default())
            .await
            .unwrap();
        assert_eq!(resp.usage.cost, Some(0.0));
        assert_eq!(
            resp.answers["needs_attention"],
            Answer::Noul {
                value: false,
                probability: None
            }
        );
    }

    #[tokio::test]
    async fn judge_retries_account_for_every_reply_even_when_validation_fails() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "choices": [{ "message": { "content": "{}" }}],
                "usage": { "prompt_tokens": 3, "cost": 0.125 }
            })))
            .expect(2)
            .mount(&server)
            .await;
        let provider = OpenAiCompatProvider::new(
            "compat",
            server.uri(),
            "m",
            None,
            Arc::new(MapSecretProvider::new()),
        );
        let err = provider
            .decide(sample_request(), &CallContext::default())
            .await
            .unwrap_err();
        let ProviderError::WithUsage { usage, .. } = err else {
            panic!("missing usage: {err}");
        };
        assert_eq!(usage.cost, Some(0.25));
        assert_eq!(usage.input_tokens, Some(6));
    }

    #[test]
    fn incomplete_cost_is_not_a_total() {
        for costs in [[None, Some(0.5)], [Some(0.5), None]] {
            let mut total = Usage::default();
            for (i, cost) in costs.into_iter().enumerate() {
                total.add_turn(
                    &Usage {
                        cost,
                        ..Default::default()
                    },
                    i as u32,
                );
            }
            assert!(json!(total).get("cost").is_none());
        }
    }

    #[tokio::test]
    async fn recording_and_replay_fixtures_censor_sensitive_and_detect_staleness() {
        let tmp = tempfile::tempdir().unwrap();
        let mock = Arc::new(MockProvider::new("mock"));
        mock.set_sticky_response(
            "triage-finding",
            MockProvider::simple_response(
                "jev-1.14",
                IndexMap::from([(
                    "needs_attention".into(),
                    Answer::Noul {
                        value: true,
                        probability: Some(0.88),
                    },
                )]),
            ),
        );

        let rec = RecordingProvider::new(mock, tmp.path());
        let req = sample_request();
        rec.decide(req.clone(), &CallContext::default())
            .await
            .unwrap();

        let replay = MockProvider::from_fixture_dir("fixtures", tmp.path());
        let replayed = replay
            .decide(req.clone(), &CallContext::default())
            .await
            .unwrap();
        assert_eq!(
            replayed.answers["needs_attention"],
            Answer::Noul {
                value: true,
                probability: Some(0.88)
            }
        );

        let mut stale_req = req;
        stale_req.fixture_key_hash = "different_hash".into();
        let err = replay
            .decide(stale_req, &CallContext::default())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("stale fixture"));
    }

    #[tokio::test]
    async fn config_registry_and_doctor() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/tags"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "models": [{ "name": "gpt-oss:20b" }]
            })))
            .mount(&server)
            .await;
        Mock::given(method("HEAD"))
            .and(path("/v1"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;

        let tmp = tempfile::tempdir().unwrap();
        unsafe {
            std::env::set_var("LAZYHAND_CONFIG_DIR", tmp.path().join("user-config"));
        }
        std::fs::write(
            tmp.path().join("lazyhand.toml"),
            format!(
                r#"
[providers.ollama]
kind = "ollama"
base_url = "{uri}"
model = "gpt-oss:20b"

[providers.mock]
kind = "mock"

[providers.compat]
kind = "openai_compat"
base_url = "{uri}/v1"
model = "gpt-4o-mini"
api_key = {{ secret = "OPENAI_KEY" }}
"#,
                uri = server.uri()
            ),
        )
        .unwrap();

        let (cfg, loaded) = UserConfig::load_with_defaults(Some(tmp.path())).unwrap();
        assert!(!loaded.is_empty());
        let nested = tmp.path().join("workflows").join("root");
        std::fs::create_dir_all(&nested).unwrap();
        let (nested_cfg, _) = UserConfig::load_with_defaults(Some(&nested)).unwrap();
        assert!(nested_cfg.providers.contains_key("compat"));
        let secrets = Arc::new(MapSecretProvider::new().with("OPENAI_KEY", "sk-test"));
        let reg = ProviderRegistry::from_user_config(&cfg, Arc::clone(&secrets) as _);
        assert!(reg.get("ollama").is_ok());
        assert!(reg.get("compat").is_ok());
        assert!(reg.get("missing").is_err());

        let report = run_providers_doctor(&cfg, secrets.as_ref()).await;
        assert!(report.iter().all(|e| e.reachable), "report={report:?}");
        assert_eq!(
            report
                .iter()
                .find(|e| e.alias == "compat")
                .unwrap()
                .api_key_present,
            Some(true)
        );
        unsafe {
            std::env::remove_var("LAZYHAND_CONFIG_DIR");
        }
    }

    #[tokio::test]
    async fn ollama_and_openai_agent_backends_parse_tool_calls() {
        let ollama = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/chat"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "model": "m",
                "done_reason": "stop",
                "message": {
                    "role": "assistant",
                    "content": "",
                    "tool_calls": [{
                        "function": { "name": "fs.read", "arguments": { "path": "a.txt" } }
                    }]
                },
                "prompt_eval_count": 3,
                "eval_count": 4
            })))
            .mount(&ollama)
            .await;
        let prov = OllamaProvider::new("ollama", ollama.uri(), "m");
        let turn = AgentBackend::complete(
            &prov,
            AgentCompletion {
                prompt_name: "p".into(),
                messages: vec![AgentMessage::user("hi")],
                tools: vec![ToolDefinition {
                    name: "fs.read".into(),
                    description: "read".into(),
                    parameters: json!({ "type": "object" }),
                }],
                max_tokens: Some(16),
            },
            &CallContext::default(),
        )
        .await
        .unwrap();
        assert_eq!(turn.finish, TurnFinish::ToolCalls);
        assert_eq!(turn.message.tool_calls[0].name, "fs.read");
        assert_eq!(turn.message.tool_calls[0].arguments["path"], json!("a.txt"));
        assert_eq!(turn.usage.input_tokens, Some(3));
        assert_eq!(turn.usage.output_tokens, Some(4));

        let openai = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(header("authorization", "Bearer sk-agent"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "model": "gpt",
                "choices": [{
                    "finish_reason": "tool_calls",
                    "message": {
                        "role": "assistant",
                        "content": null,
                        "tool_calls": [{
                            "id": "call_1",
                            "type": "function",
                            "function": {
                                "name": "shell.run",
                                "arguments": "{\"program\":\"echo\"}"
                            }
                        }]
                    }
                }],
                "usage": { "prompt_tokens": 8, "completion_tokens": 2, "cost": 0.000123 }
            })))
            .mount(&openai)
            .await;
        let secrets = Arc::new(MapSecretProvider::new().with("OPENAI_KEY", "sk-agent"));
        let compat = OpenAiCompatProvider::new(
            "compat",
            format!("{}/v1", openai.uri()),
            "gpt",
            Some(lazyhand_secrets::SecretName::from("OPENAI_KEY")),
            secrets,
        );
        let turn = AgentBackend::complete(
            &compat,
            AgentCompletion {
                prompt_name: "p".into(),
                messages: vec![AgentMessage::system("sys")],
                tools: Vec::new(),
                max_tokens: None,
            },
            &CallContext::default(),
        )
        .await
        .unwrap();
        assert_eq!(turn.finish, TurnFinish::ToolCalls);
        assert_eq!(turn.message.tool_calls[0].id, "call_1");
        assert_eq!(
            turn.message.tool_calls[0].arguments["program"],
            json!("echo")
        );
        assert_eq!(turn.usage.output_tokens, Some(2));
        assert_eq!(turn.usage.cost, Some(0.000123));
        assert!(compat.as_agent().is_some());
        let requests = openai.received_requests().await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap();
        assert!(body.get("reasoning_effort").is_none());
    }

    #[tokio::test]
    async fn openai_agent_sends_safe_tool_names_and_restores_them() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(body_partial_json(json!({
                "reasoning_effort": "low",
                "tools": [{ "function": { "name": "fs_read" } }],
                "messages": [{ "role": "tool", "name": "fs_read" }]
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "model": "gpt",
                "choices": [{
                    "finish_reason": "tool_calls",
                    "message": {
                        "role": "assistant",
                        "content": null,
                        "tool_calls": [{
                            "id": "call_2",
                            "type": "function",
                            "function": { "name": "fs_read", "arguments": "{}" }
                        }]
                    }
                }],
                "usage": { "prompt_tokens": 1, "completion_tokens": 1 }
            })))
            .mount(&server)
            .await;
        let compat = OpenAiCompatProvider::new(
            "compat",
            format!("{}/v1", server.uri()),
            "gpt",
            None,
            Arc::new(MapSecretProvider::new()),
        )
        .with_reasoning_effort(Some("low".into()));
        let turn = AgentBackend::complete(
            &compat,
            AgentCompletion {
                prompt_name: "p".into(),
                messages: vec![AgentMessage::tool("call_1", "fs.read", "{}")],
                tools: vec![ToolDefinition {
                    name: "fs.read".into(),
                    description: "read".into(),
                    parameters: json!({ "type": "object" }),
                }],
                max_tokens: None,
            },
            &CallContext::default(),
        )
        .await
        .unwrap();
        assert_eq!(turn.message.tool_calls[0].name, "fs.read");
    }

    #[test]
    fn provider_def_reads_token_caps_and_show_payload() {
        let parsed: UserConfig = toml::from_str(
            r#"
[providers.local]
kind = "ollama"
model = "llama"
max_context_tokens = 4096
max_output_tokens = 256
"#,
        )
        .unwrap();
        let def = &parsed.providers["local"];
        assert_eq!(def.max_context_tokens, Some(4096));
        assert_eq!(def.max_output_tokens, Some(256));
        assert_eq!(
            crate::ollama::context_from_show(&json!({
                "model_info": { "llama.context_length": 8192 }
            })),
            Some(8192)
        );
        assert_eq!(
            crate::ollama::context_from_show(&json!({
                "parameters": "num_ctx                        2048\nstop                           \"<|end|>\""
            })),
            Some(2048)
        );
        assert_eq!(
            crate::ollama::context_from_show(&json!({ "model": "missing" })),
            None
        );
    }

    #[tokio::test]
    async fn ollama_discovers_context_and_falls_back_when_offline() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/show"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "model_info": { "qwen2.context_length": 16384 }
            })))
            .mount(&server)
            .await;
        let discovered = OllamaProvider::new("ollama", server.uri(), "qwen")
            .resolved_capabilities()
            .await;
        assert_eq!(discovered.context_tokens(), Some(16384));
        assert_eq!(discovered.max_output_tokens, None);

        let configured = OllamaProvider::new("ollama", "http://127.0.0.1:9", "qwen")
            .with_token_limits(TokenLimits {
                max_context_tokens: Some(1024),
                max_output_tokens: Some(128),
            })
            .resolved_capabilities()
            .await;
        assert_eq!(configured.context_tokens(), Some(1024));
        assert_eq!(configured.max_output_tokens, Some(128));

        let offline = OllamaProvider::new("ollama", "http://127.0.0.1:9", "qwen")
            .resolved_capabilities()
            .await;
        assert_eq!(offline.context_tokens(), None);
        assert_eq!(offline.max_output_tokens, None);
    }

    #[tokio::test]
    async fn openai_agent_length_finish_captures_reasoning_tokens_and_partial_tool_call() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "model": "qwen",
                "choices": [{
                    "finish_reason": "length",
                    "message": {
                        "role": "assistant",
                        "content": "partial reply",
                        "reasoning": "long reasoning trace",
                        "tool_calls": [{
                            "id": "call_1",
                            "type": "function",
                            "function": {
                                "name": "drafts_write",
                                "arguments": "{\"name\":\"triage\",\"content\":\"unterminated"
                            }
                        }]
                    }
                }],
                "usage": {
                    "prompt_tokens": 500,
                    "completion_tokens": 8192,
                    "completion_tokens_details": { "reasoning_tokens": 7900 }
                }
            })))
            .mount(&server)
            .await;
        let compat = OpenAiCompatProvider::new(
            "compat",
            format!("{}/v1", server.uri()),
            "qwen",
            None,
            Arc::new(MapSecretProvider::new()),
        );
        let turn = AgentBackend::complete(
            &compat,
            AgentCompletion {
                prompt_name: "evolve".into(),
                messages: vec![AgentMessage::user("go")],
                tools: vec![ToolDefinition {
                    name: "drafts.write".into(),
                    description: "write".into(),
                    parameters: json!({ "type": "object" }),
                }],
                max_tokens: Some(8192),
            },
            &CallContext::default(),
        )
        .await
        .unwrap();
        assert_eq!(turn.finish, TurnFinish::Length);
        assert_eq!(turn.usage.reasoning_tokens, Some(7900));
        assert_eq!(turn.reasoning.as_deref(), Some("long reasoning trace"));
        assert_eq!(turn.message.tool_calls.len(), 1);
        assert_eq!(turn.message.tool_calls[0].name, "drafts.write");
    }

    #[test]
    fn schema_validation_explains_empty_object_where_array_expected() {
        let schema = json!({
            "type": "object",
            "required": ["labels"],
            "properties": {
                "labels": { "type": "array", "items": { "type": "string" } }
            }
        });
        let err = parse_validated_json(r#"{"labels":{}}"#, &schema)
            .unwrap_err()
            .to_string();
        assert!(err.contains("/labels"), "{err}");
        assert!(err.contains("empty Lua table"), "{err}");
        assert!(err.contains("json.array()"), "{err}");
    }
}
