use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use camino::Utf8Path;
use clap::{Args, ValueEnum};
use indexmap::IndexMap;
use lazyhand_format::{ApprovalsConfig, WorkflowPackage, Workspace};
use lazyhand_runtime::{
    DEFAULT_DEBOUNCE_MS, DryRunStubs, ExecutionContext, GrantPersistCallback, ProjectConsent,
    RunMode, RunOptions, RunResult, RunStatus, Runtime, start_debounced_watcher,
};
use lazyhand_telemetry::{
    EventKind, EventSink, EventsTarget, GraphEvent, JsonlEventSink, OtelGuard, TelemetryError,
    TraceTarget, TtyProgressSink, format_trace_summary_line, format_trace_tree, init_otlp_tracer,
    init_stdout_otel_tracer,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::commands::{grants, require_sole_input, resolve_run_invocation};
use crate::inputs::parse_cli_inputs;
use crate::runtime_setup::{
    build_provider_registry, local_channel, resolve_run_approval_channel, signal_exit_code,
    spawn_ctrl_c_token, workflow_secrets,
};
use crate::trace_io::{record_run, resolve_resume_path, resume_target, write_spans_jsonl};
use crate::watch;

#[derive(Args, Clone, Default)]
pub(crate) struct RunArgs {
    /// Open the interactive run view (requires a TTY and no supplied inputs).
    #[arg(long, conflicts_with = "no_tui")]
    #[cfg_attr(not(feature = "tui"), arg(hide = true))]
    pub(crate) tui: bool,

    /// Run directly even on an interactive terminal.
    #[arg(long)]
    pub(crate) no_tui: bool,

    /// Workflow path, workspace member, or the value for a workflow with exactly one input.
    /// An existing path or member name selects that workflow. Otherwise the value fills that
    /// input when the current directory is a workflow that declares one (`lazyhand run "check git status"`).
    #[arg(value_name = "TARGET_OR_VALUE")]
    pub(crate) target: Option<String>,

    /// Value for the target workflow when it declares exactly one input (`lazyhand run <target> <value>`).
    #[arg(value_name = "VALUE")]
    pub(crate) value: Option<String>,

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
    /// Applies only to permission grants, not `input.ask`.
    /// When omitted, `[approvals].channel` in `lazyhand.toml` is used (`terminal`, `deny`, or a
    /// script path). With neither, manifest channels apply. `terminal` prompts only when stdin
    /// and stdout are TTYs; otherwise those approvals are denied. A missing or invalid script
    /// is an error. `[approvals.telegram]` also prompts in Telegram when it is enabled.
    #[arg(long)]
    pub(crate) approve: Option<String>,

    /// Override default model provider alias for this run.
    #[arg(long)]
    pub(crate) provider: Option<String>,

    /// Project directory for relative paths, folder grants and commands.
    #[arg(long, value_name = "PROJECT")]
    pub(crate) dir: Option<PathBuf>,

    /// Pin a prompt to a configured provider alias (repeatable).
    #[arg(long, value_name = "PROMPT=ALIAS")]
    pub(crate) role: Vec<String>,

    #[arg(skip)]
    pub(crate) launch_dir: Option<PathBuf>,

    /// Replay judge() answers from recorded fixtures in this directory (no network).
    #[arg(long)]
    pub(crate) judge_fixtures: Option<PathBuf>,

    /// Record real judge() answers as fixtures into this directory.
    #[arg(long)]
    pub(crate) record_judge: Option<PathBuf>,

    /// Trace output target: console, file:<path>, otlp:<url>, stdout-otel, or none.
    #[arg(long, default_value = "none")]
    pub(crate) trace: String,

    /// How to print the workflow outputs. `text` is the run summary. `json` prints only the outputs object.
    #[arg(long, value_enum, default_value_t = RunOutput::Text)]
    pub(crate) output: RunOutput,

    /// Pause before every capability call and wait for next/continue/quit.
    #[arg(long)]
    pub(crate) step: bool,

    /// With --step, also pause on every Lua source line.
    #[arg(long)]
    pub(crate) step_lines: bool,

    /// Turn strict mode off (loosening: requires approval before the run starts).
    #[arg(long)]
    pub(crate) no_strict: bool,

    /// Reload and re-run whenever watched workflow files change (cancels in-flight runs).
    #[arg(long)]
    pub(crate) hot: bool,

    /// Do not clear the terminal between --hot reloads.
    #[arg(long)]
    pub(crate) no_clear: bool,

    /// Graph event stream: `none`, `jsonl` (stdout NDJSON), or `file:<path>`.
    #[arg(long, default_value = "none")]
    pub(crate) events: String,

    /// Emit `flow.line`, `flow.call`, and `flow.return` events. Requires `--events`.
    #[arg(long)]
    pub(crate) events_flow: bool,

    /// Include redacted Lua locals on `flow.line`. Implies `--events-flow` and requires `--events`.
    #[arg(long)]
    pub(crate) events_locals: bool,

    /// Run a workflow on a `lazyhand daemon` instead of this machine.
    #[cfg(feature = "remote")]
    #[arg(
        long,
        value_name = "URL",
        conflicts_with_all = ["tui", "no_tui", "hot", "dry_run", "step", "step_lines"]
    )]
    pub(crate) remote: Option<String>,

    /// Secret name for the daemon bearer token. Used with `--remote`.
    #[cfg(feature = "remote")]
    #[arg(long, value_name = "SECRET", requires = "remote")]
    pub(crate) token: Option<String>,

    /// Start the remote run and print its id without streaming events.
    #[cfg(feature = "remote")]
    #[arg(long, requires = "remote")]
    pub(crate) detach: bool,

    /// Pause before every `step()` for continue, override, skip, or abort.
    #[arg(long)]
    pub(crate) debug: bool,

    /// Resume a recorded run id or trace path.
    #[arg(long, value_name = "RUN")]
    pub(crate) resume: Option<String>,

    /// Start live execution at this step when resuming.
    #[arg(long, value_name = "STEP", requires = "resume")]
    pub(crate) from_step: Option<String>,

    /// Map a historic step onto a current step (`historic=current`). Repeatable.
    #[arg(long = "inject", value_name = "FROM=TO")]
    pub(crate) inject: Vec<String>,

    #[arg(skip)]
    pub(crate) resume_seed: Option<(String, Value)>,
}

