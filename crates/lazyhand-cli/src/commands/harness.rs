use std::collections::HashSet;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use camino::Utf8Path;
use clap::{Args, Subcommand, ValueEnum};
use lazyhand_format::{
    GrantDiff, HarnessPackage, NodeKind, Workspace, build_workflow_graph, format_grant,
    is_logical_harness_name,
};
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

struct ReadyDraft {
    name: String,
    draft: PathBuf,
    dest_rel: String,
    dest: PathBuf,
    pkg: HarnessPackage,
}

async fn promote(name: &str, yes: bool, explicit: Option<PathBuf>) -> Result<ExitCode> {
    let workspace = open_workspace(explicit)?;
    let order = promotion_set(&workspace, name)?;
    let mut ready = Vec::with_capacity(order.len());
    for draft_name in &order {
        ready.push(prepare_draft(&workspace, draft_name).await?);
    }
    for item in &ready {
        let previous = if item.dest.is_dir() {
            Utf8Path::from_path(&item.dest).and_then(|path| HarnessPackage::load(path).ok())
        } else {
            None
        };
        print_permissions(&item.name, previous.as_ref(), &item.pkg);
    }
    confirm_set(&ready, yes)?;
    for item in &ready {
        if item.dest.exists() {
            std::fs::remove_dir_all(&item.dest)
                .with_context(|| format!("failed to replace `{}`", item.dest_rel))?;
        }
        if let Some(parent) = item.dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::rename(&item.draft, &item.dest).with_context(|| {
            format!(
                "failed to move `_drafts/{}` to `{}`",
                item.name, item.dest_rel
            )
        })?;
        if workspace
            .append_member_to_toml(&item.dest_rel)
            .map_err(anyhow::Error::msg)?
        {
            println!("added `{}` to lazyhand.toml", item.dest_rel);
        }
        println!("promoted `_drafts/{}` -> `{}`", item.name, item.dest_rel);
    }
    Ok(ExitCode::SUCCESS)
}

fn promotion_set(workspace: &Workspace, name: &str) -> Result<Vec<String>> {
    lazyhand_format::validate_harness_name(name).map_err(anyhow::Error::msg)?;
    let mut ordered = Vec::new();
    let mut stack = Vec::new();
    let mut done = HashSet::new();
    walk_drafts(workspace, name, &mut stack, &mut done, &mut ordered)?;
    if ordered.is_empty() {
        bail!("draft `_drafts/{name}` does not exist");
    }
    Ok(ordered)
}

fn walk_drafts(
    workspace: &Workspace,
    name: &str,
    stack: &mut Vec<String>,
    done: &mut HashSet<String>,
    ordered: &mut Vec<String>,
) -> Result<()> {
    if done.contains(name) || stack.iter().any(|seen| seen == name) {
        return Ok(());
    }
    let draft = workspace.draft_dir(name);
    if !draft.is_dir() {
        if workspace
            .find_member(name)
            .map_err(anyhow::Error::msg)?
            .is_some()
        {
            return Ok(());
        }
        bail!("`{name}` is not a draft or a workspace member");
    }
    stack.push(name.to_string());
    let utf8 = Utf8Path::from_path(&draft).context("draft path is not UTF-8")?;
    let pkg = HarnessPackage::load(utf8)?;
    let graph = build_workflow_graph(&pkg)?;
    let targets: Vec<String> = graph
        .nodes
        .iter()
        .filter(|node| node.kind == NodeKind::Subharness)
        .filter_map(|node| node.meta.get("target").and_then(|value| value.as_str()))
        .map(str::trim)
        .filter(|target| is_logical_harness_name(target))
        .map(str::to_string)
        .collect();
    for target in targets {
        walk_drafts(workspace, &target, stack, done, ordered)?;
    }
    stack.pop();
    done.insert(name.to_string());
    ordered.push(name.to_string());
    Ok(())
}

async fn prepare_draft(workspace: &Workspace, name: &str) -> Result<ReadyDraft> {
    let draft = workspace.draft_dir(name);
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
    Ok(ReadyDraft {
        name: name.to_string(),
        draft,
        dest_rel,
        dest,
        pkg,
    })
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

fn confirm_set(ready: &[ReadyDraft], yes: bool) -> Result<()> {
    let listed = ready
        .iter()
        .map(|item| format!("`_drafts/{}` -> `{}`", item.name, item.dest_rel))
        .collect::<Vec<_>>()
        .join(", ");
    if yes {
        return Ok(());
    }
    if !std::io::stdin().is_terminal() {
        bail!("refusing to promote {listed} without --yes when stdin is not a terminal");
    }
    eprint!("Promote {listed}? [y/N] ");
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    if matches!(line.trim(), "y" | "Y" | "yes" | "YES") {
        Ok(())
    } else {
        bail!("promotion cancelled");
    }
}

#[cfg(test)]
mod tests {
    use camino::Utf8Path;

    use super::*;

    fn write_harness(dir: &std::path::Path, name: &str, lua: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(
            dir.join("manifest.yaml"),
            format!("schema: lazyhand/1\nname: {name}\nversion: 0.1.0\n"),
        )
        .unwrap();
        std::fs::write(dir.join("harness.lua"), lua).unwrap();
    }

    #[test]
    fn promote_walks_literal_draft_callees_and_skips_members() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(
            root.join("lazyhand.toml"),
            "[workspace]\nharnesses = [\"harnesses/*\"]\npromote_to = \"harnesses\"\n",
        )
        .unwrap();
        write_harness(
            &root.join("harnesses").join("kept"),
            "kept",
            "function harness.main() return {} end\n",
        );
        write_harness(
            &root.join("_drafts").join("child"),
            "child",
            "function harness.main()\n  harness.run(\"parent\", {})\n  return {}\nend\n",
        );
        write_harness(
            &root.join("_drafts").join("parent"),
            "parent",
            "function harness.main(inputs)\n  harness.run(\"child\", { task = inputs.task })\n  harness.run(\"kept\", {})\n  return {}\nend\n",
        );
        let workspace = Workspace::at(Utf8Path::from_path(root).unwrap());
        let order = promotion_set(&workspace, "parent").unwrap();
        assert_eq!(order, vec!["child".to_string(), "parent".to_string()]);
    }

    #[test]
    fn promote_refuses_a_missing_callee() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(
            root.join("lazyhand.toml"),
            "[workspace]\nharnesses = [\"harnesses/*\"]\n",
        )
        .unwrap();
        write_harness(
            &root.join("_drafts").join("parent"),
            "parent",
            "function harness.main()\n  harness.run(\"missing\", {})\n  return {}\nend\n",
        );
        let workspace = Workspace::at(Utf8Path::from_path(root).unwrap());
        let err = promotion_set(&workspace, "parent").unwrap_err();
        assert!(err.to_string().contains("missing"), "{err}");
    }
}
