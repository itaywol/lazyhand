use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use camino::Utf8Path;
use clap::Args;
use indexmap::IndexMap;
use lazyhand_format::{ApprovalChannelSetting, HarnessPackage, Workspace};
use lazyhand_runtime::{
    DEFAULT_DEBOUNCE_MS, DryRunStubs, GrantPersistCallback, RunMode, RunOptions, RunResult,
    RunStatus, Runtime, start_debounced_watcher,
};
use lazyhand_secrets::EnvSecretProvider;
use lazyhand_telemetry::{
    EventSink, EventsTarget, JsonlEventSink, OtelGuard, TraceTarget, TtyProgressSink,
    format_trace_tree, init_otlp_tracer, init_stdout_otel_tracer,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::commands::{grants, resolve_run_invocation};
use crate::inputs::parse_cli_inputs;
use crate::runtime_setup::{
    build_provider_registry, resolve_run_approval_channel, spawn_ctrl_c_token,
};
use crate::trace_io::{default_last_trace_path, write_spans_jsonl};
use crate::watch;

#[derive(Args, Clone)]
pub(crate) struct RunArgs {
    /// Harness path, workspace member, or task text.
    /// An existing path or member name selects that harness. One other value is the `task`
    /// input when the current harness declares `task` (`lazyhand run "check git status"`).
    #[arg(value_name = "TARGET_OR_TASK")]
    pub(crate) target: Option<String>,

    /// Task text when TARGET_OR_TASK names a harness (`lazyhand run <target> <task>`).
    #[arg(value_name = "TASK")]
    pub(crate) task: Option<String>,

    /// Input key=value pairs (repeatable).
    #[arg(long = "input", short = 'i')]
    pub(crate) inputs: Vec<String>,

    /// Dry-run mode: reads allowed, mutating capabilities logged and stubbed.
    #[arg(long)]
    pub(crate) dry_run: bool,

    /// Canned stub results YAML/JSON file for --dry-run.
    #[arg(long)]
    pub(crate) stubs: Option<PathBuf>,

    /// Override approvals: `deny`, `allow`, `terminal`, or a script path.
    /// When omitted, `[approvals].channel` in `lazyhand.toml` is used. `terminal` prompts only
    /// when stdin and stdout are TTYs; otherwise approvals are denied.
    #[arg(long)]
    pub(crate) approve: Option<String>,

    /// Override default model provider alias for this run.
    #[arg(long)]
    pub(crate) provider: Option<String>,

    /// Replay judge() answers from recorded fixtures in this directory (no network).
    #[arg(long)]
    pub(crate) judge_fixtures: Option<PathBuf>,

    /// Record real judge() answers as fixtures into this directory.
    #[arg(long)]
    pub(crate) record_judge: Option<PathBuf>,

    /// Trace output target: console, file:<path>, otlp:<url>, stdout-otel, or none.
    #[arg(long, default_value = "none")]
    pub(crate) trace: String,

    /// Pause before every capability call and wait for next/continue/quit.
    #[arg(long)]
    pub(crate) step: bool,

    /// With --step, also pause on every Lua source line.
    #[arg(long)]
    pub(crate) step_lines: bool,

    /// Turn strict mode off (loosening: requires approval before the run starts).
    #[arg(long)]
    pub(crate) no_strict: bool,

    /// Reload and re-run whenever watched harness files change (cancels in-flight runs).
    #[arg(long)]
    pub(crate) hot: bool,

    /// Do not clear the terminal between --hot reloads.
    #[arg(long)]
    pub(crate) no_clear: bool,

    /// Workflow event stream: `none`, `jsonl` (stdout NDJSON), or `file:<path>`.
    #[arg(long, default_value = "none")]
    pub(crate) events: String,

    /// Emit `flow.line`, `flow.call`, and `flow.return` events. Requires `--events`.
    #[arg(long)]
    pub(crate) events_flow: bool,

    /// Include redacted Lua locals on `flow.line`. Implies `--events-flow` and requires `--events`.
    #[arg(long)]
    pub(crate) events_locals: bool,
}

struct EventRunConfig {
    sinks: Vec<Arc<dyn EventSink>>,
    flow: bool,
    locals: bool,
    jsonl_stdout: bool,
}

pub(crate) async fn execute(args: RunArgs) -> Result<ExitCode> {
    let invocation = resolve_run_invocation(
        &std::env::current_dir()?,
        args.target.as_deref(),
        args.task.as_deref(),
    )?;
    let dir = invocation.dir;
    let positional_task = invocation.positional_task;
    let events = event_run_config(&args)?;
    let trace_target = TraceTarget::parse(&args.trace)?;
    let _otel_guard: Option<OtelGuard> = match &trace_target {
        TraceTarget::Otlp(url) => Some(init_otlp_tracer(url)?),
        TraceTarget::StdoutOtel => Some(init_stdout_otel_tracer()?),
        _ => None,
    };

    if args.hot {
        let extra_configs = watch::collect_config_paths(&dir);
        let (_watcher, change_rx) =
            start_debounced_watcher(dir.clone(), extra_configs, DEFAULT_DEBOUNCE_MS)
                .map_err(|e| anyhow::anyhow!(e))?;

        let shutdown = spawn_ctrl_c_token();
        let args_arc = Arc::new(args.clone());
        let dir_arc = Arc::new(dir.clone());
        let task_arc = Arc::new(positional_task.clone());
        let tt_arc = Arc::new(trace_target);
        let events = Arc::new(events);
        watch::run_hot_loop(
            dir,
            args.no_clear,
            shutdown,
            change_rx,
            move |pkg, cancel| {
                let a = Arc::clone(&args_arc);
                let d = Arc::clone(&dir_arc);
                let task = Arc::clone(&task_arc);
                let tt = Arc::clone(&tt_arc);
                let ev = Arc::clone(&events);
                async move { execute_single_run(&a, &d, task.as_deref(), pkg, cancel, &tt, &ev).await }
            },
            |_| {},
        )
        .await?;
        return Ok(ExitCode::SUCCESS);
    }

    let utf8 = Utf8Path::from_path(&dir).context("harness path is not UTF-8")?;
    let pkg = HarnessPackage::load(utf8)?;
    let cancel = spawn_ctrl_c_token();

    let res = execute_single_run(
        &args,
        &dir,
        positional_task.as_deref(),
        pkg,
        cancel,
        &trace_target,
        &events,
    )
    .await?;
    if res.status == RunStatus::Ok {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::FAILURE)
    }
}

