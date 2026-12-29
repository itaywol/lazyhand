use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use aws_credential_types::Credentials;
use aws_credential_types::provider::ProvideCredentials;
use indexmap::IndexMap;
use lazyhand_format::{NoulCriteria, Question};
use lazyhand_secrets::MapSecretProvider;
use serde_json::json;
use tokio::sync::Mutex;
use wiremock::matchers::{body_partial_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::{
    base_url, build_credentials_provider, check_credentials, sign_request, valid_region,
    validate_endpoint,
};
use crate::agent::{AgentBackend, AgentCompletion, AgentMessage, ToolDefinition, TurnFinish};
use crate::openai_compat::OpenAiCompatProvider;
use crate::types::{Answer, CallContext, DecisionProvider, DecisionRequest, ProviderError};

static ENV_LOCK: Mutex<()> = Mutex::const_new(());

struct EnvGuard {
    saved: Vec<(&'static str, Option<String>)>,
}

impl EnvGuard {
    fn set(vars: &[(&'static str, Option<&str>)]) -> Self {
        let mut saved = Vec::with_capacity(vars.len());
        for &(key, value) in vars {
            saved.push((key, std::env::var(key).ok()));
            // SAFETY: callers hold ENV_LOCK for the lifetime of this guard.
            unsafe {
                match value {
                    Some(v) => std::env::set_var(key, v),
                    None => std::env::remove_var(key),
                }
            }
        }
        Self { saved }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, value) in self.saved.iter().rev() {
            // SAFETY: callers hold ENV_LOCK until after this guard drops.
            unsafe {
                match value {
                    Some(v) => std::env::set_var(key, v),
                    None => std::env::remove_var(key),
                }
            }
        }
    }
}

fn synthetic_creds(session_token: Option<&str>) -> Credentials {
    Credentials::new(
        "AKIAIOSFODNN7EXAMPLE",
        "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
        session_token.map(str::to_string),
        None,
        "synthetic-test",
    )
}

fn sample_decision_request() -> DecisionRequest {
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
    DecisionRequest {
        prompt_name: "triage".into(),
        prompt_hash: "hash1".into(),
        fixture_key_hash: "key1".into(),
        state: json!("Advisory RUSTSEC-0001"),
        instructions: None,
        questions,
        sanitized_inputs: IndexMap::new(),
    }
}

#[test]
fn valid_region_and_base_url_reject_injection() {
    for region in [
        "us-east-1",
        "us-west-2",
        "eu-central-1",
        "ap-southeast-7",
        "il-central-1",
        "us-gov-east-1",
        "us-gov-west-1",
    ] {
        assert!(valid_region(region), "expected valid region: {region}");
        assert_eq!(
            base_url(region),
            format!("https://bedrock-runtime.{region}.amazonaws.com/openai/v1")
        );
    }

    let long_region = format!("us-east-{}", "1".repeat(60));
    for bad in [
        "",
        "us",
        "us-east",
        "us-east-0",
        "us-east-01",
        "US-EAST-1",
        " us-east-1",
        "us-east-1\n",
        "us-east-1.evil.com",
        "us-east-1/foo",
        "us-east-1@evil.com",
        "us-east-1:443",
        "us-east-1?a=b",
        "us-east-1#frag",
        "us--east-1",
        "-us-east-1",
        "us-east-1-",
        "us-east-1-extra-2",
        "a-east-1",
        long_region.as_str(),
    ] {
        assert!(!valid_region(bad), "expected invalid region: {bad:?}");
        assert_eq!(base_url(bad), "", "invalid region must not build URL");
    }
}

#[test]
fn validate_endpoint_enforces_exact_origin_and_path() {
    let exact = "https://bedrock-runtime.us-east-1.amazonaws.com/openai/v1/chat/completions";
    assert_eq!(validate_endpoint("us-east-1", exact).unwrap(), exact);

    for bad in [
        "http://bedrock-runtime.us-east-1.amazonaws.com/openai/v1/chat/completions",
        "https://bedrock-runtime.us-west-2.amazonaws.com/openai/v1/chat/completions",
        "https://attacker.example/openai/v1/chat/completions",
        "https://bedrock-runtime.us-east-1.amazonaws.com.attacker.example/openai/v1/chat/completions",
        "https://user:pass@bedrock-runtime.us-east-1.amazonaws.com/openai/v1/chat/completions",
        "https://bedrock-runtime.us-east-1.amazonaws.com:443/openai/v1/chat/completions",
        "https://bedrock-runtime.us-east-1.amazonaws.com:8443/openai/v1/chat/completions",
        "https://bedrock-runtime.us-east-1.amazonaws.com/openai/v1/chat/completions?x=1",
        "https://bedrock-runtime.us-east-1.amazonaws.com/openai/v1/chat/completions#frag",
        "https://bedrock-runtime.us-east-1.amazonaws.com/openai/v1/models",
        "https://bedrock-runtime.us-east-1.amazonaws.com/openai/v1/../openai/v1/chat/completions",
        "https://bedrock-mantle.us-east-1.api.aws/v1/chat/completions",
        "https://BEDROCK-RUNTIME.us-east-1.amazonaws.com/openai/v1/chat/completions",
    ] {
        assert!(
            validate_endpoint("us-east-1", bad).is_err(),
            "expected rejection for {bad}"
        );
    }
}

#[test]
fn sigv4_signing_uses_bedrock_service_and_deterministic_signature() {
    let endpoint = "https://bedrock-runtime.us-east-1.amazonaws.com/openai/v1/chat/completions";
    let body = br#"{"model":"us.xai.grok-4.7","messages":[{"role":"user","content":"hi"}]}"#;
    let time = UNIX_EPOCH + Duration::from_secs(1_767_000_000);

    let creds = synthetic_creds(None);
    let signed_a = sign_request("us-east-1", endpoint, body, &creds, time).unwrap();
    let signed_b = sign_request("us-east-1", endpoint, body, &creds, time).unwrap();

    let auth_header = signed_a.headers().get(http::header::AUTHORIZATION).unwrap();
    assert!(auth_header.is_sensitive());
    let auth = auth_header.to_str().unwrap();
    assert_eq!(
        auth,
        signed_b
            .headers()
            .get(http::header::AUTHORIZATION)
            .unwrap()
            .to_str()
            .unwrap()
    );
    assert!(auth.starts_with("AWS4-HMAC-SHA256 "), "{auth}");
    assert!(
        auth.contains("Credential=AKIAIOSFODNN7EXAMPLE/20251229/us-east-1/bedrock/aws4_request"),
        "{auth}"
    );
    assert!(
        auth.contains("SignedHeaders=content-type;host;x-amz-date,"),
        "{auth}"
    );
    assert!(!auth.contains(creds.secret_access_key()), "{auth}");
    assert_eq!(
        signed_a.headers().get("x-amz-date").unwrap(),
        "20251229T092000Z"
    );
    assert!(signed_a.headers().get("x-amz-security-token").is_none());

    let creds_with_token = synthetic_creds(Some("FwoGZXIvYXdzEXAMPLETOKEN"));
    let signed_tok = sign_request("us-east-1", endpoint, body, &creds_with_token, time).unwrap();
    let tok_header = signed_tok.headers().get("x-amz-security-token").unwrap();
    assert!(tok_header.is_sensitive());
    assert_eq!(tok_header.to_str().unwrap(), "FwoGZXIvYXdzEXAMPLETOKEN");
    let auth_tok = signed_tok
        .headers()
        .get(http::header::AUTHORIZATION)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(
        auth_tok.contains("SignedHeaders=content-type;host;x-amz-date;x-amz-security-token,"),
        "{auth_tok}"
    );
    assert_ne!(auth, auth_tok);

    let modified_body =
        br#"{"model":"global.xai.grok-4.7","messages":[{"role":"user","content":"hi"}]}"#;
    let signed_diff = sign_request("us-east-1", endpoint, modified_body, &creds, time).unwrap();
    assert_ne!(
        auth,
        signed_diff
            .headers()
            .get(http::header::AUTHORIZATION)
            .unwrap()
            .to_str()
            .unwrap()
    );

    assert!(
        sign_request(
            "us-east-1",
            "https://attacker.example/openai/v1/chat/completions",
            body,
            &creds,
            time,
        )
        .is_err()
    );
}

#[tokio::test]
async fn bedrock_provider_refuses_arbitrary_endpoint_without_sending_requests() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;

    let provider = OpenAiCompatProvider::new(
        "bedrock",
        format!("{}/openai/v1", server.uri()),
        "us.xai.grok-4.7",
        None,
        Arc::new(MapSecretProvider::new()),
    )
    .with_bedrock(super::BedrockAuth::new("us-east-1".into(), None));

    let err = provider
        .decide(sample_decision_request(), &CallContext::default())
        .await
        .unwrap_err();
    assert!(matches!(err, ProviderError::Unsupported { .. }), "{err}");

    let err = AgentBackend::complete(
        &provider,
        AgentCompletion {
            prompt_name: "p".into(),
            messages: vec![AgentMessage::user("hi")],
            tools: Vec::new(),
            max_tokens: None,
        },
        &CallContext::default(),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, ProviderError::Unsupported { .. }), "{err}");
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn bedrock_judge_and_agent_send_sigv4_headers_and_reuse_openai_compat_wire() {
    let server = MockServer::start().await;

    Mock::given(method("POST"))
        .and(path("/openai/v1/chat/completions"))
        .and(body_partial_json(json!({
            "model": "us.xai.grok-4.7",
            "reasoning_effort": "low"
        })))
        .respond_with(ResponseTemplate::new(400).set_body_string("json_schema unsupported"))
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/openai/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "model": "us.xai.grok-4.7",
            "choices": [{
                "message": { "content": "{\"needs_attention\": true}" }
            }],
            "usage": { "prompt_tokens": 40, "completion_tokens": 8 }
        })))
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/openai/v1/chat/completions"))
        .and(body_partial_json(json!({
            "tools": [{ "function": { "name": "fs_read" } }]
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "model": "us.xai.grok-4.7",
            "choices": [{
                "finish_reason": "tool_calls",
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_1",
                        "type": "function",
                        "function": {
                            "name": "fs_read",
                            "arguments": "{\"path\":\"Cargo.toml\"}"
                        }
                    }]
                }
            }],
            "usage": {
                "prompt_tokens": 12,
                "completion_tokens": 5,
                "completion_tokens_details": { "reasoning_tokens": 3 }
            }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let creds = synthetic_creds(Some("FwoGZXIvYXdzEXAMPLETOKEN"));
    let provider = OpenAiCompatProvider::new(
        "bedrock",
        base_url("us-east-1"),
        "us.xai.grok-4.7",
        None,
        Arc::new(MapSecretProvider::new()),
    )
    .with_bedrock(super::BedrockAuth::new("us-east-1".into(), None))
    .with_test_bedrock_transport(creds.clone(), server.uri())
    .with_reasoning_effort(Some("low".into()));

    let decision = provider
        .decide(sample_decision_request(), &CallContext::default())
        .await
        .unwrap();
    assert_eq!(
        decision.answers["needs_attention"],
        Answer::Noul {
            value: true,
            probability: None,
        }
    );
    assert_eq!(decision.usage.input_tokens, Some(40));

    let turn = AgentBackend::complete(
        &provider,
        AgentCompletion {
            prompt_name: "agent".into(),
            messages: vec![AgentMessage::user("inspect Cargo.toml")],
            tools: vec![ToolDefinition {
                name: "fs.read".into(),
                description: "read file".into(),
                parameters: json!({ "type": "object" }),
            }],
            max_tokens: Some(64),
        },
        &CallContext::default(),
    )
    .await
    .unwrap();
    assert_eq!(turn.finish, TurnFinish::ToolCalls);
    assert_eq!(turn.message.tool_calls[0].name, "fs.read");
    assert_eq!(turn.usage.reasoning_tokens, Some(3));

    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 3);
    for req in requests {
        let auth = req.headers.get("authorization").unwrap().to_str().unwrap();
        assert!(auth.starts_with("AWS4-HMAC-SHA256 "), "{auth}");
        assert!(auth.contains("/us-east-1/bedrock/aws4_request"), "{auth}");
        assert!(!auth.contains("Bearer"), "{auth}");
        assert!(!auth.contains(creds.secret_access_key()), "{auth}");
        assert!(req.headers.get("x-amz-date").is_some());
        assert_eq!(
            req.headers
                .get("x-amz-security-token")
                .unwrap()
                .to_str()
                .unwrap(),
            "FwoGZXIvYXdzEXAMPLETOKEN"
        );
    }
}