impl RunArgs {
    #[cfg(feature = "tui")]
    fn interactive(&self, tty: bool, positional: Option<&str>) -> bool {
        tty && !self.no_tui
            && positional.is_none()
            && self.inputs.is_empty()
            && self.output == RunOutput::Text
            && self.events.trim() != "jsonl"
            && !self.step
            && !self.step_lines
            && !self.debug
            && self.resume.is_none()
            && !self.hot
            && !matches!(self.trace.as_str(), "console" | "stdout-otel")
    }
}

struct EventRunConfig {
    sinks: Vec<Arc<dyn EventSink>>,
    flow: bool,
    locals: bool,
    jsonl_stdout: bool,
    tui: Option<Arc<dyn lazyhand_policy::InteractionChannel>>,
    authoring: Option<Arc<lazyhand_runtime::AuthoringSession>>,
}

pub(crate) async fn execute(mut args: RunArgs) -> Result<ExitCode> {
    #[cfg(feature = "remote")]
    if args.remote.is_some() {
        if args.dir.is_some() || !args.role.is_empty() || args.resume.is_some() {
            bail!("remote runs do not support local --dir, --role or --resume");
        }
        return super::remote::execute_run(args).await;
    }
    #[cfg(not(feature = "tui"))]
    if args.tui {
        anyhow::bail!(crate::commands::feature_excluded("tui", "tui"));
    }
    let launch = std::env::current_dir()?;
    args.launch_dir = Some(launch.clone());
    let invocation = if let Some(target) = &args.target
        && args.value.is_none()
        && (!args.inputs.is_empty() || args.dir.is_some())
    {
        super::RunInvocation {
            dir: super::resolve_named_workflow(&launch, Path::new(target))?,
            positional_value: None,
        }
    } else {
        resolve_run_invocation(&launch, args.target.as_deref(), args.value.as_deref())?
    };
    let dir = invocation
        .dir
        .canonicalize()
        .with_context(|| format!("cannot resolve workflow {}", invocation.dir.display()))?;
    if lazyhand_format::path_is_drafts(&dir) {
        bail!("drafts must be reviewed and promoted before execution");
    }
    let positional_value = invocation.positional_value;
    let trace_target = TraceTarget::parse(&args.trace)?;
    let _otel_guard: Option<OtelGuard> = match &trace_target {
        TraceTarget::Otlp(url) => Some(init_otlp_tracer(url)?),
        TraceTarget::StdoutOtel => Some(init_stdout_otel_tracer()?),
        _ => None,
    };

    #[cfg(feature = "tui")]
    {
        let tty = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
        if args.interactive(tty, positional_value.as_deref()) {
            return super::tui::open(&dir, Some(args));
        }
    }
    let events = event_run_config(&args, true)?;
    if args.hot {
        let extra_configs = watch::collect_config_paths(&dir);
        let (_watcher, change_rx) =
            start_debounced_watcher(dir.clone(), extra_configs, DEFAULT_DEBOUNCE_MS)
                .map_err(|e| anyhow::anyhow!(e))?;

        let shutdown = spawn_ctrl_c_token();
        let args_arc = Arc::new(args.clone());
        let value_arc = Arc::new(positional_value.clone());
        let tt_arc = Arc::new(trace_target);
        let events = Arc::new(events);
        watch::run_hot_loop(
            dir,
            args.no_clear,
            shutdown,
            change_rx,
            move |pkg, cancel| {
                let a = Arc::clone(&args_arc);
                let value = Arc::clone(&value_arc);
                let tt = Arc::clone(&tt_arc);
                let ev = Arc::clone(&events);
                async move { execute_single_run(&a, value.as_deref(), pkg, cancel, &tt, &ev).await }
            },
            |_| {},
        )
        .await?;
        return Ok(ExitCode::SUCCESS);
    }

    let utf8 = Utf8Path::from_path(&dir).context("workflow path is not UTF-8")?;
    let pkg = WorkflowPackage::load(utf8)?;
    let cancel = spawn_ctrl_c_token();

    let res = execute_single_run(
        &args,
        positional_value.as_deref(),
        pkg,
        cancel,
        &trace_target,
        &events,
    )
    .await?;
    if res.status == RunStatus::Ok {
        Ok(ExitCode::SUCCESS)
    } else if let Some(code) = signal_exit_code() {
        Ok(ExitCode::from(code))
    } else {
        Ok(ExitCode::FAILURE)
    }
}

