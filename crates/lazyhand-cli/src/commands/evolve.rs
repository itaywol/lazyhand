mod save;
mod staging;

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use camino::Utf8Path;
use clap::Args;
use lazyhand_format::{Workspace, WorkspaceSet, is_workflow_dir};
use lazyhand_policy::{InteractionChannel, TerminalChannel};
use lazyhand_runtime::RunStatus;
use lazyhand_telemetry::EventSink;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::commands::new::{self, ProjectTemplate};
use crate::commands::run::{self, RunArgs};
use crate::commands::workflow;
use crate::runtime_setup::spawn_ctrl_c_token;

const PROMPT_TIMEOUT: Duration = Duration::from_secs(600);

#[derive(Args, Debug, Clone)]
pub(crate) struct EvolveArgs {
    /// Task to design or evolve a workflow for.
    pub(crate) task: String,

    /// Existing workflow path or catalog name to seed staging from.
    #[arg(long)]
    pub(crate) from: Option<String>,

    /// Project directory used as the execution target and `project` destination.
    #[arg(long)]
    pub(crate) dir: Option<PathBuf>,

    /// Authoring model provider alias.
    #[arg(long)]
    pub(crate) provider: Option<String>,

    /// Per-role model binding as `prompt=alias`. Repeatable.
    #[arg(long = "role", value_name = "PROMPT=ALIAS")]
    pub(crate) role: Vec<String>,
}

pub(crate) async fn execute(args: EvolveArgs) -> Result<ExitCode> {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        bail!("lazyhand evolve requires an interactive terminal");
    }
    let project = resolve_project(args.dir.as_deref())?;
    let existing = match args.from.as_deref() {
        Some(from) => Some(resolve_existing(&project, from)?),
        None => None,
    };
    let run_args = RunArgs {
        provider: args.provider,
        dir: Some(project),
        role: args.role,
        no_tui: true,
        trace: "none".into(),
        events: "none".into(),
        ..Default::default()
    };
    let channel: Arc<dyn InteractionChannel> = Arc::new(TerminalChannel::default());
    let cancel = spawn_ctrl_c_token();
    match author(run_args, args.task, existing, channel, None, cancel).await? {
        Some(path) => {
            println!("saved draft `{}`", path.display());
            println!("review the draft before promoting it");
            Ok(ExitCode::SUCCESS)
        }
        None => {
            println!("no draft saved");
            Ok(ExitCode::SUCCESS)
        }
    }
}

pub(crate) async fn author(
    mut args: RunArgs,
    task: String,
    existing: Option<PathBuf>,
    channel: Arc<dyn InteractionChannel>,
    sink: Option<Arc<dyn EventSink>>,
    cancel: CancellationToken,
) -> Result<Option<PathBuf>> {
    if cancel.is_cancelled() {
        return Ok(None);
    }
    let project = resolve_project(args.dir.as_deref())?;
    args.dir = Some(project.clone());
    args.authoring = true;
    args.no_tui = true;

    let staging = tempfile::Builder::new()
        .prefix("lazyhand-evolve-")
        .tempdir()
        .context("failed to create authoring staging directory")?;
    let created = new::create_project(
        staging.path(),
        ProjectTemplate::SelfEvolvingWorkflow,
        args.provider.as_deref(),
        false,
        true,
        false,
    )?;

    if let Some(existing) = existing.as_deref() {
        if lazyhand_format::path_is_drafts(existing) {
            bail!("choose a promoted workflow to evolve, not an unreviewed draft");
        }
        args.seed = Some(staging::seed_existing(staging.path(), existing)?);
    }

    let utf8 = Utf8Path::from_path(&created.workflow_dir).context("staging path is not UTF-8")?;
    let mut pkg = lazyhand_format::WorkflowPackage::load(utf8)?;
    pkg.manifest
        .grants
        .retain(|grant| grant.action != lazyhand_format::ActionKind::WorkflowRun);
    pkg.manifest.limits.folders.write.clear();
    pkg.manifest.approvals.rules.clear();
    let result = run::run_authoring(
        &args,
        &pkg,
        task,
        Arc::clone(&channel),
        sink,
        cancel.clone(),
    )
    .await?;
    if cancel.is_cancelled() || result.status == RunStatus::Cancelled {
        return Ok(None);
    }
    if result.status != RunStatus::Ok {
        bail!(
            "{}",
            result
                .error
                .unwrap_or_else(|| "authoring run failed".to_string())
        );
    }
    let Some(name) = draft_created_name(&result.outputs) else {
        return Ok(None);
    };
    if let Some(seed) = &args.seed
        && seed["name"].as_str() != Some(name.as_str())
    {
        bail!("the generated draft changed the selected workflow identity");
    }

    let workspace = staging_workspace(staging.path())?;
    let drafts = workflow::validate_set(&workspace, &name).await?;
    save::persist_validated(&project, &args, &drafts, channel, cancel).await
}

