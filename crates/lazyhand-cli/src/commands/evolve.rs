pub(crate) mod install;
pub(crate) mod planning;

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use camino::Utf8Path;
use clap::Args;
use lazyhand_format::{
    WorkflowPackage, Workspace, WorkspaceSet, is_workflow_dir, path_is_drafts,
    validate_workflow_name,
};
use lazyhand_policy::{
    InputKind, InputSpec, InputStatus, InteractionChannel, InteractionPayload, InteractionRequest,
    InteractionResponse, TerminalChannel, await_prompt,
};
use lazyhand_runtime::{AuthoringSession, RunResult, RunStatus};
use lazyhand_telemetry::EventSink;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::commands::run::{self, RunArgs};
use crate::commands::workflow;
use crate::runtime_setup::spawn_ctrl_c_token;

const PROMPT_TIMEOUT: Duration = Duration::from_secs(600);

#[derive(Args, Debug, Clone)]
pub(crate) struct EvolveArgs {
    /// Task to design or evolve a workflow for.
    #[arg(
        required_unless_present = "continue_plan",
        conflicts_with = "continue_plan"
    )]
    pub(crate) task: Option<String>,

    /// Start a new review using a paused plan and feedback from private project history.
    #[arg(long, value_name = "RUN_ID")]
    pub(crate) continue_plan: Option<String>,

    /// Existing workflow or draft to revise (path, alias/name, or alias/_drafts/name).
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

pub(crate) enum Request {
    Task(String),
    Continue(String),
}

pub(crate) enum Outcome {
    Draft(PathBuf),
    Paused(String),
    Stopped,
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
    let request = match args.continue_plan {
        Some(id) => Request::Continue(id),
        None => Request::Task(args.task.context("missing task")?),
    };
    match author(run_args, request, existing, channel, |_| None, cancel).await? {
        Outcome::Draft(path) => {
            println!("saved draft `{}`", path.display());
            println!("review the draft before promoting it");
        }
        Outcome::Paused(id) => println!(
            "Planning paused. No draft saved. Continue with `lazyhand evolve --continue-plan {id}` using the same project and revision."
        ),
        Outcome::Stopped => println!("no draft saved"),
    }
    Ok(ExitCode::SUCCESS)
}

pub(crate) async fn author(
    mut args: RunArgs,
    request: Request,
    existing: Option<PathBuf>,
    channel: Arc<dyn InteractionChannel>,
    start_events: impl FnOnce(&WorkflowPackage) -> Option<Arc<dyn EventSink>>,
    cancel: CancellationToken,
) -> Result<Outcome> {
    if cancel.is_cancelled() {
        return Ok(Outcome::Stopped);
    }
    let project = resolve_project(args.dir.as_deref())?;
    args.dir = Some(project.clone());
    args.no_tui = true;
    let author = match install::configured_author()? {
        Some(dir) => dir,
        None if matches!(request, Request::Continue(_)) => {
            bail!("The original author must be installed to continue planning")
        }
        None => {
            let root = lazyhand_format::personal_workspace_dir()
                .context("personal workspace directory unavailable")?;
            let request = InteractionRequest::new(
                "evolve-install",
                InteractionPayload::UserInput {
                    prompt: format!(
                        "Install personal/evolve in {}? Your changes will be kept on subsequent runs.",
                        root.join("workflows/evolve").display()
                    ),
                    input: InputSpec {
                        kind: InputKind::Confirm,
                        options: Vec::new(),
                        default: None,
                        fallback_default: false,
                        secret: false,
                    },
                },
                PROMPT_TIMEOUT,
            );
            if !matches!(
                await_prompt(channel.as_ref(), request, PROMPT_TIMEOUT, Some(&cancel)).await,
                InteractionResponse::UserInput {
                    status: InputStatus::Answered,
                    value: Value::Bool(true),
                    ..
                }
            ) || cancel.is_cancelled()
            {
                return Ok(Outcome::Stopped);
            }
            install::install_default(args.provider.as_deref())?
        }
    };
    let pkg = WorkflowPackage::load(
        Utf8Path::from_path(&author).context("authoring workflow path is not UTF-8")?,
    )?;
    let revision = existing.map(|dir| revision_source(&dir)).transpose()?;
    let (task, notes) = match request {
        Request::Task(task) => (task, None),
        Request::Continue(id) => {
            anyhow::ensure!(
                pkg.manifest.outputs.contains_key("planning_paused"),
                "This installed author does not support continuing plans. Merge the updated Evolve template into `{author}` or use Retry authoring to start fresh.",
                author = author.display()
            );
            let from = revision.as_ref().map(|(_, path)| path.as_path());
            let notes = planning::load(&pkg, &project, from, &id)?;
            let task = notes["original"]
                .as_str()
                .context("missing planning task")?
                .to_owned();
            (task, Some(notes))
        }
    };
    let mut session = AuthoringSession::new(project, Arc::clone(&channel), revision);
    session.planning_notes = notes;
    let sink = start_events(&pkg);
    run::run_authoring(&args, &pkg, task, channel, sink, cancel, Arc::new(session)).await
}

