use std::collections::HashSet;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use camino::Utf8Path;
use clap::{Args, Subcommand, ValueEnum};
use lazyhand_format::{
    GrantDiff, NodeKind, WorkflowPackage, Workspace, build_graph, format_grant,
    is_logical_workflow_name,
};
use lazyhand_runtime::run_lua_tests;
use lazyhand_secrets::EnvSecretProvider;
use serde_json::json;

use crate::commands::check::{print_check_summary, run_check_once};
use crate::commands::resolve_workflow_dir;

#[derive(Args)]
pub(crate) struct WorkflowArgs {
    #[command(subcommand)]
    command: WorkflowCommand,
}

#[derive(Clone, Copy, Debug, Default, ValueEnum)]
enum ListFormat {
    #[default]
    Text,
    Json,
}

#[derive(Subcommand)]
enum WorkflowCommand {
    /// Validate a workflow directory, workspace member name, `_drafts/<name>`, or draft name.
    Check {
        /// Path, member name, `_drafts/<name>`, or draft name (defaults to the enclosing workflow).
        target: Option<PathBuf>,
    },
    /// List registered workflows in the workspace.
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

pub(crate) async fn execute(args: WorkflowArgs) -> Result<ExitCode> {
    match args.command {
        WorkflowCommand::Check { target } => {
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
        WorkflowCommand::List { format, workspace } => list_members(format, workspace),
        WorkflowCommand::Promote {
            name,
            yes,
            workspace,
        } => {
            let workspace = open_workspace(workspace)?;
            promote(&workspace, &name, Promotion::Cli { yes }).await?;
            Ok(ExitCode::SUCCESS)
        }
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
        return resolve_workflow_dir(None);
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
    resolve_workflow_dir(Some(raw))
}

pub(super) fn draft_name<'a>(workspace: &Workspace, dir: &'a Path) -> Result<&'a str> {
    let name = dir
        .file_name()
        .and_then(|n| n.to_str())
        .context("invalid draft path")?;
    lazyhand_format::validate_workflow_name(name).map_err(anyhow::Error::msg)?;
    let draft = workspace.draft_dir(name);
    if dir != draft
        || !workspace.drafts_dir().symlink_metadata()?.is_dir()
        || !draft.symlink_metadata()?.is_dir()
    {
        bail!("expected a draft directory directly under `_drafts/`");
    }
    Ok(name)
}

#[cfg(feature = "tui")]
pub(super) fn discard_draft(workspace: &Workspace, dir: &Path) -> Result<()> {
    let name = draft_name(workspace, dir)?;
    std::fs::remove_dir_all(workspace.draft_dir(name))
        .with_context(|| format!("failed to discard `_drafts/{name}`"))
}

#[derive(Debug)]
pub(super) struct Draft {
    pub(super) name: String,
    pub(super) draft: PathBuf,
    pub(super) dest_rel: String,
    pub(super) dest: PathBuf,
    pkg: WorkflowPackage,
}

pub(super) enum Promotion {
    Cli {
        yes: bool,
    },
    #[cfg_attr(not(feature = "tui"), allow(dead_code))]
    Confirmed,
}

pub(super) async fn promote(workspace: &Workspace, name: &str, mode: Promotion) -> Result<PathBuf> {
    let ready = promotion_set(workspace, name)?;
    let report = matches!(mode, Promotion::Cli { .. });
    for item in &ready {
        check_draft(item, report).await?;
    }
    if let Promotion::Cli { yes } = mode {
        for item in &ready {
            println!("{}", item.permissions());
        }
        confirm_set(&ready, yes)?;
    }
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
        let added = workspace
            .append_member_to_toml(&item.dest_rel)
            .map_err(anyhow::Error::msg)?;
        if report {
            if added {
                println!("added `{}` to lazyhand.toml", item.dest_rel);
            }
            println!("promoted `_drafts/{}` -> `{}`", item.name, item.dest_rel);
        }
    }
    Ok(ready.last().context("empty promotion set")?.dest.clone())
}

pub(super) fn promotion_set(workspace: &Workspace, name: &str) -> Result<Vec<Draft>> {
    lazyhand_format::validate_workflow_name(name).map_err(anyhow::Error::msg)?;
    let mut ordered = Vec::new();
    walk_drafts(workspace, name, &mut HashSet::new(), &mut ordered)?;
    if ordered.is_empty() {
        bail!("draft `_drafts/{name}` does not exist");
    }
    Ok(ordered)
}

