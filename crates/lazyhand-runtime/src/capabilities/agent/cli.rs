use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use lazyhand_format::PromptTemplate;
use lazyhand_providers::{
    AgentToolCall, CliAgent, ToolDefinition, Usage, apply_isolated_env, apply_model_arg,
    disallowed_tools_for_route, extract_json_payload, format_cli_failure, json_schema_rejected,
    max_turns_reached, prompt_with_schema, prompt_with_system, system_prompt_override_applies,
    system_prompt_override_rejected,
};
use lazyhand_telemetry::{EventKind, redact_json_value};
use mlua::Lua;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

use super::allow::AllowSet;
use super::bridge::McpBridge;
use super::dispatch::{dispatch_tool, record_tool_step, tool_outcome};
use super::{Limits, token_total, validate_artifact};
use crate::capabilities::CapabilityCx;

const TOOL_TIMEOUT_SEC: u64 = 6000;

pub(super) struct CliOutcome {
    pub artifact_raw: Option<Value>,
    pub text: String,
    pub stderr: String,
    pub raw_stdout: String,
    pub exit_failed: bool,
    pub steps: Vec<Value>,
    pub usage: Usage,
    pub turns_used: u32,
    pub stop_reason: String,
}

struct IsolatedHome {
    dir: tempfile::TempDir,
}

impl IsolatedHome {
    fn create(bridge_url: &str, token: &str) -> Result<Self, String> {
        let dir = tempfile::Builder::new()
            .prefix("lazyhand-grok-")
            .tempdir()
            .map_err(|err| format!("GROK_HOME create failed: {err}"))?;
        let path = dir.path();
        if let Some(home) = std::env::var_os("HOME") {
            let auth = PathBuf::from(home).join(".grok").join("auth.json");
            if auth.is_file() {
                let link = path.join("auth.json");
                #[cfg(unix)]
                std::os::unix::fs::symlink(&auth, &link)
                    .map_err(|err| format!("auth symlink failed: {err}"))?;
                #[cfg(windows)]
                std::os::windows::fs::symlink_file(&auth, &link)
                    .map_err(|err| format!("auth symlink failed: {err}"))?;
            }
        }
        let skills = path.join("bundled").join("skills");
        let config = format!(
            "[compat.claude]\nmcps = false\n\n[compat.cursor]\nmcps = false\n\n[workflows]\nenabled = false\n\n[skills]\nignore = [\"{}\"]\n\n[mcp_servers.lazyhand]\nurl = \"{bridge_url}\"\nheaders = {{ Authorization = \"Bearer {token}\" }}\ntool_timeout_sec = {TOOL_TIMEOUT_SEC}\n",
            skills.display()
        );
        std::fs::write(path.join("config.toml"), config)
            .map_err(|err| format!("GROK_HOME config failed: {err}"))?;
        Ok(Self { dir })
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }
}

#[derive(Clone, Copy)]
pub(super) struct CliRun<'a> {
    pub lua: &'a Lua,
    pub cx: &'a CapabilityCx,
    pub provider_alias: &'a str,
    pub prompt_id: &'a str,
    pub allow: &'a AllowSet,
    pub limits: &'a Limits,
    pub tools: &'a [ToolDefinition],
    pub system: &'a str,
    pub user: &'a str,
    pub schema: &'a Value,
    pub cli: &'a CliAgent,
    pub deadline: Instant,
}

pub(super) async fn run_cli_agent(run: CliRun<'_>) -> Result<CliOutcome, String> {
    if crate::process::isolation::is_restricted(run.cx) {
        return Err(crate::process::isolation::restricted_cli_provider_error(
            run.provider_alias,
            &run.cli.command,
            "agent.run",
        ));
    }
    let fold = !system_prompt_override_applies(run.cli.model.as_str());
    match run_cli_with_schema(&run, true, fold).await {
        Ok(outcome) if outcome_schema_rejected(&outcome) => {
            run_cli_with_schema(&run, false, fold || outcome_override_rejected(&outcome)).await
        }
        Err(err) if json_schema_rejected(&err) => run_cli_with_schema(&run, false, fold).await,
        other => other,
    }
}

