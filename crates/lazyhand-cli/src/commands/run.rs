use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Context, Result};
use camino::Utf8Path;
use clap::Args;
use lazyhand_format::{HarnessPackage, Workspace};
use lazyhand_runtime::{
    DEFAULT_DEBOUNCE_MS, DryRunStubs, GrantPersistCallback, RunMode, RunOptions, RunResult,
    RunStatus, Runtime, start_debounced_watcher,
};
use lazyhand_secrets::EnvSecretProvider;
use lazyhand_telemetry::{
    EventSink, EventsTarget, JsonlEventSink, OtelGuard, TraceTarget, TtyProgressSink,
    format_trace_tree, init_otlp_tracer, init_stdout_otel_tracer,
};
use tokio_util::sync::CancellationToken;

use crate::commands::{grants, resolve_harness_dir};
use crate::inputs::parse_cli_inputs;
use crate::runtime_setup::{
    build_provider_registry, resolve_run_approval_channel, spawn_ctrl_c_token,
};
use crate::trace_io::{default_last_trace_path, write_spans_jsonl};
use crate::watch;

#[derive(Args, Clone)]
pub(crate) struct RunArgs {
    /// Path to the harness folder (defaults to the current directory if it is a harness).
    pub(crate) dir: Option<PathBuf>,

    /// Input key=value pairs (repeatable).
    #[arg(long = "input", short = 'i')]
    pub(crate) inputs: Vec<String>,

    /// Dry-run mode: reads allowed, mutating capabilities logged and stubbed.
    #[arg(long)]
    pub(crate) dry_run: bool,

    /// Canned stub results YAML/JSON file for --dry-run.
    #[arg(long)]
    pub(crate) stubs: Option<PathBuf>,

    /// Override manifest approvals: deny, allow, terminal, or a script.yaml/json path.
    /// When omitted, a terminal uses the manifest channels; a non-terminal fails closed to deny.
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
    let dir = resolve_harness_dir(args.dir.clone())?;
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
                let tt = Arc::clone(&tt_arc);
                let ev = Arc::clone(&events);
                async move { execute_single_run(&a, &d, pkg, cancel, &tt, &ev).await }
            },
            |_| {},
        )
        .await?;
        return Ok(ExitCode::SUCCESS);
    }

    let utf8 = Utf8Path::from_path(&dir).context("harness path is not UTF-8")?;
    let pkg = HarnessPackage::load(utf8)?;
    let cancel = spawn_ctrl_c_token();

    let res = execute_single_run(&args, &dir, pkg, cancel, &trace_target, &events).await?;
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
    pkg: HarnessPackage,
    cancel: CancellationToken,
    trace_target: &TraceTarget,
    events: &EventRunConfig,
) -> Result<RunResult> {
    let inputs = parse_cli_inputs(&args.inputs, &pkg)?;
    let approval_channel =
        resolve_run_approval_channel(args.approve.as_deref(), std::io::stdin().is_terminal())?;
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
    let prompt_grants = interactive_grant_prompt(args, events);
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
                approval_channel,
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

fn interactive_grant_prompt(args: &RunArgs, events: &EventRunConfig) -> bool {
    if events.jsonl_stdout || !std::io::stdin().is_terminal() {
        return false;
    }
    matches!(args.approve.as_deref(), None | Some("terminal"))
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