#[tokio::test]
async fn bedrock_tags_go_to_sts_only_and_denial_never_falls_back() {
    let def: crate::ProviderDef = serde_json::from_value(json!({
        "kind": "bedrock", "model": "us.xai.grok-4.7", "region": "us-east-1",
        "role_arn": "arn:aws:iam::123456789012:role/Bedrock",
        "session_tags": { "map-migrated": "mig123456789", "team": "Quality Assurance" }
    }))
    .unwrap();
    def.validate().unwrap();
    assert!(def.usage_label().contains("map-migrated"));
    assert!(!def.usage_label().contains("mig123456789"));
    let endpoint = format!("{}/chat/completions", base_url("us-east-1"));
    let source = synthetic_creds(None);
    for allowed in [true, false] {
        let server = MockServer::start().await;
        let mut auth = super::BedrockAuth::new("us-east-1".into(), None).with_role(&def);
        auth.set_test_transport(source.clone(), server.uri());
        let response = if allowed {
            ResponseTemplate::new(200).set_body_string(
                r#"<AssumeRoleResponse xmlns="https://sts.amazonaws.com/doc/2011-06-15/">
                <AssumeRoleResult><Credentials>
                <AccessKeyId>ASIATESTSESSION</AccessKeyId>
                <SecretAccessKey>temporary-test-secret</SecretAccessKey>
                <SessionToken>temporary-test-token</SessionToken>
                <Expiration>2099-01-01T00:00:00Z</Expiration>
                </Credentials></AssumeRoleResult></AssumeRoleResponse>"#,
            )
        } else {
            ResponseTemplate::new(403).set_body_string(
                "<ErrorResponse><Error><Code>AccessDenied</Code><Message>mig123456789</Message></Error></ErrorResponse>",
            )
        };
        Mock::given(method("POST"))
            .and(path("/"))
            .respond_with(response)
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/openai/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
            .expect(if allowed { 2 } else { 0 })
            .mount(&server)
            .await;
        let client = super::test_http_client();
        for _ in 0..2 {
            let reply = auth
                .post_json(
                    &client,
                    "aws",
                    &endpoint,
                    &json!({"messages":[]}),
                    &CallContext::default(),
                )
                .await;
            if !allowed {
                let message = reply.unwrap_err().to_string();
                assert!(message.contains("sts:TagSession"), "{message}");
                assert!(!message.contains("mig123456789"));
                break;
            }
            reply.unwrap();
        }
        let requests = server.received_requests().await.unwrap();
        let params: std::collections::BTreeMap<_, _> =
            url::form_urlencoded::parse(&requests[0].body).collect();
        assert_eq!(params["Action"], "AssumeRole");
        assert_eq!(params["RoleArn"], def.role_arn.as_deref().unwrap());
        assert_eq!(params["Tags.member.1.Key"], "map-migrated");
        assert_eq!(params["Tags.member.1.Value"], "mig123456789");
        assert_eq!(params["Tags.member.2.Key"], "team");
        assert_eq!(params["Tags.member.2.Value"], "Quality Assurance");
        for request in &requests[1..] {
            let auth = request.headers["authorization"].to_str().unwrap();
            assert!(auth.contains("Credential=ASIATESTSESSION/"));
            assert_eq!(
                request.headers["x-amz-security-token"],
                "temporary-test-token"
            );
            assert_eq!(
                request.body_json::<serde_json::Value>().unwrap(),
                json!({"messages":[]})
            );
        }
    }
}

