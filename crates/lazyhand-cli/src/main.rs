mod watch;

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use camino::Utf8Path;
use clap::{Args, Parser, Subcommand};
use indexmap::IndexMap;
use lazyhand_format::{generate_manifest_schema, HarnessPackage, ParamType};
use lazyhand_policy::{ApprovalChannel, AutoChannel, ScriptedChannel, TerminalChannel};
use lazyhand_providers::{run_providers_doctor, ProviderRegistry, UserConfig};
use lazyhand_runtime::{
    run_lua_tests, start_debounced_watcher, DryRunStubs, RunMode, RunOptions, RunResult,
    RunStatus, Runtime, DEFAULT_DEBOUNCE_MS, LAZYHAND_D_LUA,
};
use lazyhand_secrets::EnvSecretProvider;
use lazyhand_telemetry::{
    format_trace_tree, init_otlp_tracer, init_stdout_otel_tracer, OtelGuard, TraceRecorder,
    TraceTarget,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

#[derive(Parser)]
#[command(
    name = "lazyhand",
    version,
    about = "Run hand-written Lua harnesses under permissions, limits, approvals, typed judge() calls, and OpenTelemetry traces"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Validate manifest.yaml, prompts, require() modules, and Lua syntax without executing the harness.
    Check(CheckArgs),

    /// Run a harness package.
    Run(RunArgs),

    /// Run tests/*.test.lua inside the embedded runtime with mocked capabilities.
    Test(TestArgs),

    /// Pretty-print a recorded trace file (or `last` for the most recent run).
    Trace(TraceArgs),

    /// Interactive Lua REPL loaded with the harness environment in dry-run mode.
    Repl(ReplArgs),

    /// Inspect and diagnose configured model providers.
    Providers {
        #[command(subcommand)]
        command: ProvidersCommands,
    },

    /// Write LuaLS typings (lazyhand.d.lua, .luarc.json) and manifest.schema.json into a harness directory.
    InitLsp(InitLspArgs),

    /// Print the JSON Schema for manifest.yaml.
    Schema,
}

#[derive(Args)]
struct CheckArgs {
    /// Path to the harness folder.
    dir: PathBuf,

    /// Re-run check on every file change for live feedback (never executes the harness).
    #[arg(long)]
    watch: bool,

    /// Do not clear the terminal between --watch re-checks.
    #[arg(long)]
    no_clear: bool,
}

#[derive(Args, Clone)]
struct RunArgs {
    /// Path to the harness folder.
    dir: PathBuf,

    /// Input key=value pairs (repeatable).
    #[arg(long = "input", short = 'i')]
    inputs: Vec<String>,

    /// Dry-run mode: reads allowed, mutating capabilities logged and stubbed.
    #[arg(long)]
    dry_run: bool,

    /// Canned stub results YAML/JSON file for --dry-run.
    #[arg(long)]
    stubs: Option<PathBuf>,

    /// Approval mode: deny, allow, terminal, or path to a script.yaml/json file.
    #[arg(long, default_value = "deny")]
    approve: String,

    /// Override default model provider alias for this run.
    #[arg(long)]
    provider: Option<String>,

    /// Replay judge() answers from recorded fixtures in this directory (no network).
    #[arg(long)]
    judge_fixtures: Option<PathBuf>,

    /// Record real judge() answers as fixtures into this directory.
    #[arg(long)]
    record_judge: Option<PathBuf>,

    /// Trace output target: console, file:<path>, otlp:<url>, stdout-otel, or none.
    #[arg(long, default_value = "none")]
    trace: String,

    /// Pause before every capability call and wait for next/continue/quit.
    #[arg(long)]
    step: bool,

    /// With --step, also pause on every Lua source line.
    #[arg(long)]
    step_lines: bool,

    /// Turn strict mode off (loosening: requires approval before the run starts).
    #[arg(long)]
    no_strict: bool,