async fn run_cli_with_schema(
    run: &CliRun<'_>,
    use_json_schema: bool,
    fold_system: bool,
) -> Result<CliOutcome, String> {
    match run_cli_agent_once(run, use_json_schema, fold_system).await {
        Ok(outcome) if !fold_system && outcome_override_rejected(&outcome) => {
            run_cli_agent_once(run, use_json_schema, true).await
        }
        Err(err) if !fold_system && system_prompt_override_rejected(&err) => {
            run_cli_agent_once(run, use_json_schema, true).await
        }
        other => other,
    }
}

fn outcome_override_rejected(outcome: &CliOutcome) -> bool {
    system_prompt_override_rejected(&outcome.stderr)
        || system_prompt_override_rejected(&outcome.raw_stdout)
        || system_prompt_override_rejected(&outcome.text)
}

async fn run_cli_agent_once(
    run: &CliRun<'_>,
    use_json_schema: bool,
    fold_system: bool,
) -> Result<CliOutcome, String> {
    let CliRun {
        lua,
        cx,
        provider_alias,
        prompt_id,
        allow,
        limits,
        tools,
        system,
        user,
        schema,
        cli,
        deadline,
        ..
    } = *run;
    let mut bridge = McpBridge::start(tools.to_vec()).await?;
    let home = IsolatedHome::create(&bridge.url, &bridge.token)?;
    let command = resolve_command(&cli.command)?;
    let prompted;
    let folded;
    let mut user_prompt = if use_json_schema {
        user
    } else {
        prompted = prompt_with_schema(user, schema);
        prompted.as_str()
    };
    if fold_system {
        folded = prompt_with_system(system, user_prompt);
        user_prompt = folded.as_str();
    }
    let mut child = spawn_grok(SpawnGrok {
        command: &command,
        grok_home: home.path(),
        cx,
        limits,
        system,
        user: user_prompt,
        schema,
        model: cli.model.as_str(),
        use_json_schema,
        fold_system,
    })?;
    let mut group = crate::process::ProcessGroupGuard::arm(&child);
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "grok stdout missing".to_string())?;
    let mut lines = BufReader::new(stdout).lines();
    let mut outcome = CliOutcome {
        artifact_raw: None,
        text: String::new(),
        stderr: String::new(),
        raw_stdout: String::new(),
        exit_failed: false,
        steps: Vec::new(),
        usage: Usage {
            input_tokens: Some(0),
            output_tokens: Some(0),
            ..Default::default()
        },
        turns_used: 0,
        stop_reason: "finished".into(),
    };
    let mut stderr = child.stderr.take();
    loop {
        if cx.cancel.is_cancelled() {
            crate::process::terminate_child(&mut child).await;
            group.disarm();
            outcome.stop_reason = "cancelled".into();
            break;
        }
        if Instant::now() >= deadline {
            crate::process::terminate_child(&mut child).await;
            group.disarm();
            outcome.stop_reason = "timeout".into();
            break;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        tokio::select! {
            biased;
            _ = cx.cancel.cancelled() => {
                crate::process::terminate_child(&mut child).await;
            group.disarm();
                outcome.stop_reason = "cancelled".into();
                break;
            }
            request = bridge.recv() => {
                let Some(request) = request else { break; };
                let result = dispatch_bridge(lua, cx, provider_alias, allow, &request.name, request.arguments, &mut outcome.steps).await;
                let _ = request.reply.send(result);
            }
            line = lines.next_line() => {
                match line {
                    Ok(Some(line)) => {
                        if !outcome.raw_stdout.is_empty() {
                            outcome.raw_stdout.push('\n');
                        }
                        outcome.raw_stdout.push_str(&line);
                        apply_stream_event(cx, prompt_id, provider_alias, &cli.model, &line, &mut outcome);
                    }
                    Ok(None) => {
                        if let Ok(Ok(status)) =
                            tokio::time::timeout(Duration::from_secs(2), child.wait()).await
                        {
                            outcome.exit_failed = !status.success();
                            outcome.stderr = read_stderr(stderr.take()).await;
                            note_max_turns(&mut outcome);
                            if outcome.exit_failed
                                && outcome.artifact_raw.is_none()
                                && outcome.text.is_empty()
                                && outcome.stop_reason != "max_steps"
                            {
                                return Err(format_cli_failure(
                                    status,
                                    &outcome.stderr,
                                    &outcome.raw_stdout,
                                ));
                            }
                        }
                        break;
                    }
                    Err(err) => {
                        crate::process::terminate_child(&mut child).await;
            group.disarm();
                        return Err(format!("grok stream failed: {err}"));
                    }
                }
            }
            status = child.wait() => {
                drain_lines(cx, prompt_id, provider_alias, &cli.model, &mut lines, &mut outcome).await;
                match status {
                    Ok(status) => {
                        outcome.exit_failed = !status.success();
                        outcome.stderr = read_stderr(stderr.take()).await;
                        note_max_turns(&mut outcome);
                        if outcome.exit_failed
                            && outcome.artifact_raw.is_none()
                            && outcome.text.is_empty()
                            && outcome.stop_reason != "max_steps"
                        {
                            return Err(format_cli_failure(
                                status,
                                &outcome.stderr,
                                &outcome.raw_stdout,
                            ));
                        }
                    }
                    Err(err) => return Err(format!("grok wait failed: {err}")),
                }
                break;
            }
            _ = tokio::time::sleep(remaining.min(Duration::from_millis(200))) => {}
        }
        if outcome.turns_used > limits.max_steps {
            crate::process::terminate_child(&mut child).await;
            group.disarm();
            outcome.stop_reason = "max_steps".into();
            break;
        }
        if token_total(&outcome.usage) > limits.max_tokens {
            crate::process::terminate_child(&mut child).await;
            group.disarm();
            outcome.stop_reason = "max_tokens".into();
            break;
        }
    }
    crate::process::terminate_child(&mut child).await;
    group.disarm();
    while let Ok(Some(request)) =
        tokio::time::timeout(Duration::from_millis(10), bridge.recv()).await
    {
        let result = dispatch_bridge(
            lua,
            cx,
            provider_alias,
            allow,
            &request.name,
            request.arguments,
            &mut outcome.steps,
        )
        .await;
        let _ = request.reply.send(result);
    }
    if outcome.stderr.is_empty() {
        outcome.stderr = read_stderr(stderr.take()).await;
    }
    drop(home);
    if outcome.artifact_raw.is_none()
        && let Some(payload) = extract_json_payload(&outcome.text)
            .or_else(|| extract_json_payload(&outcome.raw_stdout))
    {
        outcome.artifact_raw = Some(payload);
    }
    note_max_turns(&mut outcome);
    if outcome.artifact_raw.is_none()
        && outcome.stop_reason != "max_steps"
        && (outcome.exit_failed
            || (!outcome.stderr.trim().is_empty() && outcome.text.trim().is_empty()))
    {
        return Err(format_cli_failure(
            if outcome.exit_failed {
                "with error"
            } else {
                "0"
            },
            &outcome.stderr,
            if outcome.raw_stdout.trim().is_empty() {
                &outcome.text
            } else {
                &outcome.raw_stdout
            },
        ));
    }
    Ok(outcome)
}