#[test]
fn bedrock_rejects_invalid_roles_and_session_tags() {
    use std::collections::BTreeMap;
    let role = Some("arn:aws:iam::123456789012:role/team/Bedrock");
    let tags = BTreeMap::from([("team".to_owned(), "Engineering".to_owned())]);
    assert!(super::session::validate(role, &tags).is_ok());
    assert!(super::session::validate(None, &tags).is_err());
    assert!(super::session::validate(Some("arn:aws:iam::123456789012:user/Name"), &tags).is_err());
    for (key, value) in [
        ("TEAM", "duplicate"),
        ("aws:reserved", "x"),
        ("bad!", "x"),
        ("", "x"),
        (&"x".repeat(129), "x"),
        ("key", &"x".repeat(257)),
        ("ok", "bad\nvalue"),
    ] {
        let mut invalid = tags.clone();
        invalid.insert(key.into(), value.into());
        assert!(super::session::validate(role, &invalid).is_err());
    }
    let too_many = (0..51)
        .map(|i| (i.to_string(), "value".to_owned()))
        .collect();
    assert!(super::session::validate(role, &too_many).is_err());
}

#[tokio::test]
async fn bedrock_disables_redirects_redacts_secrets_and_honors_cancellation() {
    let redirect_target = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&redirect_target)
        .await;

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/openai/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("location", format!("{}/stolen", redirect_target.uri())),
        )
        .up_to_n_times(1)
        .mount(&server)
        .await;

    let creds = synthetic_creds(Some("FwoGZXIvYXdzEXAMPLETOKEN"));
    Mock::given(method("POST"))
        .and(path("/openai/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(403).set_body_string(format!(
            "denied akid={} secret={} token={}",
            creds.access_key_id(),
            creds.secret_access_key(),
            creds.session_token().unwrap(),
        )))
        .mount(&server)
        .await;

    let provider = OpenAiCompatProvider::new(
        "bedrock",
        base_url("us-east-1"),
        "global.xai.grok-4.7",
        None,
        Arc::new(MapSecretProvider::new()),
    )
    .with_bedrock(super::BedrockAuth::new("us-east-1".into(), None))
    .with_test_bedrock_transport(creds.clone(), server.uri());

    let req = AgentCompletion {
        prompt_name: "p".into(),
        messages: vec![AgentMessage::user("hi")],
        tools: Vec::new(),
        max_tokens: None,
    };

    let redirect_err = AgentBackend::complete(&provider, req.clone(), &CallContext::default())
        .await
        .unwrap_err();
    assert!(
        matches!(redirect_err, ProviderError::ApiStatus { status: 302, .. }),
        "{redirect_err}"
    );
    assert!(
        redirect_target
            .received_requests()
            .await
            .unwrap()
            .is_empty(),
        "redirect target must never receive signed credentials"
    );

    let denied_err = AgentBackend::complete(&provider, req.clone(), &CallContext::default())
        .await
        .unwrap_err();
    let msg = denied_err.to_string();
    assert!(!msg.contains(creds.access_key_id()), "{msg}");
    assert!(!msg.contains(creds.secret_access_key()), "{msg}");
    assert!(!msg.contains(creds.session_token().unwrap()), "{msg}");
    assert!(msg.contains("[redacted]"), "{msg}");

    let cx = CallContext::default();
    cx.cancel.cancel();
    let cancelled = AgentBackend::complete(&provider, req, &cx)
        .await
        .unwrap_err();
    assert!(
        matches!(cancelled, ProviderError::Cancelled { .. }),
        "{cancelled}"
    );
}