    /// Reload and re-run whenever watched harness files change (cancels in-flight runs).
    #[arg(long)]
    hot: bool,

    /// Do not clear the terminal between --hot reloads.
    #[arg(long)]
    no_clear: bool,
}

#[derive(Args)]
struct TestArgs {
    /// Path to the harness folder.
    dir: PathBuf,
}

#[derive(Args)]
struct TraceArgs {
    /// Path to a JSONL trace file, or `last` to view the most recent trace.
    target: String,
}

#[derive(Args)]
struct ReplArgs {
    /// Path to the harness folder.
    dir: PathBuf,

    /// Provider alias override.
    #[arg(long)]
    provider: Option<String>,

    /// Replay judge() answers from recorded fixtures.
    #[arg(long)]
    judge_fixtures: Option<PathBuf>,

    /// Approval mode: deny, allow, terminal, or script path.
    #[arg(long, default_value = "deny")]
    approve: String,
}

#[derive(Subcommand)]
enum ProvidersCommands {
    /// Check every configured provider (key presence, reachability, Ollama models & WSL hints).
    Doctor,
}

#[derive(Args)]
struct InitLspArgs {
    /// Path to the harness folder.
    dir: PathBuf,
}

fn default_last_trace_path() -> PathBuf {
    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join(".lazyhand")
        .join("last-trace.jsonl")
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Check(args) => cmd_check(args).await,
        Commands::Run(args) => cmd_run(args).await,
        Commands::Test(args) => cmd_test(args).await,
        Commands::Trace(args) => cmd_trace(args),
        Commands::Repl(args) => cmd_repl(args).await,
        Commands::Providers {
            command: ProvidersCommands::Doctor,
        } => cmd_providers_doctor().await,
        Commands::InitLsp(args) => cmd_init_lsp(args),
        Commands::Schema => {
            let schema = generate_manifest_schema();
            println!("{}", serde_json::to_string_pretty(&schema)?);
            Ok(())
        }
    }
}

async fn cmd_check(args: CheckArgs) -> Result<()> {
    if args.watch {
        let shutdown = CancellationToken::new();
        let sc = shutdown.clone();
        tokio::spawn(async move {
            let _ = tokio::signal::ctrl_c().await;
            sc.cancel();
        });
        return watch::run_check_watch(args.dir, args.no_clear, shutdown).await;
    }

    let summary = watch::run_check_once(&args.dir);
    watch::print_check_summary(&args.dir, &summary, false);
    if !summary.is_ok() {
        std::process::exit(1);
    }
    Ok(())
}

fn parse_approval_channel(spec: &str) -> Result<Arc<dyn ApprovalChannel>> {
    match spec.trim() {
        "deny" => Ok(Arc::new(AutoChannel::deny())),
        "allow" => Ok(Arc::new(AutoChannel::allow())),
        "terminal" => Ok(Arc::new(TerminalChannel::default())),
        path_str => {
            let ch = ScriptedChannel::from_file(Path::new(path_str))
                .map_err(|e| anyhow::anyhow!(e))?;
            Ok(Arc::new(ch))
        }
    }
}

fn parse_cli_inputs(
    raw_inputs: &[String],
    pkg: &HarnessPackage,
) -> Result<IndexMap<String, Value>> {
    let mut map = IndexMap::new();
    for item in raw_inputs {
        let Some((k, v)) = item.split_once('=') else {
            bail!("invalid --input `{item}`: expected KEY=VALUE");
        };
        let coerced = match pkg.manifest.inputs.get(k).map(|s| s.param_type) {
            Some(ParamType::Boolean) => match v {
                "true" => Value::Bool(true),
                "false" => Value::Bool(false),
                _ => bail!("input `{k}` expects boolean (`true` or `false`), got `{v}`"),
            },
            Some(ParamType::Integer) => Value::Number(
                v.parse::<i64>()
                    .with_context(|| format!("input `{k}` expects integer, got `{v}`"))?
                    .into(),
            ),
            Some(ParamType::Number) => {
                let f: f64 = v
                    .parse()
                    .with_context(|| format!("input `{k}` expects number, got `{v}`"))?;
                serde_json::Number::from_f64(f)
                    .map(Value::Number)
                    .context("non-finite float")?
            }
            Some(ParamType::Array | ParamType::Object) => serde_json::from_str(v)
                .with_context(|| format!("input `{k}` expects JSON value"))?,
            Some(ParamType::Path) => {
                let p = Path::new(v);
                if !p.is_absolute() && p.exists() {
                    let abs = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
                    Value::String(abs.display().to_string())
                } else {
                    Value::String(v.to_string())
                }
            }
            _ => Value::String(v.to_string()),
        };
        map.insert(k.to_string(), coerced);
    }
    Ok(map)
}