fn draft_created_name(outputs: &Value) -> Option<String> {
    outputs
        .get("draft_created")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(ToOwned::to_owned)
}

fn staging_workspace(root: &Path) -> Result<Workspace> {
    let utf8 = Utf8Path::from_path(root).context("staging path is not UTF-8")?;
    Ok(Workspace::at(utf8))
}

pub(super) fn resolve_project(dir: Option<&Path>) -> Result<PathBuf> {
    let cwd = std::env::current_dir()?;
    let raw = match dir {
        Some(dir) if dir.as_os_str().is_empty() => cwd,
        Some(dir) if dir.is_absolute() => dir.to_path_buf(),
        Some(dir) => cwd.join(dir),
        None => cwd,
    };
    require_real_dir(&raw, "project")?;
    raw.canonicalize()
        .with_context(|| format!("failed to resolve project `{}`", raw.display()))
}

fn resolve_existing(project: &Path, from: &str) -> Result<PathBuf> {
    let trimmed = from.trim();
    if trimmed.is_empty() {
        bail!("--from requires a workflow path or name");
    }
    let candidate = {
        let path = Path::new(trimmed);
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            project.join(path)
        }
    };
    if candidate.exists() {
        require_real_dir(&candidate, "workflow")?;
        if !is_workflow_dir(&candidate) {
            bail!(
                "`{}` is not a workflow directory (expected manifest.yaml and workflow.lua)",
                candidate.display()
            );
        }
        return candidate
            .canonicalize()
            .with_context(|| format!("failed to resolve workflow `{}`", candidate.display()));
    }
    let set = WorkspaceSet::load(project).map_err(anyhow::Error::msg)?;
    let resolved = set.resolve_workflow(trimmed).map_err(anyhow::Error::msg)?;
    require_real_dir(&resolved.dir, "workflow")?;
    Ok(resolved.dir)
}

pub(super) fn require_real_dir(path: &Path, label: &str) -> Result<()> {
    let meta = std::fs::symlink_metadata(path)
        .with_context(|| format!("{label} `{}` is not readable", path.display()))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        bail!("{label} `{}` must be a real directory", path.display());
    }
    Ok(())
}

pub(super) fn require_real_parent(path: &Path) -> Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    require_real_dir(parent, "destination parent")
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Wrapper {
        #[command(flatten)]
        args: EvolveArgs,
    }

    #[test]
    fn parses_evolve_task_and_flags() {
        let parsed = Wrapper::try_parse_from([
            "evolve",
            "triage incoming issues",
            "--from",
            "triage",
            "--dir",
            "/tmp/project",
            "--provider",
            "ollama",
            "--role",
            "evolve=ollama",
            "--role",
            "review=grok",
        ])
        .unwrap();
        assert_eq!(parsed.args.task, "triage incoming issues");
        assert_eq!(parsed.args.from.as_deref(), Some("triage"));
        assert_eq!(parsed.args.dir.as_deref(), Some(Path::new("/tmp/project")));
        assert_eq!(parsed.args.provider.as_deref(), Some("ollama"));
        assert_eq!(parsed.args.role, ["evolve=ollama", "review=grok"]);
    }

    #[test]
    fn resolve_existing_requires_a_real_workflow() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join("notes.txt"), "x").unwrap();
        let err = resolve_existing(root, "notes.txt").unwrap_err();
        assert!(err.to_string().contains("real directory"), "{err}");

        let missing = resolve_existing(root, "missing-workflow").unwrap_err();
        assert!(
            missing.to_string().contains("not found") || missing.to_string().contains("missing"),
            "{missing}"
        );
    }
}