pub(super) struct PlainOutput {
    warned_input_unavailable: std::sync::atomic::AtomicBool,
}

impl Default for PlainOutput {
    fn default() -> Self {
        Self {
            warned_input_unavailable: std::sync::atomic::AtomicBool::new(false),
        }
    }
}

impl EventSink for PlainOutput {
    fn emit(&self, event: &GraphEvent) -> Result<(), TelemetryError> {
        if event.event == EventKind::OutputMessage
            && let Some(text) = event.data["message"].as_str()
        {
            writeln!(std::io::stdout().lock(), "{text}")?;
        }
        if event.event == EventKind::LogEmitted
            && event.data["fields"]["input.unavailable"] == true
            && let Some(text) = event.data["message"].as_str()
            && !self
                .warned_input_unavailable
                .swap(true, std::sync::atomic::Ordering::Relaxed)
        {
            writeln!(std::io::stderr().lock(), "{text}")?;
        }
        Ok(())
    }
}

fn event_run_config(args: &RunArgs, plain: bool) -> Result<EventRunConfig> {
    let target = EventsTarget::parse(&args.events)?;
    if matches!(target, EventsTarget::None) {
        if args.events_locals {
            anyhow::bail!("--events-locals requires --events jsonl or --events file:<path>");
        }
        if args.events_flow {
            anyhow::bail!("--events-flow requires --events jsonl or --events file:<path>");
        }
    }
    let mut sinks: Vec<Arc<dyn EventSink>> = vec![];
    if plain {
        sinks.push(Arc::new(TtyProgressSink));
        if args.output == RunOutput::Text && target != EventsTarget::Jsonl {
            sinks.push(Arc::new(PlainOutput::default()));
        }
    }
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
        tui: None,
        authoring: None,
    })
}