fn build_provider_registry(
    harness_dir: &Path,
    pkg: &HarnessPackage,
    judge_fixtures: &Option<PathBuf>,
    record_judge: &Option<PathBuf>,
    secrets: Arc<EnvSecretProvider>,
) -> Result<ProviderRegistry> {
    let (user_cfg, _paths) =
        UserConfig::load_with_defaults(Some(harness_dir)).map_err(|e| anyhow::anyhow!(e))?;
    let mut reg = ProviderRegistry::from_user_config(&user_cfg, secrets);
    if let Some(fix_dir) = judge_fixtures {
        let mut aliases = pkg.manifest.providers.allow.clone();
        if let Some(def) = &pkg.manifest.providers.default {
            aliases.push(def.clone());
        }
        reg.override_with_fixtures(fix_dir, &aliases);
    } else if let Some(rec_dir) = record_judge {
        reg.wrap_with_recorder(rec_dir);
    }
    Ok(reg)
}

async fn execute_single_run(
    args: &RunArgs,
    pkg: HarnessPackage,
    cancel: CancellationToken,
    trace_target: &TraceTarget,
) -> Result<RunResult> {
    let inputs = parse_cli_inputs(&args.inputs, &pkg)?;
    let approval_channel = parse_approval_channel(&args.approve)?;
    let stubs = match &args.stubs {
        Some(p) => DryRunStubs::load(p).map_err(|e| anyhow::anyhow!(e))?,
        None => DryRunStubs::default(),
    };
    let secrets = Arc::new(EnvSecretProvider);
    let providers = build_provider_registry(
        &args.dir,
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
                approval_channel: Some(approval_channel),
                test_mocks: None,
                work_base_override: None,
            },
        )
        .await?;

    // Save last trace for `lazyhand trace last`
    let last_path = default_last_trace_path();
    let _ = write_spans_jsonl(&last_path, &result.spans);

    // Handle requested trace output target
    match trace_target {
        TraceTarget::Console => {
            println!("{}", format_trace_tree(&result.spans));
        }
        TraceTarget::File(path) => {
            write_spans_jsonl(path, &result.spans)?;
        }
        TraceTarget::None | TraceTarget::Otlp(_) | TraceTarget::StdoutOtel => {}
    }

    println!(
        "Run {} (status={:?}, trace_id={})",
        result.run_id, result.status, result.trace_id
    );
    if !result.checks.is_empty() {
        for c in &result.checks {
            println!("  check {}: {}", c.name, if c.passed { "PASS" } else { "FAIL" });
        }
    }
    println!("{}", serde_json::to_string_pretty(&result.outputs)?);

    Ok(result)
}

fn write_spans_jsonl(path: &Path, spans: &[lazyhand_telemetry::SpanRecord]) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let mut buf = String::new();
    for s in spans {
        buf.push_str(&serde_json::to_string(s)?);
        buf.push('\n');
    }
    std::fs::write(path, buf)?;
    Ok(())
}

