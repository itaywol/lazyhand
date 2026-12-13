use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use camino::Utf8Path;
use clap::{Args, Subcommand};
use lazyhand_format::{GrantDiff, HarnessPackage, Workspace, format_grant};
use lazyhand_runtime::run_lua_tests;
use lazyhand_secrets::EnvSecretProvider;

use crate::commands::check::{print_check_summary, run_check_once};
use crate::commands::resolve_harness_dir;

#[derive(Args)]
pub(crate) struct HarnessArgs {
    #[command(subcommand)]
    command: HarnessCommand,
}

#[derive(Subcommand)]
enum HarnessCommand {
    /// Validate a harness directory, `_drafts/<name>`, or a draft name.
    Check {
        /// Directory, `_drafts/<name>`, or draft name (defaults to the current directory if it is a harness).
        target: Option<PathBuf>,
    },
    /// Check, test, show the permissions diff, and move a draft into `harnesses/`.
    Promote {
        /// Draft name under `_drafts/`.
        name: String,
        /// Skip the confirmation prompt.
        #[arg(long)]
        yes: bool,
        /// Workspace root. Defaults to walking up from the current directory to `lazyhand.toml`.
        #[arg(long)]
        workspace: Option<PathBuf>,
    },
}

pub(crate) async fn execute(args: HarnessArgs) -> Result<ExitCode> {
    match args.command {
        HarnessCommand::Check { target } => {
            let dir = match target {
                Some(target) => resolve_check_target(&target),
                None => resolve_harness_dir(None)?,
            };
            let summary = run_check_once(&dir);
            print_check_summary(&dir, &summary, false);
            if summary.is_ok() {
                Ok(ExitCode::SUCCESS)
            } else {
                Ok(ExitCode::FAILURE)
            }
        }
        HarnessCommand::Promote {
            name,
            yes,
            workspace,
        } => promote(&name, yes, workspace).await,
    }
}

fn resolve_check_target(target: &Path) -> PathBuf {
    if target.exists() {
        return target.to_path_buf();
    }
    let start = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let Some(workspace) = Workspace::discover(&start) else {
        return target.to_path_buf();
    };
    if let Some(utf8) = Utf8Path::from_path(target) {
        let joined = workspace.root.join(utf8);
        if joined.exists() {
            return joined.into_std_path_buf();
        }
    }
    let raw = target.to_string_lossy();
    let name = raw
        .trim()
        .trim_start_matches("./")
        .trim_start_matches("_drafts/");
    let draft = workspace.draft_dir(name);
    if draft.is_dir() {
        return draft;
    }
    let harness = workspace.harness_dir(name);
    if harness.is_dir() {
        return harness;
    }
    target.to_path_buf()
}

async fn promote(name: &str, yes: bool, explicit: Option<PathBuf>) -> Result<ExitCode> {
    let workspace = open_workspace(explicit)?;
    lazyhand_format::validate_harness_name(name).map_err(anyhow::Error::msg)?;
    let draft = workspace.draft_dir(name);
    if !draft.is_dir() {
        bail!("draft `_drafts/{name}` does not exist");
    }
    let summary = run_check_once(&draft);
    print_check_summary(&draft, &summary, false);
    if !summary.is_ok() {
        bail!("`lazyhand harness check` failed for `_drafts/{name}`");
    }
    let utf8 = Utf8Path::from_path(&draft).context("draft path is not UTF-8")?;
    let pkg = HarnessPackage::load(utf8)?;
    let secrets = Arc::new(EnvSecretProvider);
    let suite = run_lua_tests(&pkg, secrets).await?;
    for case in &suite.cases {
        if case.passed {
            println!("ok {} {}", case.file, case.name);
        } else {
            eprintln!(
                "FAIL {} {}: {}",
                case.file,
                case.name,
                case.error.as_deref().unwrap_or("failed")
            );
        }
    }
    if !suite.all_passed() {
        bail!("`lazyhand test` failed for `_drafts/{name}`");
    }

    let dest = workspace.harness_dir(name);
    let previous = if dest.is_dir() {
        Utf8Path::from_path(&dest).and_then(|path| HarnessPackage::load(path).ok())
    } else {
        None
    };
    print_permissions(name, previous.as_ref(), &pkg);
    confirm(name, yes)?;
    if dest.exists() {
        std::fs::remove_dir_all(&dest)
            .with_context(|| format!("failed to replace harnesses/{name}"))?;
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::rename(&draft, &dest)
        .with_context(|| format!("failed to move `_drafts/{name}` to `harnesses/{name}`"))?;
    println!("promoted `_drafts/{name}` -> `harnesses/{name}`");
    Ok(ExitCode::SUCCESS)
}

fn open_workspace(explicit: Option<PathBuf>) -> Result<Workspace> {
    if let Some(path) = explicit {
        let utf8 = Utf8Path::from_path(&path).context("workspace path is not UTF-8")?;
        if !utf8.join("lazyhand.toml").is_file() {
            bail!("`{}` has no lazyhand.toml", path.display());
        }
        return Ok(Workspace::at(utf8));
    }
    let cwd = std::env::current_dir()?;
    Workspace::discover(&cwd)
        .context("no workspace found (walk up from the current directory to lazyhand.toml)")
}

fn print_permissions(name: &str, previous: Option<&HarnessPackage>, proposed: &HarnessPackage) {
    match previous {
        None => {
            println!("permissions for new harness `{name}`:");
            if proposed.manifest.grants.is_empty() {
                println!("  (none)");
            }
            for grant in &proposed.manifest.grants {
                println!("  + {}", format_grant(grant));
            }
        }
        Some(previous) => {
            let diff = GrantDiff::between(&previous.manifest.grants, &proposed.manifest.grants);
            println!("permissions diff for `{name}`:");
            if diff.added.is_empty() && diff.removed.is_empty() {
                println!("  (unchanged)");
            }
            for grant in &diff.removed {
                println!("  - {}", format_grant(grant));
            }
            for grant in &diff.added {
                println!("  + {}", format_grant(grant));
            }
        }
    }
}

fn confirm(name: &str, yes: bool) -> Result<()> {
    if yes {
        return Ok(());
    }
    if !std::io::stdin().is_terminal() {
        bail!("refusing to promote `{name}` without --yes when stdin is not a terminal");
    }
    eprint!("Promote `{name}` from `_drafts/{name}` to `harnesses/{name}`? [y/N] ");
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    if matches!(line.trim(), "y" | "Y" | "yes" | "YES") {
        Ok(())
    } else {
        bail!("promotion cancelled");
    }
}