async fn execute_single_run(
    args: &RunArgs,
    positional_value: Option<&str>,
    pkg: WorkflowPackage,
    cancel: CancellationToken,
    trace_target: &TraceTarget,
    events: &EventRunConfig,
) -> Result<RunResult> {
    let inputs = assemble_inputs(&args.inputs, positional_value, &pkg)?;
    let (result, prompt_grants, draft) = run_package(args, &pkg, inputs, cancel, events).await?;
    if let Some(path) = draft {
        eprintln!("saved draft {}", path.display());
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

    write_run_summary(&result, jsonl_stdout, args.output)?;
    if !jsonl_stdout
        && result.status == RunStatus::Error
        && let Some(error) = &result.error
    {
        eprintln!("{error}");
        if args.output == RunOutput::Text
            && let Some(hint) = provider_error_hint(error)
        {
            eprintln!("{hint}");
        }
    }
    if !prompt_grants && !jsonl_stdout && !result.recorded_grants.is_empty() {
        eprintln!(
            "{} grant(s) pending; promote with `lazyhand grants apply <dir> --from-events <jsonl> [--mode overrides|manifest]`",
            result.recorded_grants.len()
        );
    }
    Ok(result)
}

pub(super) async fn run_authoring(
    args: &RunArgs,
    pkg: &WorkflowPackage,
    task: String,
    channel: Arc<dyn lazyhand_policy::InteractionChannel>,
    sink: Option<Arc<dyn EventSink>>,
    cancel: CancellationToken,
    session: Arc<lazyhand_runtime::AuthoringSession>,
) -> Result<super::evolve::Outcome> {
    let mut events = event_run_config(args, sink.is_none())?;
    events.authoring = Some(session);
    events.sinks.extend(sink);
    events.tui = Some(channel);
    let inputs = IndexMap::from([("task".into(), Value::String(task))]);
    let (result, _, draft) = run_package(args, pkg, inputs, cancel, &events).await?;
    Ok(match draft {
        Some(path) => super::evolve::Outcome::Draft(path),
        None if result.outputs["planning_paused"] == true => {
            super::evolve::Outcome::Paused(result.run_id)
        }
        None => super::evolve::Outcome::Stopped,
    })
}

#[cfg(feature = "tui")]
pub(super) async fn interactive_run(
    args: &RunArgs,
    pkg: &WorkflowPackage,
    inputs: IndexMap<String, Value>,
    cancel: CancellationToken,
    sink: Arc<dyn EventSink>,
    channel: Arc<dyn lazyhand_policy::InteractionChannel>,
) -> Result<(RunResult, Option<PathBuf>)> {
    let mut events = event_run_config(args, false)?;
    events.sinks.push(sink);
    events.tui = Some(channel);
    let (result, _, draft) = run_package(args, pkg, inputs, cancel, &events).await?;
    if let TraceTarget::File(path) = TraceTarget::parse(&args.trace)? {
        write_spans_jsonl(&path, &result.spans)?;
    }
    Ok((result, draft))
}

async fn run_package(
    args: &RunArgs,
    pkg: &WorkflowPackage,
    inputs: IndexMap<String, Value>,
    cancel: CancellationToken,
    events: &EventRunConfig,
) -> Result<(RunResult, bool, Option<PathBuf>)> {
    let dir = pkg.root.as_std_path();
    let terminal = events.tui.clone().or_else(local_channel);
    let resume_path = args
        .resume
        .as_deref()
        .map(|id| resolve_resume_path(pkg, id))
        .transpose()?;
    let launch = match &args.launch_dir {
        Some(dir) => dir.clone(),
        None => std::env::current_dir()?,
    };
    let target = if let Some(path) = &resume_path {
        let recorded = resume_target(pkg, path, args.dir.as_deref())?;
        let default =
            ExecutionContext::resolve(dir, &launch, None, false).map_err(anyhow::Error::msg)?;
        if args.dir.is_none() && !default.restricted && recorded.as_ref() == Some(&default.run_dir)
        {
            None
        } else {
            recorded
        }
    } else {
        args.dir.clone()
    };
    let mut execution =
        ExecutionContext::resolve(dir, &launch, target.as_deref(), terminal.is_none())
            .map_err(anyhow::Error::msg)?;
    let session = if let Some(author) = &events.authoring {
        Some(Arc::clone(author))
    } else if !args.dry_run && super::evolve::install::is_author(dir) {
        let channel = terminal
            .clone()
            .context("the installed authoring workflow requires a local terminal or TUI")?;
        Some(Arc::new(lazyhand_runtime::AuthoringSession::new(
            execution.run_dir.clone(),
            channel,
            None,
        )))
    } else {
        None
    };
    execution.roles = lazyhand_providers::role_bindings(&args.role).map_err(anyhow::Error::msg)?;
    if let Some(author) = &session {
        if args.resume.is_some() || args.hot {
            bail!(
                "use evolve --from to continue an editable draft; authoring cannot replay approvals"
            );
        }
        execution.authoring = true;
        execution.restricted = true;
        execution.existing_workflow = author.revision_context().map_err(anyhow::Error::msg)?;
        execution.provider_inventory =
            lazyhand_providers::provider_inventory(dir).map_err(anyhow::Error::msg)?;
    }
    lazyhand_providers::validate_run_bindings(pkg, dir, &execution.roles, execution.authoring)
        .map_err(anyhow::Error::msg)?;
    let execution = Arc::new(execution);
    let secrets = workflow_secrets(dir)?;
    let providers = build_provider_registry(
        dir,
        pkg,
        &args.judge_fixtures,
        &args.record_judge,
        Arc::clone(&secrets),
    )?;
    let rt = Runtime::new(providers, Arc::clone(&secrets));
    let (approvals, script_base) = configured_approvals(dir)?;
    let consent = if execution.restricted {
        let effective = rt.resolve_config(pkg, args.no_strict)?;
        if !effective.strict {
            bail!("restricted project runs require strict mode");
        }
        if terminal.is_none() && args.dir.is_none() {
            bail!("external headless execution requires an explicit --dir target");
        }
        ProjectConsent::authorize(
            pkg,
            &execution,
            &effective,
            args.provider.as_deref(),
            lazyhand_policy::approval_override_type(
                args.approve.as_deref(),
                approvals.channel.as_ref(),
            ),
            terminal.clone(),
            &cancel,
        )
        .await?
    } else {
        None
    };
    let tty = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    let telegram = approvals.telegram.enabled && args.approve.is_none();
    let resolved = resolve_run_approval_channel(
        args.approve.as_deref(),
        approvals.channel.as_ref(),
        tty,
        &script_base,
        telegram,
    )?;
    if let Some(note) = resolved.note {
        eprintln!("{note}");
    }
    let prompt_grants = !execution.restricted
        && events.tui.is_none()
        && resolved
            .channel
            .as_ref()
            .is_some_and(|channel| interactive_grant_prompt(channel, events));
    let stubs = match &args.stubs {
        Some(p) => DryRunStubs::load(p).map_err(|e| anyhow::anyhow!(e))?,
        None => DryRunStubs::default(),
    };
    let redactor = lazyhand_secrets::Redactor::new();
    let companion = if telegram
        && resolved
            .channel
            .as_ref()
            .is_none_or(|channel| channel.is_terminal())
    {
        super::telegram::companion(&approvals.telegram, secrets.as_ref(), &redactor).await?
    } else {
        None
    };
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

    let mut opts = RunOptions::default();
    opts.inputs = inputs;
    opts.execution = Some(Arc::clone(&execution));
    opts.consent = consent;
    opts.authoring_session = session.clone();
    opts.mode = mode;
    opts.provider_override = args.provider.clone();
    opts.no_strict = args.no_strict;
    opts.stubs = stubs;
    opts.step_mode = args.step;
    opts.step_lines = args.step_lines;
    opts.debug = args.debug;
    if let Some(path) = resume_path {
        let from = args
            .from_step
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("--resume requires --from-step"))?;
        let historic = lazyhand_runtime::load_historic_run(&path).map_err(anyhow::Error::msg)?;
        let inject = args
            .inject
            .iter()
            .map(|raw| lazyhand_runtime::parse_inject(raw).map_err(anyhow::Error::msg))
            .collect::<Result<Vec<_>>>()?;
        let mut plan = lazyhand_runtime::plan_resume(pkg, &historic, from, &inject)
            .map_err(anyhow::Error::msg)?;
        if let Some((step, value)) = &args.resume_seed {
            let steps = lazyhand_runtime::current_step_names(pkg).map_err(anyhow::Error::msg)?;
            lazyhand_runtime::apply_edited_seed(&mut plan, &steps, step, value.clone());
        }
        opts.resume = Some(plan);
    } else if !args.inject.is_empty() || args.from_step.is_some() {
        bail!("--from-step and --inject require --resume");
    }
    opts.cancel = cancel;
    opts.approval_channel = resolved.channel;
    opts.terminal_channel = events.tui.clone().or_else(|| {
        if opts.consent.is_some() && tty {
            Some(Arc::new(lazyhand_policy::TerminalChannel::project())
                as Arc<dyn lazyhand_policy::InteractionChannel>)
        } else {
            None
        }
    });
    opts.companion_channel = companion;
    opts.event_sinks = events.sinks.clone();
    opts.events_flow = events.flow;
    opts.events_locals = events.locals;
    opts.on_pending_grants = on_pending_grants;
    opts.redactor = Some(redactor.clone());
    let with_drafts = |err: anyhow::Error| {
        let paths = session
            .as_ref()
            .map(|a| a.written_drafts())
            .unwrap_or_default()
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        if paths.is_empty() {
            err
        } else {
            anyhow::anyhow!("{err:#}; editable drafts kept at {paths}")
        }
    };
    let mut result = rt.run(pkg, opts).await.map_err(|e| with_drafts(e.into()))?;
    let draft = if let Some(author) = session.as_ref() {
        super::evolve::finish(author, &result, args)
            .await
            .map_err(with_drafts)
    } else {
        Ok(None)
    };
    if let Err(err) = &draft
        && result.status != RunStatus::Cancelled
        && let Some(root) = result
            .spans
            .iter_mut()
            .find(|span| span.parent_span_id.is_none() && span.name == "lazyhand.run")
    {
        root.status = lazyhand_telemetry::SpanStatus::Error;
        root.attributes.insert(
            "error".into(),
            Value::String(redactor.redact(&format!("{err:#}"))),
        );
    }
    let history = record_run(pkg, &execution, &result);
    if session.is_some() && result.outputs["planning_paused"] == true && draft.is_ok() {
        history.context("Planning stopped but the plan could not be saved to history")?;
        anyhow::ensure!(
            result.spans.iter().any(|span| span.parent_span_id.is_none()
                && super::evolve::planning::can_continue(span, &result.spans)),
            "Planning stopped, but the recorded plan is incomplete or redacted. Start a fresh authoring run."
        );
    } else if let Err(err) = history {
        eprintln!("could not record run history: {err:#}");
    }
    Ok((result, prompt_grants, draft?))
}