async fn cmd_run(args: RunArgs) -> Result<()> {
    let trace_target = TraceTarget::parse(&args.trace)?;
    let _otel_guard: Option<OtelGuard> = match &trace_target {
        TraceTarget::Otlp(url) => Some(init_otlp_tracer(url)?),
        TraceTarget::StdoutOtel => Some(init_stdout_otel_tracer()?),
        _ => None,
    };

    if args.hot {
        let extra_configs = watch::collect_config_paths(&args.dir);
        let (_watcher, change_rx) =
            start_debounced_watcher(args.dir.clone(), extra_configs, DEFAULT_DEBOUNCE_MS)
                .map_err(|e| anyhow::anyhow!(e))?;

        let shutdown = CancellationToken::new();
        let sc = shutdown.clone();
        tokio::spawn(async move {
            let _ = tokio::signal::ctrl_c().await;
            sc.cancel();
        });

        let args_arc = Arc::new(args.clone());
        let tt_arc = Arc::new(trace_target);
        return watch::run_hot_loop(
            args.dir.clone(),
            args.no_clear,
            shutdown,
            change_rx,
            move |pkg, cancel| {
                let a = Arc::clone(&args_arc);
                let tt = Arc::clone(&tt_arc);
                async move { execute_single_run(&a, pkg, cancel, &tt).await }
            },
            |_| {},
        )
        .await;
    }

    let utf8 = Utf8Path::from_path(&args.dir).context("harness path is not UTF-8")?;
    let pkg = HarnessPackage::load(utf8)?;

    let cancel = CancellationToken::new();
    let cc = cancel.clone();
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        cc.cancel();
    });

    let res = execute_single_run(&args, pkg, cancel, &trace_target).await?;
    if res.status != RunStatus::Ok {
        std::process::exit(1);
    }
    Ok(())
}

async fn cmd_test(args: TestArgs) -> Result<()> {
    let utf8 = Utf8Path::from_path(&args.dir).context("harness path is not UTF-8")?;
    let pkg = HarnessPackage::load(utf8)?;
    if pkg.test_files.is_empty() {
        println!("No tests/*.test.lua files found in `{}`.", args.dir.display());
        return Ok(());
    }

    let secrets = Arc::new(EnvSecretProvider);
    let suite = run_lua_tests(&pkg, secrets).await?;
    for case in &suite.cases {
        if case.passed {
            println!("  PASS {} ({}ms)", case.name, case.duration_ms);
        } else {
            println!(
                "  FAIL {} ({}ms): {}",
                case.name,
                case.duration_ms,
                case.error.as_deref().unwrap_or("unknown error")
            );
        }
    }
    println!(
        "\n{} passed, {} failed ({} total)",
        suite.passed_count(),
        suite.failed_count(),
        suite.cases.len()
    );
    if !suite.all_passed() {
        std::process::exit(1);
    }
    Ok(())
}

fn cmd_trace(args: TraceArgs) -> Result<()> {
    let path = if args.target == "last" {
        default_last_trace_path()
    } else {
        PathBuf::from(&args.target)
    };
    if !path.exists() {
        bail!("trace file `{}` does not exist", path.display());
    }
    let spans = TraceRecorder::read_jsonl(&path)?;
    print!("{}", format_trace_tree(&spans));
    Ok(())
}

