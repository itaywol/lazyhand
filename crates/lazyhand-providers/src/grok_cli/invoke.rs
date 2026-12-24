use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::Value;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use crate::chat_schema::strip_code_fences;
use crate::types::Usage;

pub const DEFAULT_GROK_COMMAND: &str = "grok";
pub const SCHEMA_FALLBACK_NOTE: &str = "structured output uses --json-schema and falls back to prompt-embedded JSON when the CLI rejects it";

const JUDGE_TIMEOUT: Duration = Duration::from_secs(120);
const AUTH_TIMEOUT: Duration = Duration::from_secs(5);
const JUDGE_DISALLOWED_TOOLS: &str = "run_terminal_command,read_file,search_replace,list_dir,grep,kill_command_or_subagent,todo_write,get_command_or_subagent_output,spawn_subagent,scheduler_create,scheduler_delete,scheduler_list,monitor,workflow,enter_plan_mode,exit_plan_mode,ask_user_question,send_feedback,web_fetch,image_gen,image_edit,image_to_video,reference_to_video,write,update_goal";

#[derive(Debug, Clone)]
pub struct HeadlessReply {
    pub text: String,
    pub structured: Option<Value>,
    pub usage: Usage,
    pub model: Option<String>,
    pub raw: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GrokAuth {
    Authenticated,
    Unauthenticated,
    Timeout,
    Failed(String),
}

pub fn json_schema_rejected(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("--json-schema")
        || lower.contains("json-schema")
        || lower.contains("outputschema")
        || lower.contains("cursor-managed inference")
}

pub fn prompt_with_schema(prompt: &str, schema: &Value) -> String {
    format!(
        "{prompt}\n\nRespond with a single JSON object that matches this JSON Schema. Do not include markdown fences or extra commentary.\n{schema}"
    )
}

pub fn format_cli_failure(status: impl std::fmt::Display, stderr: &str, stdout: &str) -> String {
    let detail = first_nonempty(stderr, stdout).unwrap_or("no output");
    format!("grok exited {status}: {detail}")
}

pub fn extract_json_payload(raw: &str) -> Option<Value> {
    let stripped = strip_code_fences(raw);
    if let Ok(value) = serde_json::from_str::<Value>(stripped) {
        return Some(value);
    }
    let start = stripped.find(['{', '['])?;
    let end = stripped.rfind(['}', ']'])?;
    if end < start {
        return None;
    }
    serde_json::from_str(&stripped[start..=end]).ok()
}

pub fn resolve_command(command: &str) -> Result<PathBuf, String> {
    if command.contains(std::path::MAIN_SEPARATOR) || command.contains('/') {
        let path = PathBuf::from(command);
        if path.is_file() {
            return Ok(path);
        }
        return Err(format!("grok CLI `{command}` was not found"));
    }
    which::which(command).map_err(|_| format!("grok CLI `{command}` was not found on PATH"))
}

pub async fn run_structured_prompt(
    command: &str,
    model: &str,
    system: &str,
    user: &str,
    schema: &Value,
    cancel: &CancellationToken,
) -> Result<HeadlessReply, String> {
    let bin = resolve_command(command)?;
    match invoke_headless(&bin, model, system, user, Some(schema), cancel).await {
        Ok(reply) => Ok(reply),
        Err(err) if json_schema_rejected(&err) => {
            let prompted = prompt_with_schema(user, schema);
            invoke_headless(&bin, model, system, &prompted, None, cancel).await
        }
        Err(err) => Err(err),
    }
}

pub async fn probe_auth(command: &Path) -> GrokAuth {
    match run_cli(command, &["whoami", "--format", "json"], AUTH_TIMEOUT).await {
        Ok(output) if output.timed_out => GrokAuth::Timeout,
        Ok(output) => {
            if let Some(auth) = parse_auth_json(&output.stdout) {
                return auth;
            }
            if unknown_command(&output) {
                return probe_models(command).await;
            }
            parse_auth_text(&output)
        }
        Err(err) => GrokAuth::Failed(err),
    }
}

async fn probe_models(command: &Path) -> GrokAuth {
    match run_cli(command, &["models"], AUTH_TIMEOUT).await {
        Ok(output) if output.timed_out => GrokAuth::Timeout,
        Ok(output) => parse_auth_text(&output),
        Err(err) => GrokAuth::Failed(err),
    }
}

async fn invoke_headless(
    command: &Path,
    model: &str,
    system: &str,
    user: &str,
    schema: Option<&Value>,
    cancel: &CancellationToken,
) -> Result<HeadlessReply, String> {
    let home = IsolatedHome::create()?;
    let mut cmd = Command::new(command);
    cmd.arg("-p")
        .arg(user)
        .arg("--system-prompt-override")
        .arg(system)
        .arg("--output-format")
        .arg("json")
        .arg("--max-turns")
        .arg("1")
        .arg("--disallowed-tools")
        .arg(JUDGE_DISALLOWED_TOOLS)
        .arg("--no-subagents")
        .arg("--no-plan")
        .arg("--disable-web-search")
        .arg("--no-memory")
        .arg("--permission-mode")
        .arg("dontAsk")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .env_clear();
    isolate_process_group(&mut cmd);
    if let Some(schema) = schema {
        cmd.arg("--json-schema").arg(schema.to_string());
    }
    if !model.is_empty() && model != "grok" {
        cmd.arg("-m").arg(model);
    }
    apply_headless_env(&mut cmd, home.path());

    let mut child = cmd
        .spawn()
        .map_err(|err| format!("failed to spawn grok: {err}"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "grok stdout missing".to_string())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "grok stderr missing".to_string())?;
    let stdout_task = tokio::spawn(read_pipe(stdout));
    let stderr_task = tokio::spawn(read_pipe(stderr));

    let status = tokio::select! {
        _ = cancel.cancelled() => {
            let _ = child.kill().await;
            return Err("grok CLI call cancelled".into());
        }
        result = tokio::time::timeout(JUDGE_TIMEOUT, child.wait()) => {
            match result {
                Ok(Ok(status)) => status,
                Ok(Err(err)) => return Err(format!("grok wait failed: {err}")),
                Err(_) => {
                    let _ = child.kill().await;
                    stdout_task.abort();
                    stderr_task.abort();
                    return Err("grok CLI timed out".into());
                }
            }
        }
    };
    let stdout = stdout_task.await.unwrap_or_default();
    let stderr = stderr_task.await.unwrap_or_default();
    drop(home);

    if json_schema_rejected(&stderr) || json_schema_rejected(&stdout) {
        return Err(format_cli_failure(status, &stderr, &stdout));
    }
    if !status.success() {
        return Err(format_cli_failure(status, &stderr, &stdout));
    }
    parse_headless_stdout(&stdout).map_err(|err| {
        let detail = first_nonempty(&stderr, &stdout).unwrap_or(err.as_str());
        if detail == err {
            err
        } else {
            format!("{err}: {detail}")
        }
    })
}

fn parse_headless_stdout(stdout: &str) -> Result<HeadlessReply, String> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return Err("grok returned empty output".into());
    }
    if let Some(value) = extract_json_payload(trimmed) {
        return Ok(reply_from_value(value, trimmed));
    }
    for line in trimmed.lines().rev() {
        if let Some(value) = extract_json_payload(line)
            && (value.get("type").and_then(Value::as_str) == Some("result")
                || value.get("text").is_some()
                || value.get("structured_output").is_some())
        {
            return Ok(reply_from_value(value, trimmed));
        }
    }
    Err("grok response is not valid JSON".into())
}