fn event_run_config(args: &RunArgs) -> Result<EventRunConfig> {
    let target = EventsTarget::parse(&args.events)?;
    if matches!(target, EventsTarget::None) {
        if args.events_locals {
            anyhow::bail!("--events-locals requires --events jsonl or --events file:<path>");
        }
        if args.events_flow {
            anyhow::bail!("--events-flow requires --events jsonl or --events file:<path>");
        }
    }
    let mut sinks: Vec<Arc<dyn EventSink>> = vec![Arc::new(TtyProgressSink)];
    match &target {
        EventsTarget::None => {}
        EventsTarget::Jsonl => sinks.push(Arc::new(JsonlEventSink::stdout())),
        EventsTarget::File(path) => sinks.push(Arc::new(JsonlEventSink::file(path)?)),
    }
    Ok(EventRunConfig {
        sinks,
        flow: args.events_flow || args.events_locals,
        locals: args.events_locals,
        jsonl_stdout: matches!(target, EventsTarget::Jsonl),
    })
}

async fn execute_single_run(
    args: &RunArgs,
    dir: &std::path::Path,
    positional_task: Option<&str>,
    pkg: HarnessPackage,
    cancel: CancellationToken,
    trace_target: &TraceTarget,
    events: &EventRunConfig,
) -> Result<RunResult> {
    let inputs = assemble_inputs(&args.inputs, positional_task, &pkg)?;
    let resolved = resolve_run_approval_channel(
        args.approve.as_deref(),
        configured_approval_channel(dir)?,
        std::io::stdin().is_terminal() && std::io::stdout().is_terminal(),
    )?;
    if let Some(note) = resolved.note {
        eprintln!("{note}");
    }
    let prompt_grants = interactive_grant_prompt(resolved.channel.id(), events);
    let stubs = match &args.stubs {
        Some(p) => DryRunStubs::load(p).map_err(|e| anyhow::anyhow!(e))?,
        None => DryRunStubs::default(),
    };
    let secrets = Arc::new(EnvSecretProvider);
    let providers = build_provider_registry(
        dir,
        &pkg,
        &args.judge_fixtures,
        &args.record_judge,
        Arc::clone(&secrets),
    )?;

    let rt = Runtime::new(providers, secrets);
    let mode = if args.dry_run {
        RunMode::DryRun
    } else {
        RunMode::Normal
    };
    let on_pending_grants: Option<GrantPersistCallback> = if prompt_grants {
        Some(Arc::new(grants::choose_persisted))
    } else {
        None
    };

    let result = rt
        .run(
            &pkg,
            RunOptions {
                inputs,
                mode,
                provider_override: args.provider.clone(),
                no_strict: args.no_strict,
                stubs,
                step_mode: args.step,
                step_lines: args.step_lines,
                cancel,
                approval_channel: Some(resolved.channel),
                test_mocks: None,
                work_base_override: None,
                event_sinks: events.sinks.clone(),
                events_flow: events.flow,
                events_locals: events.locals,
                flow_line_cap: 0,
                on_pending_grants,
                ..Default::default()
            },
        )
        .await?;

    let last_path = default_last_trace_path();
    let _ = write_spans_jsonl(&last_path, &result.spans);
    if let Some(workspace) = Workspace::discover(pkg.root.as_std_path()) {
        let path = workspace.run_trace_path(&result.run_id);
        let _ = write_spans_jsonl(&path, &result.spans);
    }

    let jsonl_stdout = events.jsonl_stdout;
    match trace_target {
        TraceTarget::Console if jsonl_stdout => {
            eprint!("{}", format_trace_tree(&result.spans));
        }
        TraceTarget::Console => print!("{}", format_trace_tree(&result.spans)),
        TraceTarget::File(path) => write_spans_jsonl(path, &result.spans)?,
        TraceTarget::None | TraceTarget::Otlp(_) | TraceTarget::StdoutOtel => {}
    }

    write_run_summary(&result, jsonl_stdout)?;
    if !prompt_grants && !jsonl_stdout && !result.recorded_grants.is_empty() {
        eprintln!(
            "{} grant(s) pending; promote with `lazyhand grants apply <dir> --from-events <jsonl> [--mode overrides|manifest]`",
            result.recorded_grants.len()
        );
    }

    Ok(result)
}