async fn cmd_repl(args: ReplArgs) -> Result<()> {
    let utf8 = Utf8Path::from_path(&args.dir).context("harness path is not UTF-8")?;
    let pkg = HarnessPackage::load(utf8)?;
    let approval_channel = parse_approval_channel(&args.approve)?;
    let secrets = Arc::new(EnvSecretProvider);
    let providers = build_provider_registry(
        &args.dir,
        &pkg,
        &args.judge_fixtures,
        &None,
        Arc::clone(&secrets),
    )?;
    let rt = Runtime::new(providers, secrets);
    let session = rt.build_repl_session(&pkg, args.provider, Some(approval_channel))?;

    println!(
        "Lazyhand REPL for `{}` (dry-run mode, strict={}). Type :help or :quit.",
        pkg.manifest.name, pkg.manifest.strict
    );

    let mut rl = rustyline::DefaultEditor::new()?;
    loop {
        let prompt = if std::io::stdin().is_terminal() {
            "lazyhand> "
        } else {
            ""
        };
        match rl.readline(prompt) {
            Ok(line) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let _ = rl.add_history_entry(trimmed);
                match trimmed {
                    ":quit" | ":q" | "exit" => break,
                    ":help" | ":h" => {
                        println!("Commands: :help, :trace, :quit. Enter any Lua expression or statement.");
                        continue;
                    }
                    ":trace" => {
                        print!("{}", format_trace_tree(&session.trace().spans()));
                        continue;
                    }
                    _ => {}
                }

                match session.eval_line(trimmed).await {
                    Ok(Some(s)) => println!("{s}"),
                    Ok(None) => {}
                    Err(e) => eprintln!("error: {e}"),
                }
            }
            Err(rustyline::error::ReadlineError::Eof | rustyline::error::ReadlineError::Interrupted) => {
                break;
            }
            Err(e) => {
                eprintln!("readline error: {e}");
                break;
            }
        }
    }
    Ok(())
}

async fn cmd_providers_doctor() -> Result<()> {
    let cwd = std::env::current_dir().ok();
    let (cfg, loaded_paths) =
        UserConfig::load_with_defaults(cwd.as_deref()).map_err(|e| anyhow::anyhow!(e))?;

    if loaded_paths.is_empty() {
        println!("Config: using built-in defaults (no lazyhand.toml found)");
    } else {
        for p in &loaded_paths {
            println!("Config: {}", p.display());
        }
    }

    let secrets = EnvSecretProvider;
    let entries = run_providers_doctor(&cfg, &secrets).await;
    for entry in entries {
        let status = if entry.reachable { "OK" } else { "UNREACHABLE" };
        println!("\n[{}] ({:?}) — {}", entry.alias, entry.kind, status);
        if let Some(url) = &entry.base_url {
            println!("  base_url: {url}");
        }
        if let Some(model) = &entry.model {
            println!("  model:    {model}");
        }
        if let Some(sec_name) = &entry.api_key_secret {
            let present = entry.api_key_present.unwrap_or(false);
            println!(
                "  api_key:  secret `{sec_name}` ({})",
                if present { "present" } else { "MISSING" }
            );
        }
        if !entry.installed_models.is_empty() {
            println!("  models:   {}", entry.installed_models.join(", "));
        }
        for line in entry.detail.lines() {
            println!("  detail:   {line}");
        }
    }
    Ok(())
}

fn cmd_init_lsp(args: InitLspArgs) -> Result<()> {
    std::fs::create_dir_all(&args.dir)?;

    let d_lua_path = args.dir.join("lazyhand.d.lua");
    std::fs::write(&d_lua_path, LAZYHAND_D_LUA)?;

    let luarc_path = args.dir.join(".luarc.json");
    let luarc = serde_json::json!({
        "$schema": "https://raw.githubusercontent.com/LuaLS/vscode-lua/master/setting/schema.json",
        "runtime": {
            "version": "Lua 5.4"
        },
        "workspace": {
            "library": ["./lazyhand.d.lua"],
            "checkThirdParty": false
        },
        "diagnostics": {
            "globals": ["harness", "fs", "shell", "http", "json", "judge", "permissions", "secrets", "log", "check", "step", "sensitive"]
        }
    });
    std::fs::write(&luarc_path, serde_json::to_string_pretty(&luarc)? + "\n")?;

    let schema_path = args.dir.join("manifest.schema.json");
    let schema = generate_manifest_schema();
    std::fs::write(&schema_path, serde_json::to_string_pretty(&schema)? + "\n")?;

    println!("Wrote:");
    println!("  {}", d_lua_path.display());
    println!("  {}", luarc_path.display());
    println!("  {}", schema_path.display());
    Ok(())
}
