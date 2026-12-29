use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};

use crate::Usage;

const MAX_STREAM_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug)]
pub(super) struct Reply {
    pub text: String,
    pub model: String,
    pub usage: Usage,
    pub truncated: bool,
}

pub(super) async fn read(
    stdout: impl AsyncRead + Unpin,
    requested: &str,
    effort: Option<&str>,
    progress: &(dyn Fn(usize) + Send + Sync),
) -> Result<Option<Reply>, String> {
    let matches_model = |actual: &str| {
        actual == requested
            || actual
                .strip_prefix(requested)
                .and_then(|suffix| suffix.strip_prefix('-'))
                .is_some_and(|value| {
                    super::valid_effort(value) && effort.is_none_or(|e| e == value)
                })
    };
    let mut lines = BufReader::new(stdout.take(MAX_STREAM_BYTES + 1)).lines();
    let mut model = None;
    let mut startup_failed = false;
    let mut reply = None;
    let mut received = 0usize;
    let mut reported = 0usize;
    while let Some(line) = lines
        .next_line()
        .await
        .map_err(|_| "Cannot read Grok Build stream")?
    {
        if line.trim().is_empty() {
            continue;
        }
        let frame: Value =
            serde_json::from_str(&line).map_err(|_| "Invalid Grok Build message stream")?;
        if reply.is_some() {
            return Err("Unexpected data after Grok Build's result".into());
        }
        let kind = frame["type"].as_str().unwrap_or_default();
        if kind == "error" || (kind == "result" && frame["is_error"] == true) {
            let hint = frame["message"]
                .as_str()
                .and_then(failure_hint)
                .or_else(|| {
                    frame["errors"]
                        .as_array()?
                        .iter()
                        .filter_map(Value::as_str)
                        .find_map(failure_hint)
                });
            return Err(hint
                .unwrap_or("Grok Build reported an error before completing the model turn.")
                .into());
        }
        if startup_failed {
            return Err("Grok Build did not confirm a model or subscription session.".into());
        }
        if kind == "system" && frame["subtype"] == "init" {
            if model.is_none() && frame["model"] == "unknown" {
                startup_failed = true;
                continue;
            }
            if model.is_some() || frame["apiKeySource"] != "oauth" {
                return Err(
                    "Grok Build requires a signed-in subscription; API-key fallback is disabled"
                        .into(),
                );
            }
            if !frame["tools"].as_array().is_some_and(Vec::is_empty)
                || frame
                    .get("mcp_servers")
                    .is_some_and(|v| !v.as_array().is_some_and(Vec::is_empty))
            {
                return Err(
                    "Grok Build advertised tools outside Lazyhand; refusing this session".into(),
                );
            }
            let actual = frame["model"].as_str().ok_or("Missing Grok Build model")?;
            if !matches_model(actual) {
                return Err(format!(
                    "Grok Build did not confirm the requested model `{requested}`"
                ));
            }
            model = Some(actual.to_owned());
            continue;
        }
        let Some(model) = &model else {
            return Err("Grok Build did not confirm subscription-only mode".into());
        };
        match kind {
            "stream_event" => {
                let event = &frame["event"];
                if event["content_block"]["type"].as_str().is_some_and(is_tool)
                    || event["delta"]["type"] == "input_json_delta"
                {
                    return Err("Grok Build attempted a native tool call".into());
                }
                if let Some(text) = event["delta"]["text"].as_str() {
                    received += text.len();
                    if reported == 0 || received.saturating_sub(reported) >= 2048 {
                        progress(received);
                        reported = received;
                    }
                }
            }
            "assistant" => {
                if !frame["message"]["model"]
                    .as_str()
                    .is_some_and(matches_model)
                {
                    return Err(format!("Grok Build response did not use `{requested}`"));
                }
                if frame["message"]["content"].as_array().is_some_and(|parts| {
                    parts
                        .iter()
                        .any(|part| part["type"].as_str().is_some_and(is_tool))
                }) {
                    return Err("Grok Build attempted a native tool call".into());
                }
            }
            "result" => {
                if frame["is_error"] != false
                    || frame["subtype"] != "success"
                    || frame["num_turns"].as_u64() != Some(1)
                    || !matches!(
                        frame["stop_reason"].as_str(),
                        Some("end_turn" | "max_tokens" | "stop_sequence")
                    )
                    || frame["modelUsage"]
                        .as_object()
                        .is_some_and(|usage| usage.keys().any(|name| !matches_model(name)))
                {
                    return Err("Grok Build could not complete a single subscription turn; check login, model access and usage limits".into());
                }
                let usage = &frame["usage"];
                let total_input = [
                    "input_tokens",
                    "cache_read_input_tokens",
                    "cache_creation_input_tokens",
                ]
                .into_iter()
                .filter_map(|name| usage[name].as_u64())
                .fold(0u64, u64::saturating_add);
                reply = Some(Reply {
                    text: frame["result"]
                        .as_str()
                        .ok_or("Grok Build returned no text")?
                        .to_owned(),
                    model: model.clone(),
                    truncated: frame["stop_reason"] == "max_tokens",
                    usage: Usage {
                        input_tokens: (total_input > 0).then_some(total_input),
                        output_tokens: usage["output_tokens"].as_u64().filter(|n| *n != 0),
                        ..Usage::default()
                    },
                });
            }
            "system" | "rate_limit_event" => {}
            _ => {
                return Err("Unexpected Grok Build event; only model responses are allowed".into());
            }
        }
    }
    if lines.into_inner().into_inner().limit() == 0 {
        return Err("Grok Build exceeded the stream limit".into());
    }
    Ok(reply)
}

pub(super) fn failure_hint(text: &str) -> Option<&'static str> {
    for line in text.lines().rev() {
        let line = line.to_ascii_lowercase();
        if line.contains("prompt is empty") || line.contains("failed to read prompt") {
            return Some("Grok Build could not read the sandboxed prompt.");
        }
        if line.contains("original loader not found") {
            return Some(
                "Grok Build could not start its background service: missing system loader. On NixOS check nix-ld.",
            );
        }
        if line.contains("command not found") && line.contains("grok-agent-host-supervisor") {
            return Some("Grok Build could not find required system commands in the sandbox.");
        }
        if line.contains("background service exited during startup") {
            return Some("Grok Build's background service failed to start in the sandbox.");
        }
        if line.contains("disabled headless") {
            return Some("Your team has disabled headless Grok Build sessions.");
        }
        if line.contains("not logged in")
            || line.contains("not authenticated")
            || line.contains("unauthorized")
            || line.contains("login expired")
        {
            return Some("Grok Build rejected the login. Run `grok login` outside Lazyhand.");
        }
        if line.contains("rate limit")
            || line.contains("usage limit")
            || line.contains("quota exceeded")
        {
            return Some("Grok Build reported a rate or usage limit.");
        }
        if line.contains("unknown model")
            || line.contains("model not found")
            || line.contains("unsupported model")
        {
            return Some("Grok Build rejected the configured model. Check `grok models`.");
        }
        if line.starts_with("bwrap:") {
            return Some("Bubblewrap could not set up the isolated Grok Build process.");
        }
        if line.contains("unexpected argument") || line.contains("unrecognized option") {
            return Some("The installed Grok Build CLI rejected a required startup option.");
        }
        if line.contains("connection refused")
            || line.contains("dns error")
            || line.contains("error sending request")
        {
            return Some("Grok Build could not reach the inference service.");
        }
    }
    None
}

fn is_tool(kind: &str) -> bool {
    matches!(
        kind,
        "tool_use" | "server_tool_use" | "tool_result" | "web_search_tool_result"
    )
}