fn interactive_grant_prompt(channel_id: &str, events: &EventRunConfig) -> bool {
    if events.jsonl_stdout || !std::io::stdin().is_terminal() {
        return false;
    }
    channel_id == "terminal"
}

fn configured_approval_channel(dir: &Path) -> Result<Option<ApprovalChannelSetting>> {
    let Some(workspace) = Workspace::discover(dir) else {
        return Ok(None);
    };
    Ok(workspace.approvals().map_err(anyhow::Error::msg)?.channel)
}

fn assemble_inputs(
    raw_inputs: &[String],
    positional_task: Option<&str>,
    pkg: &HarnessPackage,
) -> Result<IndexMap<String, Value>> {
    let Some(task) = positional_task else {
        return parse_cli_inputs(raw_inputs, pkg);
    };
    if raw_inputs.iter().any(|item| cli_input_sets_task(item)) {
        bail!("task was given both as a positional argument and as --input task=");
    }
    if !pkg.manifest.inputs.contains_key("task") {
        bail!(
            "harness `{}` has no `task` input; pass values with --input key=value",
            pkg.manifest.name
        );
    }
    let mut raw = raw_inputs.to_vec();
    raw.push(format!("task={task}"));
    parse_cli_inputs(&raw, pkg)
}

fn cli_input_sets_task(item: &str) -> bool {
    let trimmed = item.trim();
    if trimmed.starts_with('{') {
        return serde_json::from_str::<Value>(trimmed)
            .ok()
            .and_then(|value| value.as_object().map(|map| map.contains_key("task")))
            .unwrap_or(false);
    }
    trimmed
        .split_once('=')
        .is_some_and(|(key, _)| key.trim() == "task")
}

fn write_run_summary(result: &RunResult, to_stderr: bool) -> Result<()> {
    let mut lines = format!(
        "Run {} (status={:?}, trace_id={})\n",
        result.run_id, result.status, result.trace_id
    );
    for c in &result.checks {
        lines.push_str(&format!(
            "  check {}: {}\n",
            c.name,
            if c.passed { "PASS" } else { "FAIL" }
        ));
    }
    lines.push_str(&serde_json::to_string_pretty(&result.outputs)?);
    lines.push('\n');
    if to_stderr {
        eprint!("{lines}");
    } else {
        print!("{lines}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task_package(task: bool) -> (tempfile::TempDir, HarnessPackage) {
        let tmp = tempfile::tempdir().unwrap();
        let inputs = if task {
            "inputs:\n  task: { type: string }\n  mode: { type: string }\n"
        } else {
            "inputs:\n  mode: { type: string }\n"
        };
        std::fs::write(
            tmp.path().join("manifest.yaml"),
            format!("schema: lazyhand/1\nname: root\nversion: 0.1.0\n{inputs}"),
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("harness.lua"),
            "function harness.main() return {} end\n",
        )
        .unwrap();
        let pkg = HarnessPackage::load(Utf8Path::from_path(tmp.path()).unwrap()).unwrap();
        (tmp, pkg)
    }

    #[test]
    fn positional_task_fills_task_and_rejects_a_second_source() {
        let (_tmp, pkg) = task_package(true);
        let inputs =
            assemble_inputs(&["mode=auto".into()], Some("check git status"), &pkg).unwrap();
        assert_eq!(inputs["task"], Value::String("check git status".into()));
        assert_eq!(inputs["mode"], Value::String("auto".into()));

        let flag = assemble_inputs(&["task=from-flag".into()], None, &pkg).unwrap();
        assert_eq!(flag["task"], Value::String("from-flag".into()));

        let conflict = assemble_inputs(&["task=from-flag".into()], Some("from-arg"), &pkg);
        assert!(conflict.unwrap_err().to_string().contains("--input task="));
        let json_conflict =
            assemble_inputs(&[r#"{"task":"from-json"}"#.into()], Some("from-arg"), &pkg);
        assert!(json_conflict.is_err());

        let (_bare, bare) = task_package(false);
        let missing = assemble_inputs(&[], Some("check git status"), &bare).unwrap_err();
        assert!(missing.to_string().contains("no `task` input"), "{missing}");
    }
}