fn revision_source(path: &Path) -> Result<(String, PathBuf)> {
    require_real_dir(path, "workflow")?;
    let path = path.canonicalize()?;
    let name = if path_is_drafts(&path) {
        let workspace = Workspace::discover(&path).context("draft has no workspace")?;
        workflow::draft_name(&workspace, &path)?.to_owned()
    } else {
        let utf8 = Utf8Path::from_path(&path).context("workflow path is not UTF-8")?;
        WorkflowPackage::load(utf8)?.manifest.name
    };
    validate_workflow_name(&name).map_err(anyhow::Error::msg)?;
    Ok((name, path))
}

pub(super) async fn finish(
    session: &AuthoringSession,
    result: &RunResult,
    args: &RunArgs,
) -> Result<Option<PathBuf>> {
    let Some(name) = draft_created_name(&result.outputs) else {
        if result.status != RunStatus::Ok || !session.written_drafts().is_empty() {
            bail!(
                "{}",
                result
                    .error
                    .as_deref()
                    .unwrap_or("authoring stopped without reporting a completed draft")
            );
        }
        return Ok(None);
    };
    if result.status != RunStatus::Ok {
        bail!("{}", result.error.as_deref().unwrap_or("authoring stopped"));
    }
    if session
        .revision_name()
        .is_some_and(|previous| previous != name)
    {
        bail!("the generated draft changed the selected workflow identity");
    }
    anyhow::ensure!(
        session.owns(&name),
        "the author did not write the reported draft"
    );
    let workspace = session.workspace().context("missing draft destination")?;
    let drafts = workflow::validate_set(workspace, &name, Some(session)).await?;
    let mut roles = lazyhand_providers::role_bindings(&args.role).map_err(anyhow::Error::msg)?;
    for draft in drafts {
        let pkg = WorkflowPackage::load(
            Utf8Path::from_path(&draft.draft).context("draft path is not UTF-8")?,
        )?;
        let local = roles
            .iter()
            .filter(|(prompt, _)| pkg.prompts.contains_key(*prompt))
            .map(|(prompt, alias)| (prompt.clone(), alias.clone()))
            .collect();
        lazyhand_providers::validate_draft_bindings(&pkg, workspace.root.as_std_path(), &local)
            .map_err(anyhow::Error::msg)?;
        roles.retain(|prompt, _| !local.contains_key(prompt));
    }
    if let Some(prompt) = roles.keys().next() {
        bail!("selected role {prompt} is missing from the generated workflow");
    }
    Ok(Some(workspace.draft_dir(&name)))
}

fn draft_created_name(outputs: &Value) -> Option<String> {
    outputs
        .get("draft_created")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(ToOwned::to_owned)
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
        if !is_workflow_dir(&candidate) && !path_is_drafts(&candidate) {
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
    let resolved = set
        .resolve_check_target(trimmed)
        .map_err(anyhow::Error::msg)?;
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
        assert_eq!(parsed.args.task.as_deref(), Some("triage incoming issues"));
        assert_eq!(parsed.args.from.as_deref(), Some("triage"));
        assert_eq!(parsed.args.dir.as_deref(), Some(Path::new("/tmp/project")));
        assert_eq!(parsed.args.provider.as_deref(), Some("ollama"));
        assert_eq!(parsed.args.role, ["evolve=ollama", "review=grok"]);
    }

    #[test]
    fn continue_plan_is_an_alternative_to_a_new_task() {
        let parsed = Wrapper::try_parse_from(["evolve", "--continue-plan", "run1"]).unwrap();
        assert_eq!(parsed.args.continue_plan.as_deref(), Some("run1"));
        assert!(Wrapper::try_parse_from(["evolve"]).is_err());
        assert!(Wrapper::try_parse_from(["evolve", "other", "--continue-plan", "run1"]).is_err());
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