fn interactive_grant_prompt(
    channel: &Arc<dyn lazyhand_policy::InteractionChannel>,
    events: &EventRunConfig,
) -> bool {
    if events.jsonl_stdout || !std::io::stdin().is_terminal() {
        return false;
    }
    channel.is_terminal()
}

fn configured_approvals(dir: &Path) -> Result<(ApprovalsConfig, PathBuf)> {
    let Some(workspace) = Workspace::discover(dir) else {
        return Ok((ApprovalsConfig::default(), dir.to_path_buf()));
    };
    let approvals = workspace.approvals().map_err(anyhow::Error::msg)?;
    Ok((approvals, workspace.root.as_std_path().to_path_buf()))
}

fn assemble_inputs(
    raw_inputs: &[String],
    positional_value: Option<&str>,
    pkg: &WorkflowPackage,
) -> Result<IndexMap<String, Value>> {
    let Some(value) = positional_value else {
        return parse_cli_inputs(raw_inputs, pkg);
    };
    let name = require_sole_input(pkg)?;
    if raw_inputs.iter().any(|item| cli_input_sets(item, &name)) {
        bail!("`{name}` was given both as a positional argument and as `--input {name}=`");
    }
    let mut raw = raw_inputs.to_vec();
    raw.push(format!("{name}={value}"));
    parse_cli_inputs(&raw, pkg)
}

