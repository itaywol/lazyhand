use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
#[cfg(target_os = "linux")]
use crate::ToolDefinition;

const INIT: &str = r#"{"type":"system","subtype":"init","apiKeySource":"oauth","model":"grok-4.7","tools":[],"mcp_servers":[]}"#;
const FINAL: &str = r#"{"type":"result","is_error":false,"subtype":"success","stop_reason":"end_turn","num_turns":1,"result":"{\"type\":\"final\",\"artifact\":{\"ok\":true}}","usage":{"input_tokens":8,"cache_read_input_tokens":2,"output_tokens":5}}"#;

#[tokio::test]
async fn validates_subscription_and_stream_without_executing_native_tools() {
    let received = AtomicUsize::new(0);
    let delta = r#"{"type":"stream_event","event":{"delta":{"type":"text_delta","text":"hello"}}}"#;
    let input = format!("{INIT}\n{delta}\n{FINAL}\n");
    let reply = stream::read(input.as_bytes(), "grok-4.7", Some("medium"), &|n| {
        received.store(n, Ordering::Relaxed)
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(received.load(Ordering::Relaxed), 5);
    assert_eq!(reply.usage.input_tokens, Some(10));
    assert_eq!(reply.usage.output_tokens, Some(5));
    let with_effort = input.replace("grok-4.7", "grok-4.7-medium");
    stream::read(with_effort.as_bytes(), "grok-4.7", Some("medium"), &|_| {})
        .await
        .unwrap()
        .unwrap();
    for input in [
        input.replace("oauth", "user"),
        input.replace("grok-4.7", "grok-4.6"),
        input.replace("grok-4.7", "grok-4.7-max"),
        input.replace("end_turn", "refusal"),
        input.replace("end_turn", "tool_use"),
        input.replace("\"num_turns\":1", "\"num_turns\":2"),
        input.replace("\"tools\":[]", "\"tools\":[\"Shell\"]"),
        input.replace("\"mcp_servers\":[]", "\"mcp_servers\":[{}]"),
        input.replace("\"is_error\":false", "\"is_error\":true"),
        input.replace("text_delta", "input_json_delta"),
        format!(
            "{INIT}\n{{\"type\":\"assistant\",\"message\":{{\"model\":\"grok-4.7\",\"content\":[{{\"type\":\"tool_use\"}}]}}}}\n{FINAL}"
        ),
        format!(
            "{INIT}\n{{\"type\":\"assistant\",\"message\":{{\"model\":\"grok-4.6\",\"content\":[]}}}}\n{FINAL}"
        ),
        INIT.into(),
        FINAL.into(),
        "not JSON".into(),
    ] {
        assert!(
            stream::read(input.as_bytes(), "grok-4.7", Some("medium"), &|_| {})
                .await
                .ok()
                .flatten()
                .is_none()
        );
    }
}

#[tokio::test]
async fn startup_placeholder_only_allows_a_sanitized_error() {
    let init = INIT.replace("grok-4.7", "unknown").replace("oauth", "user");
    let failure = json!({
        "type": "result", "subtype": "error_during_execution", "is_error": true,
        "num_turns": 0, "errors": ["Couldn't create session: Grok's background service exited during startup (exit status: 134): original loader not found (log: /private/path)"]
    });
    let input = format!("{init}\n{failure}\n");
    let err = stream::read(input.as_bytes(), "grok-4.7", None, &|_| {})
        .await
        .unwrap_err();
    assert!(err.contains("nix-ld") && !err.contains("/private"), "{err}");
    for frames in [FINAL.to_string(), format!("{INIT}\n{FINAL}")] {
        let input = format!("{init}\n{frames}");
        assert!(
            stream::read(input.as_bytes(), "grok-4.7", None, &|_| {})
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn cancellation_needs_neither_a_login_nor_an_executable() {
    let provider = GrokBuildProvider::new(
        "build".into(),
        "grok-4.7".into(),
        None,
        TokenLimits::default(),
    );
    let cx = CallContext::default();
    cx.cancel.cancel();
    assert!(matches!(
        provider.invoke("question".into(), &cx, &|_| {}).await,
        Err(ProviderError::Cancelled { .. })
    ));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn isolated_judge_and_agent_can_only_request_lazyhand_tools() {
    let Ok(bwrap) = which::which("bwrap") else {
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    std::fs::write(dir.join("auth.json"), "{}").unwrap();
    std::fs::write(dir.join("private"), "not mounted").unwrap();
    let stub = crate::test_support::write_stub(
        dir,
        &format!(
            r#"#!/bin/sh
set -eu
test "$PWD" = /work
test "$USER" = lh
command -v rm >/dev/null
if [ '{}' = true ]; then
  test "$NIX_LD" = /run/current-system/sw/share/nix-ld/lib/ld.so
  test -x "$NIX_LD"
  test -d "$NIX_LD_LIBRARY_PATH"
fi
test -z "${{XAI_API_KEY:-}}${{CURSOR_API_KEY:-}}${{AWS_PROFILE:-}}"
test "$GROK_DISABLE_API_KEY_AUTH" = 1
test -f "$GROK_HOME/auth.json"
test ! -e '{}/private'
test ! -e /work/workflow.lua
case " $* " in *" --sandbox lazyhand "*" --permission-mode dontAsk --tools todo_write "*) ;; *) exit 17;; esac
case " $* " in *" --prompt-file /tmp/lazyhand-prompt "*) ;; *) exit 18;; esac
case "$*" in *question*) exit 19;; esac
test ! -w /tmp/lazyhand-prompt
prompt=''
while IFS= read -r line || [ -n "$line" ]; do prompt="$prompt$line"; done < /tmp/lazyhand-prompt
test -n "$prompt"
case "$prompt" in
  *broken-question*) printf 'sensitive sample %s\ngrok: -p -: prompt is empty\n' "$prompt" >&2; exit 1;;
esac
echo '{}'
case "$prompt" in
  *judge-question*) printf '%s\n' '{{"type":"result","subtype":"success","stop_reason":"end_turn","num_turns":1,"is_error":false,"result":"{{\"ok\":true}}"}}';;
  *tool-question*) printf '%s\n' '{{"type":"result","subtype":"success","stop_reason":"end_turn","num_turns":1,"is_error":false,"result":"{{\"type\":\"tool\",\"name\":\"fs.read\",\"arguments\":{{\"path\":\"README\"}}}}"}}';;
  *) printf '%s\n' '{}';;
esac
"#,
            std::path::Path::new("/run/current-system/sw/share/nix-ld/lib/ld.so").is_file(),
            dir.display(),
            INIT,
            FINAL
        ),
    );
    let mut provider = GrokBuildProvider::new(
        "build".into(),
        "grok-4.7".into(),
        Some("medium".into()),
        TokenLimits::default(),
    );
    provider.launcher = Some(sandbox::Launcher {
        bwrap,
        grok: stub,
        home: dir.to_owned(),
    });
    let cx = CallContext::default();
    let broken = format!("broken-question {}", "x".repeat(150_000));
    let error = provider
        .invoke(broken, &cx, &|_| {})
        .await
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("could not read the sandboxed prompt"),
        "{error}"
    );
    assert!(!error.contains("sensitive sample") && !error.contains("broken-question"));
    let request = DecisionRequest {
        prompt_name: "review".into(),
        prompt_hash: "a".into(),
        fixture_key_hash: "b".into(),
        state: json!("judge-question"),
        instructions: None,
        questions: indexmap::IndexMap::from([(
            "ok".into(),
            lazyhand_format::Question::Noul {
                instructions: "Is this correct?".into(),
                criteria: None,
            },
        )]),
        sanitized_inputs: Default::default(),
    };
    let answer = provider.decide(request, &cx).await.unwrap();
    assert!(matches!(
        answer.answers["ok"],
        crate::Answer::Noul { value: true, .. }
    ));
    let mut request = AgentCompletion {
        prompt_name: "plan".into(),
        messages: vec![AgentMessage::user("tool-question")],
        tools: vec![ToolDefinition {
            name: "fs.read".into(),
            description: "read".into(),
            parameters: json!({"type":"object"}),
        }],
        max_tokens: Some(20),
    };
    let turn = provider.complete(request.clone(), &cx).await.unwrap();
    assert_eq!(turn.finish, TurnFinish::ToolCalls);
    assert_eq!(
        turn.message.tool_calls[0].arguments,
        json!({"path":"README"})
    );
    request.tools.clear();
    assert!(provider.complete(request.clone(), &cx).await.is_err());
    request.messages = vec![AgentMessage::user("finish")];
    let turn = provider.complete(request, &cx).await.unwrap();
    assert_eq!(turn.finish, TurnFinish::Stop);
    assert_eq!(turn.message.content, r#"{"ok":true}"#);
}
