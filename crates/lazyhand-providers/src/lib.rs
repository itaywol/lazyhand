mod chat_schema;
mod config;
mod doctor;
mod mock;
mod ollama;
mod openai_compat;
mod registry;
mod systemone;
mod types;

pub use chat_schema::{
    build_chat_system_prompt, build_questions_json_schema, parse_chat_structured_answers,
};
pub use config::{
    ApiKeyConfig, DEFAULT_OLLAMA_MODEL, DEFAULT_OLLAMA_URL, ProviderDef, ProviderKind, UserConfig,
    resolve_ollama_env_url,
};
pub use doctor::{DoctorEntry, run_providers_doctor};
pub use mock::{MockProvider, RecordedFixture, RecordingProvider, fixture_filename};
pub use ollama::{OllamaProvider, wsl_ollama_hints};
pub use openai_compat::OpenAiCompatProvider;
pub use registry::{ProviderRegistry, extract_host_from_url};
pub use systemone::SystemOneProvider;
pub use types::{
    Answer, CallContext, DecisionProvider, DecisionRequest, DecisionResponse, ProviderCaps,
    ProviderError, Usage,
};

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use indexmap::IndexMap;
    use lazyhand_format::Question;
    use lazyhand_secrets::{MapSecretProvider, SecretName};
    use serde_json::json;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    fn sample_request() -> DecisionRequest {
        let mut questions = IndexMap::new();
        questions.insert(
            "needs_attention".into(),
            Question::Noul {
                instructions: "Needs attention?".into(),
                criteria: None,
            },
        );
        let mut sev_criteria = IndexMap::new();
        sev_criteria.insert("low".into(), "Minor".into());
        sev_criteria.insert("high".into(), "Serious".into());
        questions.insert(
            "severity".into(),
            Question::Choice {
                instructions: "Severity?".into(),
                criteria: sev_criteria,
            },
        );
        DecisionRequest {
            prompt_name: "triage-finding".into(),
            prompt_hash: "abc123".into(),
            fixture_key_hash: "key999".into(),
            state: json!("Advisory RUSTSEC-0001"),
            instructions: None,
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
                    "severity": { "value": "high", "probabilities": { "low": 0.09, "high": 0.91 } }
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
        match &resp.answers["severity"] {
            Answer::Choice {
                value,
                probabilities,
            } => {
                assert_eq!(value, "high");
                assert!(probabilities.is_some());
            }
            other => panic!("unexpected answer: {other:?}"),
        }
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
                "message": { "content": "{\"needs_attention\": true, \"severity\": \"high\"}" },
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
    async fn openai_compat_provider_parses_structured_output_without_probabilities() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(header("authorization", "Bearer groq-token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "model": "openai/gpt-oss-20b",
                "choices": [{
                    "message": {
                        "content": "{\"needs_attention\": false, \"severity\": \"low\"}"
                    }
                }],
                "usage": { "prompt_tokens": 80, "completion_tokens": 10 }
            })))
            .mount(&server)
            .await;

        let secrets = Arc::new(MapSecretProvider::new().with("GROQ_KEY", "groq-token"));
        let prov = OpenAiCompatProvider::new(
            "groq",
            format!("{}/v1", server.uri()),
            "openai/gpt-oss-20b",
            Some(SecretName::from("GROQ_KEY")),
            secrets,
        );

        let resp = prov
            .decide(sample_request(), &CallContext::default())
            .await
            .unwrap();
        assert_eq!(
            resp.answers["needs_attention"],
            Answer::Noul {
                value: false,
                probability: None
            }
        );
    }

    #[tokio::test]
    async fn recording_and_replay_fixtures_censor_sensitive_and_detect_staleness() {
        let tmp = tempfile::tempdir().unwrap();
        let mock = Arc::new(MockProvider::new("mock"));
        let mut ans = IndexMap::new();
        ans.insert(
            "needs_attention".into(),
            Answer::Noul {
                value: true,
                probability: Some(0.88),
            },
        );
        mock.set_sticky_response(
            "triage-finding",
            MockProvider::simple_response("jev-1.14", ans),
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
}