fn note_max_turns(outcome: &mut CliOutcome) {
    if outcome.artifact_raw.is_some() {
        return;
    }
    if max_turns_reached(&outcome.stderr)
        || max_turns_reached(&outcome.raw_stdout)
        || max_turns_reached(&outcome.text)
    {
        outcome.stop_reason = "max_steps".into();
    }
}

fn outcome_schema_rejected(outcome: &CliOutcome) -> bool {
    if outcome.artifact_raw.is_some() {
        return false;
    }
    let failed = outcome.exit_failed || outcome.stop_reason == "error";
    let missing_output = extract_json_payload(&outcome.text).is_none()
        && extract_json_payload(&outcome.raw_stdout).is_none();
    if !failed && !missing_output {
        return false;
    }
    json_schema_rejected(&outcome.stderr)
        || json_schema_rejected(&outcome.raw_stdout)
        || json_schema_rejected(&outcome.text)
}

async fn dispatch_bridge(
    lua: &Lua,
    cx: &CapabilityCx,
    provider_alias: &str,
    allow: &AllowSet,
    name: &str,
    arguments: Value,
    steps: &mut Vec<Value>,
) -> Value {
    let call = AgentToolCall {
        id: format!("cli_{}", steps.len() + 1),
        name: name.to_string(),
        arguments: arguments.clone(),
    };
    let outcome = dispatch_tool(lua, cx, provider_alias, allow, &call).await;
    let (ok, result) = tool_outcome(outcome);
    record_tool_step(steps, cx.trace.redactor(), name, &arguments, ok, &result);
    let redacted = redact_json_value(cx.trace.redactor(), result);
    json!({
        "content": [{ "type": "text", "text": redacted.to_string() }],
        "isError": !ok
    })
}