fn reply_from_value(value: Value, raw_text: &str) -> HeadlessReply {
    let structured = value
        .get("structured_output")
        .cloned()
        .filter(|v| !v.is_null())
        .or_else(|| {
            if value.get("text").is_none()
                && value.get("result").is_none()
                && value.get("type").is_none()
            {
                Some(value.clone())
            } else {
                None
            }
        });
    let text = structured
        .as_ref()
        .map(Value::to_string)
        .or_else(|| {
            value
                .get("text")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .or_else(|| {
            value
                .get("result")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| raw_text.to_string());
    HeadlessReply {
        text,
        structured,
        usage: usage_from(&value),
        model: value
            .get("model")
            .and_then(Value::as_str)
            .map(str::to_string),
        raw: value,
    }
}

fn usage_from(value: &Value) -> Usage {
    let usage = value.get("usage").unwrap_or(value);
    Usage {
        input_tokens: usage
            .get("input_tokens")
            .or_else(|| usage.get("inputTokens"))
            .and_then(Value::as_u64),
        output_tokens: usage
            .get("output_tokens")
            .or_else(|| usage.get("outputTokens"))
            .and_then(Value::as_u64),
        reasoning_tokens: usage.get("reasoning_tokens").and_then(Value::as_u64),
        cost: usage
            .get("cost")
            .and_then(Value::as_f64)
            .or_else(|| value.get("total_cost_usd").and_then(Value::as_f64)),
    }
}

fn parse_auth_json(stdout: &str) -> Option<GrokAuth> {
    let value = extract_json_payload(stdout)?;
    let flag = value
        .get("isAuthenticated")
        .or_else(|| value.get("authenticated"))
        .or_else(|| value.get("loggedIn"))
        .and_then(Value::as_bool)?;
    Some(if flag {
        GrokAuth::Authenticated
    } else {
        GrokAuth::Unauthenticated
    })
}

fn parse_auth_text(output: &CliOutput) -> GrokAuth {
    let combined = format!("{}\n{}", output.stdout, output.stderr);
    let lower = combined.to_ascii_lowercase();
    if lower.contains("unauthenticated")
        || lower.contains("not signed in")
        || lower.contains("not logged in")
        || lower.contains("login required")
        || lower.contains("please log in")
        || lower.contains("please login")
    {
        return GrokAuth::Unauthenticated;
    }
    if output.status_ok
        && (lower.contains("authenticated")
            || lower.contains("oauth")
            || lower.contains("api key")
            || lower.contains("signed in")
            || !combined.trim().is_empty())
    {
        return GrokAuth::Authenticated;
    }
    if !output.status_ok {
        let detail = first_nonempty(&output.stderr, &output.stdout).unwrap_or("auth check failed");
        if detail.to_ascii_lowercase().contains("auth") {
            return GrokAuth::Unauthenticated;
        }
        return GrokAuth::Failed(detail.to_string());
    }
    GrokAuth::Failed("grok auth status could not be determined".into())
}

fn unknown_command(output: &CliOutput) -> bool {
    let combined = format!("{}\n{}", output.stdout, output.stderr).to_ascii_lowercase();
    combined.contains("unknown command")
        || combined.contains("unrecognized subcommand")
        || combined.contains("unexpected argument")
        || combined.contains("invalid subcommand")
}

struct CliOutput {
    status_ok: bool,
    stdout: String,
    stderr: String,
    timed_out: bool,
}

async fn run_cli(command: &Path, args: &[&str], timeout: Duration) -> Result<CliOutput, String> {
    let mut cmd = Command::new(command);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    isolate_process_group(&mut cmd);
    let mut child = cmd
        .spawn()
        .map_err(|err| format!("failed to spawn grok: {err}"))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let stdout_task = tokio::spawn(async move {
        match stdout {
            Some(pipe) => read_pipe(pipe).await,
            None => String::new(),
        }
    });
    let stderr_task = tokio::spawn(async move {
        match stderr {
            Some(pipe) => read_pipe(pipe).await,
            None => String::new(),
        }
    });
    match tokio::time::timeout(timeout, child.wait()).await {
        Ok(Ok(status)) => Ok(CliOutput {
            status_ok: status.success(),
            stdout: stdout_task.await.unwrap_or_default(),
            stderr: stderr_task.await.unwrap_or_default(),
            timed_out: false,
        }),
        Ok(Err(err)) => Err(format!("grok wait failed: {err}")),
        Err(_) => {
            let _ = child.kill().await;
            stdout_task.abort();
            stderr_task.abort();
            Ok(CliOutput {
                status_ok: false,
                stdout: String::new(),
                stderr: String::new(),
                timed_out: true,
            })
        }
    }
}

async fn read_pipe(mut pipe: impl tokio::io::AsyncRead + Unpin) -> String {
    let mut out = String::new();
    let _ = pipe.read_to_string(&mut out).await;
    out
}

fn isolate_process_group(cmd: &mut Command) {
    #[cfg(unix)]
    {
        cmd.process_group(0);
    }
    #[cfg(not(unix))]
    {
        let _ = cmd;
    }
}

fn apply_headless_env(cmd: &mut Command, grok_home: &Path) {
    if let Ok(path) = std::env::var("PATH") {
        cmd.env("PATH", path);
    }
    if let Some(home) = std::env::var_os("HOME") {
        cmd.env("HOME", home);
    }
    cmd.env("GROK_HOME", grok_home);
    cmd.env(
        "TERM",
        std::env::var("TERM").unwrap_or_else(|_| "dumb".into()),
    );
}

fn first_nonempty<'a>(primary: &'a str, fallback: &'a str) -> Option<&'a str> {
    let primary = primary.trim();
    if !primary.is_empty() {
        return Some(primary);
    }
    let fallback = fallback.trim();
    (!fallback.is_empty()).then_some(fallback)
}

struct IsolatedHome {
    dir: tempfile::TempDir,
}

impl IsolatedHome {
    fn create() -> Result<Self, String> {
        let dir = tempfile::Builder::new()
            .prefix("lazyhand-grok-")
            .tempdir()
            .map_err(|err| format!("GROK_HOME create failed: {err}"))?;
        if let Some(home) = std::env::var_os("HOME") {
            let auth = PathBuf::from(home).join(".grok").join("auth.json");
            if auth.is_file() {
                let link = dir.path().join("auth.json");
                #[cfg(unix)]
                std::os::unix::fs::symlink(&auth, &link)
                    .map_err(|err| format!("auth symlink failed: {err}"))?;
                #[cfg(windows)]
                std::os::windows::fs::symlink_file(&auth, &link)
                    .map_err(|err| format!("auth symlink failed: {err}"))?;
            }
        }
        std::fs::write(
            dir.path().join("config.toml"),
            "[compat.claude]\nmcps = false\n\n[compat.cursor]\nmcps = false\n\n[workflows]\nenabled = false\n",
        )
        .map_err(|err| format!("GROK_HOME config failed: {err}"))?;
        Ok(Self { dir })
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }
}
