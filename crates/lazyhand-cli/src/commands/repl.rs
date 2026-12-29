use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Context, Result};
use camino::Utf8Path;
use clap::Args;
use lazyhand_format::WorkflowPackage;
use lazyhand_runtime::{ExecutionContext, ProjectConsent, Runtime};
use lazyhand_telemetry::format_trace_tree;

use crate::commands::resolve_workflow_dir;
use crate::runtime_setup::{build_provider_registry, local_channel, workflow_secrets};

#[derive(Args)]
pub(crate) struct ReplArgs {
    /// Path to the workflow folder (defaults to the current directory if it is a workflow).
    pub(crate) dir: Option<PathBuf>,

    /// Project directory for relative paths and folder grants.
    #[arg(long = "dir", value_name = "PROJECT")]
    pub(crate) project: Option<PathBuf>,

    /// Provider alias override.
    #[arg(long)]
    pub(crate) provider: Option<String>,

    /// Replay judge() answers from recorded fixtures.
    #[arg(long)]
    pub(crate) judge_fixtures: Option<PathBuf>,

    /// Approval mode: deny, allow, terminal, or script path.
    #[arg(long, default_value = "deny")]
    pub(crate) approve: String,
}

pub(crate) async fn execute(args: ReplArgs) -> Result<ExitCode> {
    let dir = resolve_workflow_dir(args.dir)?.canonicalize()?;
    if lazyhand_format::path_is_drafts(&dir) {
        anyhow::bail!("drafts must be reviewed and promoted before starting a REPL");
    }
    let terminal = local_channel();
    let execution = ExecutionContext::resolve(
        &dir,
        &std::env::current_dir()?,
        args.project.as_deref(),
        terminal.is_none(),
    )
    .map_err(anyhow::Error::msg)?;
    let utf8 = Utf8Path::from_path(&dir).context("workflow path is not UTF-8")?;
    let pkg = WorkflowPackage::load(utf8)?;
    let approval_channel =
        lazyhand_policy::parse_approval_channel(&args.approve).map_err(anyhow::Error::msg)?;
    let secrets = workflow_secrets(&dir)?;
    let providers = build_provider_registry(
        &dir,
        &pkg,
        &args.judge_fixtures,
        &None,
        Arc::clone(&secrets),
    )?;
    let rt = Runtime::new(providers, secrets);
    if execution.restricted {
        ProjectConsent::authorize(
            &pkg,
            &execution,
            &rt.resolve_config(&pkg, false)?,
            args.provider.as_deref(),
            lazyhand_policy::approval_override_type(Some(&args.approve), None),
            terminal,
            &tokio_util::sync::CancellationToken::new(),
        )
        .await?;
    }
    let session = rt.build_repl_session_with_context(
        &pkg,
        args.provider,
        Some(approval_channel),
        Some(Arc::new(execution)),
    )?;
    session
        .trace()
        .add_sink(Arc::new(super::run::PlainOutput::default()));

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
                        println!(
                            "Commands: :help, :trace, :quit. Enter any Lua expression or statement."
                        );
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
            Err(
                rustyline::error::ReadlineError::Eof | rustyline::error::ReadlineError::Interrupted,
            ) => break,
            Err(e) => {
                eprintln!("readline error: {e}");
                break;
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}