pub(crate) fn provider_error_hint(error: &str) -> Option<&'static str> {
    if error.contains("call cancelled") {
        return None;
    }
    if error.contains("restricted runs do not support CLI model provider") {
        return Some("Use isolated grok_build for your subscription, or Bedrock / the xAI API.");
    }
    if error.contains("no model provider is configured") || error.contains("unknown provider alias")
    {
        return Some("hint: run `lazyhand init` to configure a provider");
    }
    if error.contains("provider `") {
        return Some("hint: run `lazyhand providers doctor`");
    }
    None
}

fn cli_input_sets(item: &str, name: &str) -> bool {
    let trimmed = item.trim();
    if trimmed.starts_with('{') {
        return serde_json::from_str::<Value>(trimmed)
            .ok()
            .and_then(|value| value.as_object().map(|map| map.contains_key(name)))
            .unwrap_or(false);
    }
    trimmed
        .split_once('=')
        .is_some_and(|(key, _)| key.trim() == name)
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, ValueEnum)]
pub(crate) enum RunOutput {
    #[default]
    Text,
    Json,
}

fn write_run_summary(result: &RunResult, to_stderr: bool, output: RunOutput) -> Result<()> {
    if output == RunOutput::Json {
        let body = serde_json::to_string(&result.outputs)?;
        if to_stderr {
            eprintln!("{body}");
        } else {
            println!("{body}");
        }
        return Ok(());
    }
    let mut lines = format!(
        "Run {} (status={:?}, trace_id={})\n",
        result.run_id, result.status, result.trace_id
    );
    for c in &result.checks {
        lines.push_str(&format!(
            "  check {}: {}\n",
            c.name,
            c.severity().summary_label(c.passed)
        ));
    }
    if let Some(error) = &result.error {
        lines.push_str("error: ");
        lines.push_str(error);
        if !error.ends_with('\n') {
            lines.push('\n');
        }
    }
    lines.push_str(&serde_json::to_string_pretty(&result.outputs)?);
    lines.push('\n');
    lines.push_str(&format_trace_summary_line(&result.spans));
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

    fn package(name: &str, inputs: &str) -> (tempfile::TempDir, WorkflowPackage) {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("manifest.yaml"),
            format!("schema: lazyhand/1\nname: {name}\nversion: 0.1.0\n{inputs}"),
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("workflow.lua"),
            "function workflow.main() return {} end\n",
        )
        .unwrap();
        let pkg = WorkflowPackage::load(Utf8Path::from_path(tmp.path()).unwrap()).unwrap();
        (tmp, pkg)
    }

    #[test]
    fn positional_value_fills_the_only_input_and_rejects_a_second_source() {
        let (_tmp, pkg) = package(
            "root",
            "inputs:\n  repo: { type: string }\n  mode: { type: string }\n",
        );
        let many = assemble_inputs(&[], Some("check git status"), &pkg).unwrap_err();
        assert!(many.to_string().contains("repo"), "{many}");
        assert!(many.to_string().contains("mode"), "{many}");
        assert!(many.to_string().contains("--input name=value"), "{many}");

        let (_one, sole) = package("root", "inputs:\n  repo: { type: string }\n");
        let inputs = assemble_inputs(&["note=hi".into()], Some("check git status"), &sole).unwrap();
        assert_eq!(inputs["repo"], Value::String("check git status".into()));
        assert_eq!(inputs["note"], Value::String("hi".into()));

        let flag = assemble_inputs(&["repo=from-flag".into()], None, &sole).unwrap();
        assert_eq!(flag["repo"], Value::String("from-flag".into()));

        let conflict = assemble_inputs(&["repo=from-flag".into()], Some("from-arg"), &sole);
        assert!(conflict.unwrap_err().to_string().contains("--input repo="));
        let json_conflict =
            assemble_inputs(&[r#"{"repo":"from-json"}"#.into()], Some("from-arg"), &sole);
        assert!(json_conflict.is_err());

        let (_bare, bare) = package("demo", "");
        let missing = assemble_inputs(&[], Some("check git status"), &bare).unwrap_err();
        assert!(missing.to_string().contains("no inputs"), "{missing}");
        assert!(missing.to_string().contains("demo"), "{missing}");
        assert!(
            missing.to_string().contains("--input name=value"),
            "{missing}"
        );
    }

    #[test]
    fn provider_errors_hint_at_init_or_doctor() {
        let restricted =
            provider_error_hint("restricted runs do not support CLI model provider `grok`")
                .unwrap();
        assert!(restricted.contains("xAI API") && !restricted.contains("doctor"));
        assert_eq!(
            provider_error_hint(
                "unknown provider alias `nope`; add [providers.nope] to lazyhand.toml"
            ),
            Some("hint: run `lazyhand init` to configure a provider")
        );
        assert_eq!(
            provider_error_hint("no model provider is configured; set providers.default"),
            Some("hint: run `lazyhand init` to configure a provider")
        );
        assert_eq!(
            provider_error_hint("provider `openai` returned HTTP 401: unauthorized"),
            Some("hint: run `lazyhand providers doctor`")
        );
        assert_eq!(
            provider_error_hint("provider `ollama` HTTP error: connection refused"),
            Some("hint: run `lazyhand providers doctor`")
        );
        assert!(provider_error_hint("lua-trace-boom").is_none());
        assert!(provider_error_hint("provider `ollama` call cancelled").is_none());
    }
}