#[tokio::test]
async fn explicit_profile_is_not_superseded_by_aws_env_and_doctor_checks_credentials() {
    let _lock = ENV_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let creds_file = tmp.path().join("credentials");
    let config_file = tmp.path().join("config");
    std::fs::write(
        &creds_file,
        "[explicit]\naws_access_key_id = AKIAPROFILE000000001\naws_secret_access_key = profile-secret-not-real-0000000000000001\n",
    )
    .unwrap();
    std::fs::write(&config_file, "").unwrap();

    let creds_path = creds_file.to_string_lossy().into_owned();
    let config_path = config_file.to_string_lossy().into_owned();
    let _guard = EnvGuard::set(&[
        ("AWS_SHARED_CREDENTIALS_FILE", Some(creds_path.as_str())),
        ("AWS_CONFIG_FILE", Some(config_path.as_str())),
        ("AWS_EC2_METADATA_DISABLED", Some("true")),
        ("AWS_PROFILE", Some("other")),
        ("AWS_ACCESS_KEY_ID", Some("AKIAENV0000000000001")),
        (
            "AWS_SECRET_ACCESS_KEY",
            Some("env-secret-not-real-00000000000000000001"),
        ),
        ("AWS_SESSION_TOKEN", Some("env-session-token-not-real")),
    ]);

    let profile_provider = build_credentials_provider("us-east-1", Some("explicit"))
        .await
        .unwrap();
    let profile_creds = profile_provider.provide_credentials().await.unwrap();
    assert_eq!(profile_creds.access_key_id(), "AKIAPROFILE000000001");
    assert_eq!(
        profile_creds.secret_access_key(),
        "profile-secret-not-real-0000000000000001"
    );
    assert!(profile_creds.session_token().is_none());

    let missing_provider = build_credentials_provider("us-east-1", Some("missing"))
        .await
        .unwrap();
    assert!(missing_provider.provide_credentials().await.is_err());

    let default_provider = build_credentials_provider("us-east-1", None).await.unwrap();
    let default_creds = default_provider.provide_credentials().await.unwrap();
    assert_eq!(default_creds.access_key_id(), "AKIAENV0000000000001");

    assert!(
        check_credentials("us-east-1", Some("explicit"))
            .await
            .is_ok()
    );

    let missing_err = check_credentials("us-east-1", Some("missing"))
        .await
        .unwrap_err();
    assert!(
        !missing_err.contains("env-secret-not-real"),
        "{missing_err}"
    );
    assert!(
        !missing_err.contains("profile-secret-not-real"),
        "{missing_err}"
    );
    assert!(missing_err.contains("missing"), "{missing_err}");

    assert!(check_credentials("us-east-1.evil.com", None).await.is_err());
    assert!(
        check_credentials("us-east-1", Some("bad\nname"))
            .await
            .is_err()
    );
}