fn walk_drafts(
    workspace: &Workspace,
    name: &str,
    seen: &mut HashSet<String>,
    ordered: &mut Vec<Draft>,
) -> Result<()> {
    if !seen.insert(name.to_string()) {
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
    draft_name(workspace, &draft)?;
    let utf8 = Utf8Path::from_path(&draft).context("draft path is not UTF-8")?;
    let pkg = WorkflowPackage::load(utf8)?;
    let graph = build_graph(&pkg)?;
    for target in graph
        .nodes
        .iter()
        .filter(|node| node.kind == NodeKind::Subworkflow)
        .filter_map(|node| node.meta.get("target").and_then(|value| value.as_str()))
        .map(str::trim)
        .filter(|target| is_logical_workflow_name(target))
    {
        walk_drafts(workspace, target, seen, ordered)?;
    }
    let (dest_rel, dest) = workspace.promote_dest(name).map_err(anyhow::Error::msg)?;
    workspace
        .pattern_matches_rel(&dest_rel)
        .map_err(anyhow::Error::msg)?;
    for path in dest
        .ancestors()
        .take_while(|path| *path != workspace.root.as_std_path())
    {
        if path.is_symlink() {
            bail!("cannot promote through symlink `{}`", path.display());
        }
    }
    if let Some(existing) = workspace
        .find_member(&pkg.manifest.name)
        .map_err(anyhow::Error::msg)?
        && existing.rel_path != dest_rel
    {
        bail!(
            "cannot promote `{name}`: workflow name `{}` is already registered at `{}`",
            pkg.manifest.name,
            existing.rel_path
        );
    }
    ordered.push(Draft {
        name: name.to_string(),
        draft,
        dest_rel,
        dest,
        pkg,
    });
    Ok(())
}

async fn check_draft(item: &Draft, report: bool) -> Result<()> {
    let name = &item.name;
    let summary = run_check_once(&item.draft);
    if report {
        print_check_summary(&item.draft, &summary, false);
    }
    if !summary.is_ok() {
        let detail = summary.load_error.or_else(|| {
            summary
                .diagnostics
                .iter()
                .find(|d| d.level == lazyhand_format::DiagnosticLevel::Error)
                .map(ToString::to_string)
        });
        bail!(
            "`lazyhand workflow check` failed for `_drafts/{name}`: {}",
            detail.as_deref().unwrap_or("invalid workflow")
        );
    }
    let suite = run_lua_tests(&item.pkg, Arc::new(EnvSecretProvider)).await?;
    if report {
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
    }
    if let Some(case) = suite.cases.iter().find(|case| !case.passed) {
        bail!(
            "`lazyhand test` failed for `_drafts/{name}`: {}: {}",
            case.name,
            case.error.as_deref().unwrap_or("failed")
        );
    }
    Ok(())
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

impl Draft {
    pub(super) fn permissions(&self) -> String {
        let previous =
            Utf8Path::from_path(&self.dest).and_then(|path| WorkflowPackage::load(path).ok());
        let name = &self.name;
        let (header, empty) = if previous.is_some() {
            (format!("permissions diff for `{name}`:"), "unchanged")
        } else {
            (format!("permissions for new workflow `{name}`:"), "none")
        };
        let grants = previous
            .as_ref()
            .map_or(&[][..], |pkg| pkg.manifest.grants.as_slice());
        let diff = GrantDiff::between(grants, &self.pkg.manifest.grants);
        let mut lines = vec![header];
        if diff.added.is_empty() && diff.removed.is_empty() {
            lines.push(format!("  ({empty})"));
        }
        for grant in &diff.removed {
            lines.push(format!("  - {}", format_grant(grant)));
        }
        for grant in &diff.added {
            lines.push(format!("  + {}", format_grant(grant)));
        }
        lines.join("\n")
    }
}

fn confirm_set(ready: &[Draft], yes: bool) -> Result<()> {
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

    fn write_workflow(dir: &std::path::Path, name: &str, lua: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(
            dir.join("manifest.yaml"),
            format!("schema: lazyhand/1\nname: {name}\nversion: 0.1.0\n"),
        )
        .unwrap();
        std::fs::write(dir.join("workflow.lua"), lua).unwrap();
    }

    #[test]
    fn promote_walks_literal_draft_callees_and_skips_members() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(
            root.join("lazyhand.toml"),
            "[workspace]\nworkflows = [\"workflows/*\"]\npromote_to = \"workflows\"\n",
        )
        .unwrap();
        write_workflow(
            &root.join("workflows").join("kept"),
            "kept",
            "function workflow.main() return {} end\n",
        );
        write_workflow(
            &root.join("_drafts").join("child"),
            "child",
            "function workflow.main()\n  workflow.run(\"parent\", {})\n  return {}\nend\n",
        );
        write_workflow(
            &root.join("_drafts").join("parent"),
            "parent",
            "function workflow.main(inputs)\n  workflow.run(\"child\", { task = inputs.task })\n  workflow.run(\"kept\", {})\n  return {}\nend\n",
        );
        let workspace = Workspace::at(Utf8Path::from_path(root).unwrap());
        let order = promotion_set(&workspace, "parent").unwrap();
        assert_eq!(
            order.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(),
            ["child", "parent"]
        );
    }

    #[test]
    fn promote_refuses_a_missing_callee() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(
            root.join("lazyhand.toml"),
            "[workspace]\nworkflows = [\"workflows/*\"]\n",
        )
        .unwrap();
        write_workflow(
            &root.join("_drafts").join("parent"),
            "parent",
            "function workflow.main()\n  workflow.run(\"missing\", {})\n  return {}\nend\n",
        );
        let workspace = Workspace::at(Utf8Path::from_path(root).unwrap());
        let err = promotion_set(&workspace, "parent").unwrap_err();
        assert!(err.to_string().contains("missing"), "{err}");
    }
}
