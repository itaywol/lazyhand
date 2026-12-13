use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use camino::Utf8Path;
use clap::{Args, Subcommand, ValueEnum};
use lazyhand_format::{GrantDiff, HarnessPackage, Workspace, format_grant};
use lazyhand_runtime::run_lua_tests;
use lazyhand_secrets::EnvSecretProvider;
use serde_json::json;

use crate::commands::check::{print_check_summary, run_check_once};
use crate::commands::resolve_harness_dir;

#[derive(Args)]
pub(crate) struct HarnessArgs {
    #[command(subcommand)]
    command: HarnessCommand,
}

#[derive(Clone, Copy, Debug, Default, ValueEnum)]
enum ListFormat {
    #[default]
    Text,
    Json,
}

#[derive(Subcommand)]
enum HarnessCommand {
    /// Validate a harness directory, workspace member name, `_drafts/<name>`, or draft name.
    Check {
        /// Path, member name, `_drafts/<name>`, or draft name (defaults to the enclosing harness).
        target: Option<PathBuf>,
    },
    /// List registered harnesses in the workspace.
    #[command(visible_alias = "ls")]
    List {
        /// Output format (`text` or `json`).
        #[arg(long, value_enum, default_value_t = ListFormat::Text)]
        format: ListFormat,
        /// Workspace root. Defaults to walking up from the current directory to `lazyhand.toml`.
        #[arg(long)]
        workspace: Option<PathBuf>,
    },
    /// Check, test, show the permissions diff, and promote a draft into the workspace.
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
            let dir = resolve_check_target(target)?;
            if let Some(workspace) = Workspace::discover(&dir) {
                workspace.members().map_err(anyhow::Error::msg)?;
            }
            let summary = run_check_once(&dir);
            print_check_summary(&dir, &summary, false);
            if summary.is_ok() {
                Ok(ExitCode::SUCCESS)
            } else {
                Ok(ExitCode::FAILURE)
            }
        }
        HarnessCommand::List { format, workspace } => list_members(format, workspace),
        HarnessCommand::Promote {
            name,
            yes,
            workspace,
        } => promote(&name, yes, workspace).await,
    }
}

fn list_members(format: ListFormat, explicit: Option<PathBuf>) -> Result<ExitCode> {
    let workspace = open_workspace(explicit)?;
    let members = workspace.members().map_err(anyhow::Error::msg)?;
    match format {
        ListFormat::Text => {
            let width = members.iter().map(|m| m.name.len()).max().unwrap_or(0);
            for member in &members {
                println!(
                    "{:<width$}  {}",
                    member.name,
                    member.rel_path,
                    width = width
                );
            }
        }
        ListFormat::Json => {
            let entries: Vec<_> = members
                .iter()
                .map(|m| json!({ "name": m.name, "path": m.rel_path }))
                .collect();
            println!("{}", serde_json::to_string_pretty(&entries)?);
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn resolve_check_target(target: Option<PathBuf>) -> Result<PathBuf> {
    let Some(raw) = target else {
        return resolve_harness_dir(None);
    };
    if raw.exists() {
        return Ok(raw);
    }
    let start = std::env::current_dir()?;
    if let Some(workspace) = Workspace::discover(&start) {
        workspace.members().map_err(anyhow::Error::msg)?;
        if let Some(utf8) = Utf8Path::from_path(&raw) {
            let joined = workspace.root.join(utf8);
            if joined.exists() {
                return Ok(joined.into_std_path_buf());
            }
        }
        let raw_str = raw.to_string_lossy();
        let draft_name = raw_str
            .trim()
            .trim_start_matches("./")
            .trim_start_matches("_drafts/");
        let draft = workspace.draft_dir(draft_name);
        if draft.is_dir() {
            return Ok(draft);
        }
    }
    resolve_harness_dir(Some(raw))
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

    let (dest_rel, dest) = workspace.promote_dest(name).map_err(anyhow::Error::msg)?;
    if let Some(existing) = workspace
        .find_member(&pkg.manifest.name)
        .map_err(anyhow::Error::msg)?
        && existing.rel_path != dest_rel
    {
        bail!(
            "cannot promote `{name}`: harness name `{}` is already registered at `{}`",
            pkg.manifest.name,
            existing.rel_path
        );
    }

    let previous = if dest.is_dir() {
        Utf8Path::from_path(&dest).and_then(|path| HarnessPackage::load(path).ok())
    } else {
        None
    };
    print_permissions(name, previous.as_ref(), &pkg);
    confirm(name, &dest_rel, yes)?;
    if dest.exists() {
        std::fs::remove_dir_all(&dest)
            .with_context(|| format!("failed to replace `{dest_rel}`"))?;
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::rename(&draft, &dest)
        .with_context(|| format!("failed to move `_drafts/{name}` to `{dest_rel}`"))?;
    if workspace
        .append_member_to_toml(&dest_rel)
        .map_err(anyhow::Error::msg)?
    {
        println!("added `{dest_rel}` to lazyhand.toml");
    }
    println!("promoted `_drafts/{name}` -> `{dest_rel}`");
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

fn confirm(name: &str, dest_rel: &str, yes: bool) -> Result<()> {
    if yes {
        return Ok(());
    }
    if !std::io::stdin().is_terminal() {
        bail!("refusing to promote `{name}` without --yes when stdin is not a terminal");
    }
    eprint!("Promote `{name}` from `_drafts/{name}` to `{dest_rel}`? [y/N] ");
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    if matches!(line.trim(), "y" | "Y" | "yes" | "YES") {
        Ok(())
    } else {
        bail!("promotion cancelled");
    }
}