struct SpawnGrok<'a> {
    command: &'a Path,
    grok_home: &'a Path,
    cx: &'a CapabilityCx,
    limits: &'a Limits,
    system: &'a str,
    user: &'a str,
    schema: &'a Value,
    model: &'a str,
    use_json_schema: bool,
    fold_system: bool,
}

fn spawn_grok(spawn: SpawnGrok<'_>) -> Result<tokio::process::Child, String> {
    let SpawnGrok {
        command,
        grok_home,
        cx,
        limits,
        system,
        user,
        schema,
        model,
        use_json_schema,
        fold_system,
    } = spawn;
    if crate::process::isolation::is_restricted(cx) {
        return Err(crate::process::isolation::restricted_cli_provider_error(
            "cli",
            &command.display().to_string(),
            "agent.run",
        ));
    }
    let mut cmd = Command::new(command);
    cmd.arg("-p").arg(user);
    if !fold_system {
        cmd.arg("--system-prompt-override").arg(system);
    }
    cmd.arg("--output-format")
        .arg("stream-json")
        .arg("--max-turns")
        .arg(limits.max_steps.to_string())
        .arg("--disallowed-tools")
        .arg(disallowed_tools_for_route(fold_system))
        .arg("--no-subagents")
        .arg("--no-plan")
        .arg("--disable-web-search")
        .arg("--no-memory")
        .arg("--permission-mode")
        .arg("default")
        .arg("--allow")
        .arg("MCPTool(lazyhand__*)");
    if use_json_schema {
        cmd.arg("--json-schema").arg(schema.to_string());
    }
    cmd.current_dir(cx.pkg.root.as_std_path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .env_clear();
    crate::process::isolate_process_group(&mut cmd);
    apply_model_arg(&mut cmd, model);
    apply_isolated_env(&mut cmd, grok_home);
    cmd.spawn()
        .map_err(|err| format!("failed to spawn grok: {err}"))
}

fn resolve_command(command: &str) -> Result<PathBuf, String> {
    if command.contains(std::path::MAIN_SEPARATOR) || command.contains('/') {
        let path = PathBuf::from(command);
        if path.is_file() {
            return Ok(path);
        }
        return Err(format!("grok CLI `{command}` was not found"));
    }
    which::which(command).map_err(|_| format!("grok CLI `{command}` was not found on PATH"))
}

fn apply_stream_event(
    cx: &CapabilityCx,
    prompt_id: &str,
    provider_alias: &str,
    model: &str,
    line: &str,
    outcome: &mut CliOutcome,
) {
    let Ok(event) = serde_json::from_str::<Value>(line) else {
        if outcome.text.is_empty() {
            outcome.text = line.trim().to_string();
        }
        return;
    };
    let kind = event["type"].as_str().unwrap_or("");
    match kind {
        "system" | "system/init" => {}
        "thinking" | "thought" => {
            if let Some(text) = event["data"]
                .as_str()
                .or_else(|| event["text"].as_str())
                .filter(|text| !text.is_empty())
            {
                emit_agent_progress(cx, prompt_id, "thinking", text, None);
            }
        }
        "assistant" => {
            outcome.turns_used = outcome.turns_used.saturating_add(1);
            if let Some(text) = assistant_text(&event) {
                emit_agent_progress(cx, prompt_id, "text", &text, None);
                outcome.text = text;
            }
            if let Some(usage) = usage_from(&event) {
                outcome.usage.add_turn(&usage, outcome.turns_used - 1);
                cx.trace.emit(EventKind::UsageUpdated, json!(usage));
            }
            cx.trace.emit(
                EventKind::AgentTurn,
                json!({
                    "turn": outcome.turns_used,
                    "prompt": prompt_id,
                    "provider": provider_alias,
                    "model": event["model"].as_str().or_else(|| event["message"]["model"].as_str()).unwrap_or(model),
                    "finish": "tool_calls",
                    "tool_calls": assistant_tool_calls(&event),
                    "text": outcome.text,
                }),
            );
        }
        "tool_call" => {
            let name = event["name"]
                .as_str()
                .or_else(|| event["toolName"].as_str())
                .unwrap_or("tool");
            emit_agent_progress(cx, prompt_id, "tool", name, event.get("arguments"));
        }
        "result" => {
            if let Some(usage) = usage_from(&event) {
                if outcome.turns_used == 0 {
                    outcome.turns_used = event["num_turns"].as_u64().unwrap_or(1) as u32;
                    outcome.usage.add_turn(&usage, 0);
                    cx.trace.emit(EventKind::UsageUpdated, json!(usage));
                    cx.trace.emit(
                        EventKind::AgentTurn,
                        json!({
                            "turn": outcome.turns_used,
                            "prompt": prompt_id,
                            "provider": provider_alias,
                            "model": model,
                            "finish": "stop",
                            "tool_calls": 0,
                        }),
                    );
                } else if outcome.usage.input_tokens == Some(0)
                    && outcome.usage.output_tokens == Some(0)
                {
                    outcome.usage = usage.clone();
                    cx.trace.emit(EventKind::UsageUpdated, json!(usage));
                }
            }
            if let Some(structured) = event
                .get("structured_output")
                .cloned()
                .filter(|v| !v.is_null())
            {
                outcome.artifact_raw = Some(structured);
            }
            if let Some(text) = event["result"].as_str() {
                outcome.text = text.to_string();
            }
            if event["subtype"]
                .as_str()
                .is_some_and(|s| s.contains("max_turn"))
                || max_turns_reached(event["result"].as_str().unwrap_or(""))
            {
                outcome.stop_reason = "max_steps".into();
            } else if event["is_error"] == true
                || event["subtype"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("error"))
            {
                outcome.stop_reason = "error".into();
            }
        }
        "error" => {
            outcome.stop_reason = "error".into();
            if let Some(message) = event["message"]
                .as_str()
                .or_else(|| event["error"].as_str())
            {
                outcome.text = message.to_string();
            }
        }
        _ => {}
    }
}

async fn drain_lines(
    cx: &CapabilityCx,
    prompt_id: &str,
    provider_alias: &str,
    model: &str,
    lines: &mut tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
    outcome: &mut CliOutcome,
) {
    while let Ok(Some(line)) = lines.next_line().await {
        if !outcome.raw_stdout.is_empty() {
            outcome.raw_stdout.push('\n');
        }
        outcome.raw_stdout.push_str(&line);
        apply_stream_event(cx, prompt_id, provider_alias, model, &line, outcome);
    }
}

async fn read_stderr(stderr: Option<tokio::process::ChildStderr>) -> String {
    let Some(stderr) = stderr else {
        return String::new();
    };
    let mut reader = BufReader::new(stderr);
    let mut out = String::new();
    let _ = tokio::io::AsyncReadExt::read_to_string(&mut reader, &mut out).await;
    out
}

fn emit_agent_progress(
    cx: &CapabilityCx,
    prompt_id: &str,
    kind: &str,
    text: &str,
    arguments: Option<&Value>,
) {
    let mut data = json!({
        "prompt": prompt_id,
        "kind": kind,
        "text": cx.trace.redactor().redact(text),
    });
    if let Some(arguments) = arguments {
        data["arguments"] = redact_json_value(cx.trace.redactor(), arguments.clone());
    }
    cx.trace.emit(EventKind::AgentProgress, data);
}

fn assistant_text(event: &Value) -> Option<String> {
    if let Some(text) = event["text"].as_str().or_else(|| event["data"].as_str()) {
        return Some(text.to_string());
    }
    let content = event["message"]["content"].as_array()?;
    let mut text = String::new();
    for block in content {
        if block["type"] == "text"
            && let Some(part) = block["text"].as_str()
        {
            text.push_str(part);
        }
    }
    (!text.is_empty()).then_some(text)
}

fn assistant_tool_calls(event: &Value) -> usize {
    event["message"]["content"]
        .as_array()
        .map(|blocks| {
            blocks
                .iter()
                .filter(|block| block["type"] == "tool_use")
                .count()
        })
        .unwrap_or_else(|| {
            usize::from(event.get("toolName").is_some() || event.get("name").is_some())
        })
}

fn usage_from(event: &Value) -> Option<Usage> {
    let usage = event
        .get("usage")
        .or_else(|| event.pointer("/message/usage"))?;
    if !usage.is_object() {
        return None;
    }
    Some(Usage {
        input_tokens: usage["input_tokens"]
            .as_u64()
            .or_else(|| usage["inputTokens"].as_u64()),
        output_tokens: usage["output_tokens"]
            .as_u64()
            .or_else(|| usage["outputTokens"].as_u64()),
        reasoning_tokens: usage["reasoning_tokens"].as_u64(),
        cost: usage["cost"]
            .as_f64()
            .or_else(|| event["total_cost_usd"].as_f64()),
    })
}

pub(super) struct CliFinished {
    pub steps: Vec<Value>,
    pub usage: Usage,
    pub turns_used: u32,
    pub stop_reason: String,
    pub artifact: Value,
    pub validation_error: Option<String>,
}

pub(super) struct CliError {
    pub message: String,
    pub steps: Vec<Value>,
}

pub(super) fn finish_cli_outcome(
    tpl: &PromptTemplate,
    outcome: CliOutcome,
    redactor: &lazyhand_secrets::Redactor,
) -> Result<CliFinished, CliError> {
    if outcome.stop_reason == "error" {
        let message = first_cli_error(&outcome);
        return Err(CliError {
            message: redactor.redact(&message),
            steps: outcome.steps,
        });
    }
    let mut artifact = Value::Null;
    let mut validation_error = None;
    let mut stop_reason = outcome.stop_reason.clone();
    if stop_reason == "finished" {
        let raw = outcome
            .artifact_raw
            .as_ref()
            .map(Value::to_string)
            .unwrap_or_else(|| outcome.text.clone());
        match validate_artifact(tpl, &raw) {
            Ok(value) => artifact = value,
            Err(err) => {
                if outcome.exit_failed || !outcome.stderr.trim().is_empty() {
                    return Err(CliError {
                        message: redactor.redact(&first_cli_error(&outcome)),
                        steps: outcome.steps,
                    });
                }
                validation_error = Some(err);
                stop_reason = "invalid_output".into();
            }
        }
    }
    Ok(CliFinished {
        steps: outcome.steps,
        usage: outcome.usage,
        turns_used: outcome.turns_used,
        stop_reason,
        artifact,
        validation_error,
    })
}

fn first_cli_error(outcome: &CliOutcome) -> String {
    let stderr = outcome.stderr.trim();
    if !stderr.is_empty() {
        return stderr.to_string();
    }
    let text = outcome.text.trim();
    if !text.is_empty() {
        return text.to_string();
    }
    outcome.raw_stdout.trim().to_string()
}
