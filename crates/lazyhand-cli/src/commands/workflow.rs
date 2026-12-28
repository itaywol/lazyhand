mod promote;

use std::collections::HashSet;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use camino::Utf8Path;
use clap::{Args, Subcommand, ValueEnum};
use lazyhand_format::{
    EffectiveConfig, GrantDiff, NodeKind, WorkflowPackage, Workspace, WorkspaceSet, build_graph,
    format_grant, is_logical_workflow_name,
};
use lazyhand_runtime::run_lua_tests;
use lazyhand_secrets::MapSecretProvider;
use serde_json::json;

use crate::commands::check::{print_check_summary, run_check_once};
use crate::commands::drafts;
use crate::commands::resolve_check_target;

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
        /// Workspace root or catalog alias. Defaults to walking up from the current directory to `lazyhand.toml`.
        #[arg(long)]
        workspace: Option<String>,
        /// List workflows from every available catalog workspace.
        #[arg(long)]
        all: bool,
    },
    /// Print the unified file diff and permissions diff for a draft.
    Diff {
        /// Draft name, or `alias/name` / `alias/_drafts/name`.
        name: String,
        /// Workspace root or catalog alias. Defaults to walking up from the current directory to `lazyhand.toml`.
        #[arg(long)]
        workspace: Option<String>,
    },
    /// Check, test, show the file and permissions diff, and promote a draft into the workspace.
    Promote {
        /// Draft name, or `alias/name` / `alias/_drafts/name`.
        name: String,
        /// Skip the confirmation prompt.
        #[arg(long)]
        yes: bool,
        /// Skip the file and permissions review.
        #[arg(long)]
        no_diff: bool,
        /// Workspace root or catalog alias. Defaults to walking up from the current directory to `lazyhand.toml`.
        #[arg(long)]
        workspace: Option<String>,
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
        WorkflowCommand::List {
            format,
            workspace,
            all,
        } => list_members(format, workspace, all),
        WorkflowCommand::Diff { name, workspace } => {
            let (workspace, name) = resolve_draft_target(&name, workspace.as_deref())?;
            print!("{}", drafts::review_named(&workspace, &name)?.text);
            Ok(ExitCode::SUCCESS)
        }
        WorkflowCommand::Promote {
            name,
            yes,
            no_diff,
            workspace,
        } => {
            let (workspace, name) = resolve_draft_target(&name, workspace.as_deref())?;
            promote(&workspace, &name, Promotion::Cli { yes, no_diff }).await?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn list_members(format: ListFormat, explicit: Option<String>, all: bool) -> Result<ExitCode> {
    if all {
        return list_all(format);
    }
    let workspace = open_workspace(explicit.as_deref())?;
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

fn list_all(format: ListFormat) -> Result<ExitCode> {
    let cwd = std::env::current_dir()?;
    let set = WorkspaceSet::load(&cwd).map_err(anyhow::Error::msg)?;
    let mut rows = Vec::new();
    for entry in &set.entries {
        if !entry.available {
            continue;
        }
        for member in entry.members().map_err(anyhow::Error::msg)? {
            rows.push((entry.alias.clone(), member.name, member.rel_path));
        }
    }
    match format {
        ListFormat::Text => {
            let alias_width = rows.iter().map(|row| row.0.len()).max().unwrap_or(0);
            let name_width = rows.iter().map(|row| row.1.len()).max().unwrap_or(0);
            for (alias, name, path) in &rows {
                println!(
                    "{:<alias_width$}  {:<name_width$}  {path}",
                    alias,
                    name,
                    alias_width = alias_width,
                    name_width = name_width
                );
            }
        }
        ListFormat::Json => {
            let entries: Vec<_> = rows
                .iter()
                .map(|(alias, name, path)| json!({ "alias": alias, "name": name, "path": path }))
                .collect();
            println!("{}", serde_json::to_string_pretty(&entries)?);
        }
    }
    Ok(ExitCode::SUCCESS)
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
    workspace.inspect_draft(name).map_err(anyhow::Error::msg)?;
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
        no_diff: bool,
    },
    #[cfg_attr(not(feature = "tui"), allow(dead_code))]
    Confirmed,
}

pub(super) async fn validate_set(workspace: &Workspace, name: &str) -> Result<Vec<Draft>> {
    let ready = promotion_set(workspace, name)?;
    for item in &ready {
        check_draft(item, &item.draft, false).await?;
    }
    Ok(ready)
}

pub(super) async fn promote(workspace: &Workspace, name: &str, mode: Promotion) -> Result<PathBuf> {
    let report = matches!(mode, Promotion::Cli { .. });
    let ready = promotion_set(workspace, name)?;
    let txn_dir = tempfile::Builder::new()
        .prefix(".lazyhand-promote-")
        .tempdir_in(workspace.root.as_std_path())
        .context("failed to create promotion transaction directory")?;
    let checked_root = txn_dir
        .path()
        .join("checked")
        .join(lazyhand_format::DRAFTS_DIR);
    let mut checked_dirs = Vec::with_capacity(ready.len());
    for item in &ready {
        let snap = checked_root.join(&item.name);
        promote::copy_draft_snapshot(&item.draft, &snap)?;
        checked_dirs.push(snap);
    }
    let reviewed = drafts::review_snapshot(&ready, &checked_dirs)?;
    if drafts::review_named(workspace, name)? != reviewed {
        bail!("draft changed during staging; review again before promoting");
    }
    for (item, checked_dir) in ready.iter().zip(&checked_dirs) {
        check_draft(item, checked_dir, report).await?;
    }
    if drafts::review_snapshot(&ready, &checked_dirs)? != reviewed {
        bail!("draft snapshot changed during validation; review again before promoting");
    }
    if let Promotion::Cli { yes, no_diff } = mode {
        if !no_diff {
            print!("{}", reviewed.text);
        }
        confirm_set(&ready, yes)?;
    }
    if drafts::review_named(workspace, name)? != reviewed {
        bail!("draft changed after review; review again before promoting");
    }
    let staged_root = txn_dir.path().join("staged");
    let mut staged_dirs = Vec::with_capacity(ready.len());
    for (idx, (item, checked_dir)) in ready.iter().zip(&checked_dirs).enumerate() {
        let staged = staged_root.join(idx.to_string());
        promote::stage_replacement(workspace, item, checked_dir, &staged)?;
        staged_dirs.push(staged);
    }
    let rels: Vec<&str> = ready.iter().map(|item| item.dest_rel.as_str()).collect();
    let toml_plan = workspace
        .plan_append_members_to_toml(&rels)
        .map_err(anyhow::Error::msg)?;
    promote::commit_promotion_txn(workspace, txn_dir, &ready, &staged_dirs, toml_plan, report)?;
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
    let draft_meta = draft.symlink_metadata();
    if draft_meta
        .as_ref()
        .map(|meta| !meta.is_dir())
        .unwrap_or(true)
    {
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
    promote::validate_dest_path(workspace, &dest)?;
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

async fn check_draft(item: &Draft, checked_dir: &Path, report: bool) -> Result<()> {
    let name = &item.name;
    let summary = run_check_once(checked_dir);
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
    let utf8 = Utf8Path::from_path(checked_dir).context("draft path is not UTF-8")?;
    let pkg = WorkflowPackage::load(utf8)?;
    let suite = run_lua_tests(&pkg, Arc::new(MapSecretProvider::new())).await?;
    if suite.cases.is_empty() {
        bail!("draft `_drafts/{name}` registered 0 tests");
    }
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

fn resolve_draft_target(spec: &str, workspace_flag: Option<&str>) -> Result<(Workspace, String)> {
    let cwd = std::env::current_dir()?;
    let set = WorkspaceSet::load(&cwd).map_err(anyhow::Error::msg)?;
    let trimmed = spec.trim();
    if let Some((alias, name)) = split_qualified_draft(trimmed) {
        let workspace = open_workspace_from_set(&set, alias)?;
        if let Some(flag) = workspace_flag {
            let flagged = open_workspace_from_set(&set, flag)?;
            if flagged.root != workspace.root {
                bail!("`--workspace {flag}` does not match draft target `{trimmed}`");
            }
        }
        return Ok((workspace, name.to_string()));
    }
    lazyhand_format::validate_workflow_name(trimmed).map_err(anyhow::Error::msg)?;
    let workspace = if let Some(flag) = workspace_flag {
        open_workspace_from_set(&set, flag)?
    } else {
        open_workspace(None)?
    };
    Ok((workspace, trimmed.to_string()))
}

fn split_qualified_draft(spec: &str) -> Option<(&str, &str)> {
    let parts: Vec<&str> = spec.split('/').collect();
    match parts.as_slice() {
        [alias, drafts, name]
            if *drafts == lazyhand_format::DRAFTS_DIR
                && lazyhand_format::validate_workspace_alias(alias).is_ok()
                && lazyhand_format::validate_workflow_name(name).is_ok() =>
        {
            Some((*alias, *name))
        }
        [alias, name]
            if lazyhand_format::validate_workspace_alias(alias).is_ok()
                && lazyhand_format::validate_workflow_name(name).is_ok() =>
        {
            Some((*alias, *name))
        }
        _ => None,
    }
}

fn open_workspace(explicit: Option<&str>) -> Result<Workspace> {
    if let Some(spec) = explicit {
        let cwd = std::env::current_dir()?;
        let set = WorkspaceSet::load(&cwd).map_err(anyhow::Error::msg)?;
        return open_workspace_from_set(&set, spec);
    }
    let cwd = std::env::current_dir()?;
    Workspace::discover(&cwd)
        .context("no workspace found (walk up from the current directory to lazyhand.toml)")
}

fn open_workspace_from_set(set: &WorkspaceSet, spec: &str) -> Result<Workspace> {
    if set.entry(spec).is_some() {
        return set.resolve_workspace(spec).map_err(anyhow::Error::msg);
    }
    let path = PathBuf::from(spec);
    let utf8 = Utf8Path::from_path(&path).context("workspace path is not UTF-8")?;
    if utf8.join("lazyhand.toml").is_file() {
        return Ok(Workspace::at(utf8));
    }
    bail!("`{spec}` is not a workspace alias or a directory with lazyhand.toml")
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

    pub(super) fn effective_diff(&self) -> String {
        let previous =
            Utf8Path::from_path(&self.dest).and_then(|path| WorkflowPackage::load(path).ok());
        let next = EffectiveConfig::from_manifest(&self.pkg.manifest);
        let name = &self.name;
        let mut lines = if previous.is_some() {
            vec![format!("effective diff for `{name}`:")]
        } else {
            vec![format!("effective config for new workflow `{name}`:")]
        };
        let prev = previous
            .as_ref()
            .map(|pkg| EffectiveConfig::from_manifest(&pkg.manifest));
        push_effective_change(
            &mut lines,
            "strict",
            prev.as_ref().map(|cfg| cfg.strict.to_string()),
            next.strict.to_string(),
        );
        push_effective_change(
            &mut lines,
            "limits.timeout",
            prev.as_ref().map(|cfg| cfg.limits.timeout.to_string()),
            next.limits.timeout.to_string(),
        );
        push_effective_change(
            &mut lines,
            "providers.default",
            prev.as_ref().map(|cfg| {
                cfg.providers
                    .default
                    .clone()
                    .unwrap_or_else(|| "(none)".into())
            }),
            next.providers
                .default
                .clone()
                .unwrap_or_else(|| "(none)".into()),
        );
        push_effective_change(
            &mut lines,
            "providers.allow",
            prev.as_ref().map(|cfg| join_or_none(&cfg.providers.allow)),
            join_or_none(&next.providers.allow),
        );
        push_effective_change(
            &mut lines,
            "limits.hosts",
            prev.as_ref().map(|cfg| join_or_none(&cfg.limits.hosts)),
            join_or_none(&next.limits.hosts),
        );
        for (name, current, old) in [
            (
                "limits.folders",
                json!(next.limits.folders),
                prev.as_ref().map(|cfg| json!(cfg.limits.folders)),
            ),
            (
                "approvals",
                json!(next.approvals),
                prev.as_ref().map(|cfg| json!(cfg.approvals)),
            ),
            (
                "mcp",
                json!(next.mcp),
                prev.as_ref().map(|cfg| json!(cfg.mcp)),
            ),
        ] {
            push_effective_change(
                &mut lines,
                name,
                old.map(|v| v.to_string()),
                current.to_string(),
            );
        }
        if lines.len() == 1 {
            lines.push("  (unchanged)".into());
        }
        lines.join("\n")
    }
}

fn join_or_none(values: &[String]) -> String {
    if values.is_empty() {
        "(none)".into()
    } else {
        values.join(",")
    }
}

fn push_effective_change(
    lines: &mut Vec<String>,
    field: &str,
    previous: Option<String>,
    next: String,
) {
    match previous {
        Some(previous) if previous == next => {}
        Some(previous) => lines.push(format!("  {field}: {previous} -> {next}")),
        None => lines.push(format!("  {field}: {next}")),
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

    fn write_passing_test(dir: &std::path::Path, name: &str) {
        std::fs::create_dir_all(dir.join("tests")).unwrap();
        std::fs::write(
            dir.join("tests").join(format!("{name}.test.lua")),
            "require('lazyhand.test').test('pass', function() end)\n",
        )
        .unwrap();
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

    #[tokio::test]
    async fn validate_set_rejects_drafts_with_zero_tests() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(
            root.join("lazyhand.toml"),
            "[workspace]\nworkflows = [\"workflows/*\"]\n",
        )
        .unwrap();
        write_workflow(
            &root.join("_drafts").join("demo"),
            "demo",
            "function workflow.main() return {} end\n",
        );
        let workspace = Workspace::at(Utf8Path::from_path(root).unwrap());
        let err = validate_set(&workspace, "demo").await.unwrap_err();
        assert!(
            err.to_string().contains("0 tests") || err.to_string().contains("no `tests"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn failed_replacement_restores_live_workflow_and_preserves_stale_backup() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(
            root.join("lazyhand.toml"),
            "[workspace]\nworkflows = [\"workflows/*\"]\npromote_to = \"workflows\"\n",
        )
        .unwrap();
        let live = root.join("workflows").join("demo");
        write_workflow(
            &live,
            "demo",
            "function workflow.main() return { v = 1 } end\n",
        );
        let stale_backup = root.join("workflows").join(".demo.promote-backup");
        std::fs::create_dir_all(&stale_backup).unwrap();
        std::fs::write(stale_backup.join("keep.txt"), "do not delete\n").unwrap();

        let draft = root.join("_drafts").join("demo");
        write_workflow(
            &draft,
            "demo",
            "function workflow.main() return { v = 2 } end\n",
        );
        write_passing_test(&draft, "demo");
        let workspace = Workspace::at(Utf8Path::from_path(root).unwrap());
        let ready = promotion_set(&workspace, "demo").unwrap();
        let txn_dir = tempfile::Builder::new()
            .prefix(".lazyhand-promote-")
            .tempdir_in(root)
            .unwrap();
        let missing_staged = vec![txn_dir.path().join("staged/missing")];
        let err = promote::commit_promotion_txn(
            &workspace,
            txn_dir,
            &ready,
            &missing_staged,
            None,
            false,
        )
        .unwrap_err();
        assert!(err.to_string().contains("rolled back"), "{err}");
        assert!(live.join("workflow.lua").is_file());
        let lua = std::fs::read_to_string(live.join("workflow.lua")).unwrap();
        assert!(lua.contains("v = 1"), "{lua}");
        assert!(draft.join("workflow.lua").is_file());
        assert_eq!(
            std::fs::read_to_string(stale_backup.join("keep.txt")).unwrap(),
            "do not delete\n"
        );
    }

    #[test]
    fn multi_workflow_promotion_rolls_back_all_replacements_and_config() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let original_toml = "[workspace]\nworkflows = []\npromote_to = \"live\"\n";
        std::fs::write(root.join("lazyhand.toml"), original_toml).unwrap();

        let live_child = root.join("live").join("child");
        write_workflow(
            &live_child,
            "child",
            "function workflow.main() return { v = 1 } end\n",
        );
        let draft_child = root.join("_drafts").join("child");
        write_workflow(
            &draft_child,
            "child",
            "function workflow.main() return { v = 2 } end\n",
        );
        write_passing_test(&draft_child, "child");

        let draft_parent = root.join("_drafts").join("parent");
        write_workflow(
            &draft_parent,
            "parent",
            "function workflow.main()\n  workflow.run(\"child\", {})\n  return { v = 2 }\nend\n",
        );
        write_passing_test(&draft_parent, "parent");

        let workspace = Workspace::at(Utf8Path::from_path(root).unwrap());
        let ready = promotion_set(&workspace, "parent").unwrap();
        assert_eq!(ready.len(), 2);

        let txn_dir = tempfile::Builder::new()
            .prefix(".lazyhand-promote-")
            .tempdir_in(root)
            .unwrap();
        let staged_child = txn_dir.path().join("staged/0");
        promote::stage_replacement(&workspace, &ready[0], &ready[0].draft, &staged_child).unwrap();
        let missing_parent = txn_dir.path().join("staged/missing");
        let rels: Vec<&str> = ready.iter().map(|item| item.dest_rel.as_str()).collect();
        let toml_plan = workspace.plan_append_members_to_toml(&rels).unwrap();

        let err = promote::commit_promotion_txn(
            &workspace,
            txn_dir,
            &ready,
            &[staged_child, missing_parent],
            toml_plan,
            false,
        )
        .unwrap_err();
        assert!(err.to_string().contains("rolled back"), "{err}");
        assert!(
            std::fs::read_to_string(live_child.join("workflow.lua"))
                .unwrap()
                .contains("v = 1")
        );
        assert!(draft_child.join("workflow.lua").is_file());
        assert!(draft_parent.join("workflow.lua").is_file());
        assert!(!root.join("live").join("parent").exists());
        assert_eq!(
            std::fs::read_to_string(root.join("lazyhand.toml")).unwrap(),
            original_toml
        );
    }

    #[tokio::test]
    async fn promote_refuses_non_workflow_destination() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(
            root.join("lazyhand.toml"),
            "[workspace]\nworkflows = [\"*\"]\npromote_to = \".\"\n",
        )
        .unwrap();
        let docs = root.join("docs");
        std::fs::create_dir_all(&docs).unwrap();
        std::fs::write(docs.join("README.md"), "user docs\n").unwrap();

        let draft = root.join("_drafts").join("docs");
        write_workflow(&draft, "docs", "function workflow.main() return {} end\n");
        write_passing_test(&draft, "docs");

        let workspace = Workspace::at(Utf8Path::from_path(root).unwrap());
        let err = promote(&workspace, "docs", Promotion::Confirmed)
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("not a workflow directory"),
            "{err}"
        );
        assert_eq!(
            std::fs::read_to_string(docs.join("README.md")).unwrap(),
            "user docs\n"
        );
        assert!(draft.join("workflow.lua").is_file());
    }

    #[tokio::test]
    async fn promote_preserves_overlays_and_extra_live_files() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(
            root.join("lazyhand.toml"),
            "[workspace]\nworkflows = [\"workflows/*\"]\npromote_to = \"workflows\"\n",
        )
        .unwrap();
        let live = root.join("workflows").join("demo");
        write_workflow(
            &live,
            "demo",
            "function workflow.main() return { v = 1 } end\n",
        );
        std::fs::create_dir_all(live.join("prompts")).unwrap();
        std::fs::write(
            live.join("prompts/old.md"),
            "---\nname: old\nquestions:\n  ok: noul\n---\nold prompt\n",
        )
        .unwrap();
        std::fs::create_dir_all(live.join("tests")).unwrap();
        std::fs::write(
            live.join("tests/old.test.lua"),
            "require('lazyhand.test').test('old', function() end)\n",
        )
        .unwrap();
        let overlay = "v: 1\ncreated_at: \"2026-12-12T19:00:00Z\"\nreason: local\ngrants: []\n";
        std::fs::create_dir_all(live.join("overrides")).unwrap();
        std::fs::write(live.join("overrides/01-local.yaml"), overlay).unwrap();
        std::fs::create_dir_all(live.join("work")).unwrap();
        std::fs::write(live.join("work/out.txt"), "artifact\n").unwrap();
        std::fs::write(live.join("notes.txt"), "user note\n").unwrap();

        let draft = root.join("_drafts").join("demo");
        write_workflow(
            &draft,
            "demo",
            "function workflow.main() return { v = 2 } end\n",
        );
        std::fs::create_dir_all(draft.join("prompts")).unwrap();
        std::fs::write(
            draft.join("prompts/new.md"),
            "---\nname: new\nquestions:\n  ok: noul\n---\nnew prompt\n",
        )
        .unwrap();
        write_passing_test(&draft, "new");

        let workspace = Workspace::at(Utf8Path::from_path(root).unwrap());
        promote(&workspace, "demo", Promotion::Confirmed)
            .await
            .unwrap();

        assert!(
            std::fs::read_to_string(live.join("workflow.lua"))
                .unwrap()
                .contains("v = 2")
        );
        assert!(!live.join("prompts/old.md").exists());
        assert!(live.join("prompts/new.md").is_file());
        assert!(!live.join("tests/old.test.lua").exists());
        assert!(live.join("tests/new.test.lua").is_file());
        assert_eq!(
            std::fs::read_to_string(live.join("overrides/01-local.yaml")).unwrap(),
            overlay
        );
        assert_eq!(
            std::fs::read_to_string(live.join("work/out.txt")).unwrap(),
            "artifact\n"
        );
        assert_eq!(
            std::fs::read_to_string(live.join("notes.txt")).unwrap(),
            "user note\n"
        );
        assert!(!draft.exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn promote_rejects_symlink_destinations_and_ancestors() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(
            root.join("lazyhand.toml"),
            "[workspace]\nworkflows = [\"workflows/*\"]\npromote_to = \"workflows\"\n",
        )
        .unwrap();
        symlink(outside.path(), root.join("workflows")).unwrap();

        let draft = root.join("_drafts").join("demo");
        write_workflow(&draft, "demo", "function workflow.main() return {} end\n");
        write_passing_test(&draft, "demo");

        let workspace = Workspace::at(Utf8Path::from_path(root).unwrap());
        let err = promote(&workspace, "demo", Promotion::Confirmed)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("symlink"), "{err}");
        assert!(draft.join("workflow.lua").is_file());
    }

    #[test]
    fn qualified_draft_targets_split_alias_and_name() {
        assert_eq!(split_qualified_draft("team/wip"), Some(("team", "wip")));
        assert_eq!(
            split_qualified_draft("team/_drafts/wip"),
            Some(("team", "wip"))
        );
        assert_eq!(split_qualified_draft("wip"), None);
    }
}
