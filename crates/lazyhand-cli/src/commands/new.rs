use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use clap::{Args, ValueEnum};
use lazyhand_format::{DRAFTS_DIR, RUNS_DIR, WORKFLOWS_DIR, validate_workflow_name};
use lazyhand_providers::{ProviderKind, UserConfig};

use crate::commands::check::{self, CheckArgs};
use crate::commands::init_lsp;
use crate::commands::presets::{builtin_kind_for_alias, kind_name, preset_for_alias, valid_alias};
use crate::commands::test::{self, TestArgs};

const SELF_EVOLVING_WORKFLOW_FILES: &[(&str, &str)] = &[
    (
        "lazyhand.toml",
        include_str!("../../templates/self-evolving-workflow/lazyhand.toml"),
    ),
    (
        ".gitignore",
        include_str!("../../templates/self-evolving-workflow/.gitignore"),
    ),
    (
        "README.md",
        include_str!("../../templates/self-evolving-workflow/README.md"),
    ),
    (
        "workflows/root/manifest.yaml",
        include_str!("../../templates/self-evolving-workflow/workflows/root/manifest.yaml"),
    ),
    (
        "workflows/root/workflow.lua",
        include_str!("../../templates/self-evolving-workflow/workflows/root/workflow.lua"),
    ),
    (
        "workflows/root/prompts/route.md",
        include_str!("../../templates/self-evolving-workflow/workflows/root/prompts/route.md"),
    ),
    (
        "workflows/root/prompts/explore.md",
        include_str!("../../templates/self-evolving-workflow/workflows/root/prompts/explore.md"),
    ),
    (
        "workflows/root/prompts/criteria.md",
        include_str!("../../templates/self-evolving-workflow/workflows/root/prompts/criteria.md"),
    ),
    (
        "workflows/root/prompts/evolve.md",
        include_str!("../../templates/self-evolving-workflow/workflows/root/prompts/evolve.md"),
    ),
    (
        "workflows/root/prompts/acceptance.md",
        include_str!("../../templates/self-evolving-workflow/workflows/root/prompts/acceptance.md"),
    ),
    (
        "workflows/root/tests/root.test.lua",
        include_str!("../../templates/self-evolving-workflow/workflows/root/tests/root.test.lua"),
    ),
];

const BARE_FILES: &[(&str, &str)] = &[
    (
        "lazyhand.toml",
        include_str!("../../templates/bare/lazyhand.toml"),
    ),
    (
        ".gitignore",
        include_str!("../../templates/bare/.gitignore"),
    ),
    (
        "workflows/root/manifest.yaml",
        include_str!("../../templates/bare/workflows/root/manifest.yaml"),
    ),
    (
        "workflows/root/workflow.lua",
        include_str!("../../templates/bare/workflows/root/workflow.lua"),
    ),
    (
        "workflows/root/tests/root.test.lua",
        include_str!("../../templates/bare/workflows/root/tests/root.test.lua"),
    ),
];

const DAEMON_FILES: &[(&str, &str)] = &[
    (
        "lazyhand.toml",
        include_str!("../../templates/daemon/lazyhand.toml"),
    ),
    (
        ".gitignore",
        include_str!("../../templates/daemon/.gitignore"),
    ),
    (
        "README.md",
        include_str!("../../templates/daemon/README.md"),
    ),
    (
        "workflows/root/manifest.yaml",
        include_str!("../../templates/daemon/workflows/root/manifest.yaml"),
    ),
    (
        "workflows/root/workflow.lua",
        include_str!("../../templates/daemon/workflows/root/workflow.lua"),
    ),
    (
        "workflows/root/tests/root.test.lua",
        include_str!("../../templates/daemon/workflows/root/tests/root.test.lua"),
    ),
];

const AGENT_FILES: &[(&str, &str)] = &[
    (
        "lazyhand.toml",
        include_str!("../../templates/agent/lazyhand.toml"),
    ),
    (
        ".gitignore",
        include_str!("../../templates/agent/.gitignore"),
    ),
    ("README.md", include_str!("../../templates/agent/README.md")),
    (
        "workflows/root/manifest.yaml",
        include_str!("../../templates/agent/workflows/root/manifest.yaml"),
    ),
    (
        "workflows/root/workflow.lua",
        include_str!("../../templates/agent/workflows/root/workflow.lua"),
    ),
    (
        "workflows/root/prompts/task.md",
        include_str!("../../templates/agent/workflows/root/prompts/task.md"),
    ),
    (
        "workflows/root/tests/root.test.lua",
        include_str!("../../templates/agent/workflows/root/tests/root.test.lua"),
    ),
];

const JUDGE_FILES: &[(&str, &str)] = &[
    (
        "lazyhand.toml",
        include_str!("../../templates/judge/lazyhand.toml"),
    ),
    (
        ".gitignore",
        include_str!("../../templates/judge/.gitignore"),
    ),
    ("README.md", include_str!("../../templates/judge/README.md")),
    (
        "workflows/root/manifest.yaml",
        include_str!("../../templates/judge/workflows/root/manifest.yaml"),
    ),
    (
        "workflows/root/workflow.lua",
        include_str!("../../templates/judge/workflows/root/workflow.lua"),
    ),
    (
        "workflows/root/prompts/judge.md",
        include_str!("../../templates/judge/workflows/root/prompts/judge.md"),
    ),
    (
        "workflows/root/tests/root.test.lua",
        include_str!("../../templates/judge/workflows/root/tests/root.test.lua"),
    ),
];

const ROUTER_FILES: &[(&str, &str)] = &[
    (
        "lazyhand.toml",
        include_str!("../../templates/router/lazyhand.toml"),
    ),
    (
        ".gitignore",
        include_str!("../../templates/router/.gitignore"),
    ),
    (
        "README.md",
        include_str!("../../templates/router/README.md"),
    ),
    (
        "workflows/root/manifest.yaml",
        include_str!("../../templates/router/workflows/root/manifest.yaml"),
    ),
    (
        "workflows/root/workflow.lua",
        include_str!("../../templates/router/workflows/root/workflow.lua"),
    ),
    (
        "workflows/root/prompts/extract.md",
        include_str!("../../templates/router/workflows/root/prompts/extract.md"),
    ),
    (
        "workflows/root/prompts/route.md",
        include_str!("../../templates/router/workflows/root/prompts/route.md"),
    ),
    (
        "workflows/root/prompts/summarize.md",
        include_str!("../../templates/router/workflows/root/prompts/summarize.md"),
    ),
    (
        "workflows/root/tests/root.test.lua",
        include_str!("../../templates/router/workflows/root/tests/root.test.lua"),
    ),
];

const PIPELINE_FILES: &[(&str, &str)] = &[
    (
        "lazyhand.toml",
        include_str!("../../templates/pipeline/lazyhand.toml"),
    ),
    (
        ".gitignore",
        include_str!("../../templates/pipeline/.gitignore"),
    ),
    (
        "README.md",
        include_str!("../../templates/pipeline/README.md"),
    ),
    (
        "workflows/root/manifest.yaml",
        include_str!("../../templates/pipeline/workflows/root/manifest.yaml"),
    ),
    (
        "workflows/root/workflow.lua",
        include_str!("../../templates/pipeline/workflows/root/workflow.lua"),
    ),
    (
        "workflows/root/prompts/extract.md",
        include_str!("../../templates/pipeline/workflows/root/prompts/extract.md"),
    ),
    (
        "workflows/root/tests/root.test.lua",
        include_str!("../../templates/pipeline/workflows/root/tests/root.test.lua"),
    ),
];

const APPROVAL_GATE_FILES: &[(&str, &str)] = &[
    (
        "lazyhand.toml",
        include_str!("../../templates/approval-gate/lazyhand.toml"),
    ),
    (
        ".gitignore",
        include_str!("../../templates/approval-gate/.gitignore"),
    ),
    (
        "README.md",
        include_str!("../../templates/approval-gate/README.md"),
    ),
    (
        "workflows/root/manifest.yaml",
        include_str!("../../templates/approval-gate/workflows/root/manifest.yaml"),
    ),
    (
        "workflows/root/workflow.lua",
        include_str!("../../templates/approval-gate/workflows/root/workflow.lua"),
    ),
    (
        "workflows/root/prompts/draft.md",
        include_str!("../../templates/approval-gate/workflows/root/prompts/draft.md"),
    ),
    (
        "workflows/root/tests/root.test.lua",
        include_str!("../../templates/approval-gate/workflows/root/tests/root.test.lua"),
    ),
];

const MAP_REDUCE_FILES: &[(&str, &str)] = &[
    (
        "lazyhand.toml",
        include_str!("../../templates/map-reduce/lazyhand.toml"),
    ),
    (
        ".gitignore",
        include_str!("../../templates/map-reduce/.gitignore"),
    ),
    (
        "README.md",
        include_str!("../../templates/map-reduce/README.md"),
    ),
    (
        "workflows/root/manifest.yaml",
        include_str!("../../templates/map-reduce/workflows/root/manifest.yaml"),
    ),
    (
        "workflows/root/workflow.lua",
        include_str!("../../templates/map-reduce/workflows/root/workflow.lua"),
    ),
    (
        "workflows/root/data/alpha.txt",
        include_str!("../../templates/map-reduce/workflows/root/data/alpha.txt"),
    ),
    (
        "workflows/root/data/beta.txt",
        include_str!("../../templates/map-reduce/workflows/root/data/beta.txt"),
    ),
    (
        "workflows/root/prompts/summarize.md",
        include_str!("../../templates/map-reduce/workflows/root/prompts/summarize.md"),
    ),
    (
        "workflows/root/prompts/synthesize.md",
        include_str!("../../templates/map-reduce/workflows/root/prompts/synthesize.md"),
    ),
    (
        "workflows/root/tests/root.test.lua",
        include_str!("../../templates/map-reduce/workflows/root/tests/root.test.lua"),
    ),
];

const DIFF_WATCH_FILES: &[(&str, &str)] = &[
    (
        "lazyhand.toml",
        include_str!("../../templates/diff-watch/lazyhand.toml"),
    ),
    (
        ".gitignore",
        include_str!("../../templates/diff-watch/.gitignore"),
    ),
    (
        "README.md",
        include_str!("../../templates/diff-watch/README.md"),
    ),
    (
        "workflows/root/manifest.yaml",
        include_str!("../../templates/diff-watch/workflows/root/manifest.yaml"),
    ),
    (
        "workflows/root/workflow.lua",
        include_str!("../../templates/diff-watch/workflows/root/workflow.lua"),
    ),
    (
        "workflows/root/prompts/summarize.md",
        include_str!("../../templates/diff-watch/workflows/root/prompts/summarize.md"),
    ),
    (
        "workflows/root/snapshot.txt",
        include_str!("../../templates/diff-watch/workflows/root/snapshot.txt"),
    ),
    (
        "workflows/root/state.txt",
        include_str!("../../templates/diff-watch/workflows/root/state.txt"),
    ),
    (
        "workflows/root/tests/root.test.lua",
        include_str!("../../templates/diff-watch/workflows/root/tests/root.test.lua"),
    ),
];

const CRITIC_LOOP_FILES: &[(&str, &str)] = &[
    (
        "lazyhand.toml",
        include_str!("../../templates/critic-loop/lazyhand.toml"),
    ),
    (
        ".gitignore",
        include_str!("../../templates/critic-loop/.gitignore"),
    ),
    (
        "README.md",
        include_str!("../../templates/critic-loop/README.md"),
    ),
    (
        "workflows/root/manifest.yaml",
        include_str!("../../templates/critic-loop/workflows/root/manifest.yaml"),
    ),
    (
        "workflows/root/workflow.lua",
        include_str!("../../templates/critic-loop/workflows/root/workflow.lua"),
    ),
    (
        "workflows/root/prompts/critique.md",
        include_str!("../../templates/critic-loop/workflows/root/prompts/critique.md"),
    ),
    (
        "workflows/root/prompts/draft.md",
        include_str!("../../templates/critic-loop/workflows/root/prompts/draft.md"),
    ),
    (
        "workflows/root/tests/root.test.lua",
        include_str!("../../templates/critic-loop/workflows/root/tests/root.test.lua"),
    ),
];

const PLAN_EXECUTE_VERIFY_FILES: &[(&str, &str)] = &[
    (
        "lazyhand.toml",
        include_str!("../../templates/plan-execute-verify/lazyhand.toml"),
    ),
    (
        ".gitignore",
        include_str!("../../templates/plan-execute-verify/.gitignore"),
    ),
    (
        "README.md",
        include_str!("../../templates/plan-execute-verify/README.md"),
    ),
    (
        "workflows/root/manifest.yaml",
        include_str!("../../templates/plan-execute-verify/workflows/root/manifest.yaml"),
    ),
    (
        "workflows/root/workflow.lua",
        include_str!("../../templates/plan-execute-verify/workflows/root/workflow.lua"),
    ),
    (
        "workflows/root/prompts/execute.md",
        include_str!("../../templates/plan-execute-verify/workflows/root/prompts/execute.md"),
    ),
    (
        "workflows/root/prompts/plan.md",
        include_str!("../../templates/plan-execute-verify/workflows/root/prompts/plan.md"),
    ),
    (
        "workflows/root/prompts/verify.md",
        include_str!("../../templates/plan-execute-verify/workflows/root/prompts/verify.md"),
    ),
    (
        "workflows/root/tests/root.test.lua",
        include_str!("../../templates/plan-execute-verify/workflows/root/tests/root.test.lua"),
    ),
];

const BEST_OF_N_FILES: &[(&str, &str)] = &[
    (
        "lazyhand.toml",
        include_str!("../../templates/best-of-n/lazyhand.toml"),
    ),
    (
        ".gitignore",
        include_str!("../../templates/best-of-n/.gitignore"),
    ),
    (
        "README.md",
        include_str!("../../templates/best-of-n/README.md"),
    ),
    (
        "workflows/root/manifest.yaml",
        include_str!("../../templates/best-of-n/workflows/root/manifest.yaml"),
    ),
    (
        "workflows/root/workflow.lua",
        include_str!("../../templates/best-of-n/workflows/root/workflow.lua"),
    ),
    (
        "workflows/root/prompts/candidate.md",
        include_str!("../../templates/best-of-n/workflows/root/prompts/candidate.md"),
    ),
    (
        "workflows/root/prompts/pick.md",
        include_str!("../../templates/best-of-n/workflows/root/prompts/pick.md"),
    ),
    (
        "workflows/root/tests/root.test.lua",
        include_str!("../../templates/best-of-n/workflows/root/tests/root.test.lua"),
    ),
];

const COUNCIL_FILES: &[(&str, &str)] = &[
    (
        "lazyhand.toml",
        include_str!("../../templates/council/lazyhand.toml"),
    ),
    (
        ".gitignore",
        include_str!("../../templates/council/.gitignore"),
    ),
    (
        "README.md",
        include_str!("../../templates/council/README.md"),
    ),
    (
        "workflows/root/manifest.yaml",
        include_str!("../../templates/council/workflows/root/manifest.yaml"),
    ),
    (
        "workflows/root/workflow.lua",
        include_str!("../../templates/council/workflows/root/workflow.lua"),
    ),
    (
        "workflows/root/prompts/member.md",
        include_str!("../../templates/council/workflows/root/prompts/member.md"),
    ),
    (
        "workflows/root/prompts/synthesize.md",
        include_str!("../../templates/council/workflows/root/prompts/synthesize.md"),
    ),
    (
        "workflows/root/tests/root.test.lua",
        include_str!("../../templates/council/workflows/root/tests/root.test.lua"),
    ),
];

const GUARDRAIL_FILES: &[(&str, &str)] = &[
    (
        "lazyhand.toml",
        include_str!("../../templates/guardrail/lazyhand.toml"),
    ),
    (
        ".gitignore",
        include_str!("../../templates/guardrail/.gitignore"),
    ),
    (
        "README.md",
        include_str!("../../templates/guardrail/README.md"),
    ),
    (
        "workflows/root/manifest.yaml",
        include_str!("../../templates/guardrail/workflows/root/manifest.yaml"),
    ),
    (
        "workflows/root/workflow.lua",
        include_str!("../../templates/guardrail/workflows/root/workflow.lua"),
    ),
    (
        "workflows/root/prompts/policy.md",
        include_str!("../../templates/guardrail/workflows/root/prompts/policy.md"),
    ),
    (
        "workflows/root/prompts/propose.md",
        include_str!("../../templates/guardrail/workflows/root/prompts/propose.md"),
    ),
    (
        "workflows/root/tests/root.test.lua",
        include_str!("../../templates/guardrail/workflows/root/tests/root.test.lua"),
    ),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(crate) enum ProjectTemplate {
    SelfEvolvingWorkflow,
    Agent,
    Judge,
    Router,
    Pipeline,
    ApprovalGate,
    MapReduce,
    DiffWatch,
    CriticLoop,
    PlanExecuteVerify,
    #[value(name = "best-of-n")]
    BestOfN,
    Council,
    Guardrail,
    Bare,
    Daemon,
}

#[derive(Debug)]
struct Scaffold {
    alias: String,
    kind: ProviderKind,
    include_provider_block: bool,
    supports_judge: bool,
    judge_alias: String,
    warning: Option<String>,
    base_url: String,
    model: String,
    secret: Option<String>,
    max_context_tokens: u64,
    max_output_tokens: u64,
}

#[derive(Args)]
pub(crate) struct NewArgs {
    /// Directory to create (defaults to the current directory).
    #[arg(default_value = ".")]
    pub(crate) dir: PathBuf,

    /// Project template. When omitted on a TTY, prompts; otherwise `self-evolving-workflow`.
    /// Run `lazyhand new --help` for the full list.
    #[arg(long, value_enum)]
    pub(crate) template: Option<ProjectTemplate>,

    /// Provider alias for manifest.yaml. Defaults to the user config's `[defaults].provider`, then `ollama`.
    #[arg(long)]
    pub(crate) provider: Option<String>,

    /// Overwrite existing files.
    #[arg(long)]
    pub(crate) force: bool,

    /// Skip writing LuaLS typings and JSON schema files.
    #[arg(long)]
    pub(crate) no_lsp: bool,

    /// Never prompt.
    #[arg(long)]
    pub(crate) non_interactive: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct CreatedProject {
    pub(crate) dir: PathBuf,
    pub(crate) workflow_dir: PathBuf,
    pub(crate) workflow_name: String,
    pub(crate) template: ProjectTemplate,
    pub(crate) provider: String,
    pub(crate) provider_missing: bool,
    pub(crate) warning: Option<String>,
}

impl CreatedProject {
    pub(crate) fn summary(&self) -> String {
        let mut out = format!(
            "Created {} project in `{}` (provider: {}, workflow: {})\n",
            template_name(self.template),
            self.dir.display(),
            self.provider,
            self.workflow_name
        );
        if self.provider_missing {
            out.push_str(&format!(
                "No [providers.{}] in the user config. Run `lazyhand init` before a live model call.\n",
                self.provider
            ));
        }
        if let Some(warning) = &self.warning {
            out.push_str(warning);
            if !warning.ends_with('\n') {
                out.push('\n');
            }
        }
        out
    }
}

#[cfg(feature = "tui")]
pub(crate) fn parse_template(name: &str) -> Result<ProjectTemplate> {
    ProjectTemplate::from_str(name, true).map_err(|_| {
        anyhow::anyhow!(
            "unknown template `{name}`; choose one of {}",
            ProjectTemplate::value_variants()
                .iter()
                .map(|template| template_name(*template))
                .collect::<Vec<_>>()
                .join(", ")
        )
    })
}

#[cfg(feature = "tui")]
pub(crate) fn template_names() -> Vec<&'static str> {
    ProjectTemplate::value_variants()
        .iter()
        .map(|template| template_name(*template))
        .collect()
}

pub(crate) fn create_project(
    dir: &Path,
    template: ProjectTemplate,
    provider: Option<&str>,
    force: bool,
    no_lsp: bool,
) -> Result<CreatedProject> {
    let global = UserConfig::load_global().map_err(anyhow::Error::msg)?;
    let mut scaffold = scaffold_from(&global, provider)?;
    resolve_judge_alias(&global, template, &mut scaffold)?;
    let provider_missing =
        !scaffold.include_provider_block && !global.providers.contains_key(&scaffold.alias);

    let workflow_name = workflow_name_for_project(dir)?;
    let workflow_rel = PathBuf::from(WORKFLOWS_DIR).join(&workflow_name);

    let mut planned = Vec::new();
    let sources = template_files(template);
    for &(rel, raw) in sources {
        let mut content = render_file(template, rel, raw, &scaffold);
        if rel == "lazyhand.toml" {
            content = if no_lsp {
                crate::setup::schema::omit_schema_header(&content)
            } else {
                crate::setup::schema::ensure_schema_header(&content)
            };
        }
        content = apply_workflow_name(rel, content, &workflow_name);
        planned.push((scaffold_rel(rel, &workflow_name), content));
    }
    if !no_lsp {
        for (name, content) in init_lsp::lsp_files()? {
            planned.push((PathBuf::from(name), content));
        }
    }

    if !force {
        let conflicts: Vec<String> = planned
            .iter()
            .filter(|(rel, _)| dir.join(rel).exists())
            .map(|(rel, _)| rel.display().to_string())
            .collect();
        if !conflicts.is_empty() {
            bail!(
                "refusing to overwrite existing file(s) in `{}` (re-run with --force to overwrite):\n  {}",
                dir.display(),
                conflicts.join("\n  ")
            );
        }
    }

    std::fs::create_dir_all(dir)
        .with_context(|| format!("failed to create `{}`", dir.display()))?;
    std::fs::create_dir_all(dir.join(&workflow_rel))
        .with_context(|| format!("failed to create `{}`", workflow_rel.display()))?;
    let dirs = match template {
        ProjectTemplate::SelfEvolvingWorkflow => &[DRAFTS_DIR, RUNS_DIR][..],
        _ => &[RUNS_DIR][..],
    };
    for extra in dirs {
        std::fs::create_dir_all(dir.join(extra))
            .with_context(|| format!("failed to create `{extra}/`"))?;
    }
    for (rel, content) in &planned {
        let dest = dir.join(rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&dest, content)
            .with_context(|| format!("failed to write `{}`", dest.display()))?;
    }

    Ok(CreatedProject {
        dir: dir.to_path_buf(),
        workflow_dir: dir.join(&workflow_rel),
        workflow_name,
        template,
        provider: scaffold.alias,
        provider_missing,
        warning: scaffold.warning,
    })
}

pub(crate) async fn execute(args: NewArgs) -> Result<ExitCode> {
    let template = choose_template(args.template, prompts_enabled(args.non_interactive))?;
    let created = create_project(
        &args.dir,
        template,
        args.provider.as_deref(),
        args.force,
        args.no_lsp,
    )?;
    print!("{}", created.summary());

    let check_code = check::execute(CheckArgs {
        dir: Some(created.workflow_dir.clone()),
        watch: false,
        no_clear: false,
    })
    .await?;
    let test_code = test::execute(TestArgs {
        dir: Some(created.workflow_dir),
    })
    .await?;
    let failed = check_code != ExitCode::SUCCESS || test_code != ExitCode::SUCCESS;
    if !failed {
        println!("Ready: {}", ready_command(&args.dir, template));
    }
    if prompts_enabled(args.non_interactive) {
        crate::setup::offer_workspace_vscode(&args.dir, args.force);
    }
    if failed {
        return Ok(ExitCode::FAILURE);
    }
    Ok(ExitCode::SUCCESS)
}

fn prompts_enabled(non_interactive: bool) -> bool {
    !non_interactive && std::io::stdin().is_terminal() && std::io::stderr().is_terminal()
}

fn choose_template(
    explicit: Option<ProjectTemplate>,
    interactive: bool,
) -> Result<ProjectTemplate> {
    if let Some(template) = explicit {
        return Ok(template);
    }
    if !interactive {
        return Ok(ProjectTemplate::SelfEvolvingWorkflow);
    }
    prompt_for_template()
}

#[cfg(not(feature = "setup"))]
fn prompt_for_template() -> Result<ProjectTemplate> {
    eprintln!(
        "template picker is not included in this build; using self-evolving-workflow (pass --template, or rebuild with --features setup)"
    );
    Ok(ProjectTemplate::SelfEvolvingWorkflow)
}

#[cfg(feature = "setup")]
fn prompt_for_template() -> Result<ProjectTemplate> {
    cliclack::intro("lazyhand new")?;
    let template = cliclack::select("Template")
        .item(
            ProjectTemplate::SelfEvolvingWorkflow,
            "Self-evolving workflow",
            "route, explore, and draft workflows",
        )
        .item(ProjectTemplate::Agent, "Agent", "one agent.run on a task")
        .item(
            ProjectTemplate::Judge,
            "Judge",
            "grade a candidate against criteria",
        )
        .item(
            ProjectTemplate::Router,
            "Router",
            "classify, then dispatch in Lua",
        )
        .item(
            ProjectTemplate::Pipeline,
            "Pipeline",
            "extract, validate, and write",
        )
        .item(
            ProjectTemplate::ApprovalGate,
            "Approval gate",
            "draft, then write after approval",
        )
        .item(
            ProjectTemplate::MapReduce,
            "Map-reduce",
            "summarize files, then synthesize",
        )
        .item(
            ProjectTemplate::DiffWatch,
            "Diff watch",
            "skip the model when nothing changed",
        )
        .item(
            ProjectTemplate::CriticLoop,
            "Critic loop",
            "draft, critique, and retry",
        )
        .item(
            ProjectTemplate::PlanExecuteVerify,
            "Plan-execute-verify",
            "plan, execute, then verify",
        )
        .item(
            ProjectTemplate::BestOfN,
            "Best of n",
            "compare candidates and pick a winner",
        )
        .item(
            ProjectTemplate::Council,
            "Council",
            "three views, one verdict",
        )
        .item(
            ProjectTemplate::Guardrail,
            "Guardrail",
            "propose, then check policy",
        )
        .item(ProjectTemplate::Bare, "Bare", "one task in, one result out")
        .item(
            ProjectTemplate::Daemon,
            "Daemon",
            "minimal workflow with a local daemon config",
        )
        .initial_value(ProjectTemplate::SelfEvolvingWorkflow)
        .interact()?;
    cliclack::outro("Creating the project")?;
    Ok(template)
}

fn scaffold_from(global: &UserConfig, explicit: Option<&str>) -> Result<Scaffold> {
    let alias = if let Some(alias) = explicit {
        if !valid_alias(alias) {
            bail!("provider alias `{alias}` must be letters, digits, `_`, `.`, or `-`");
        }
        alias.to_string()
    } else if let Some(alias) = global
        .defaults
        .provider
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    {
        alias.to_string()
    } else {
        "ollama".to_string()
    };

    let known = preset_for_alias(&alias);
    let defined_globally = global.providers.contains_key(&alias);
    let builtin_kind = builtin_kind_for_alias(&alias);
    let kind = global
        .providers
        .get(&alias)
        .map(|def| def.kind)
        .or(builtin_kind)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "unknown provider `{alias}`; add [providers.{alias}] to the user config or pass a built-in alias (openai, openrouter, ollama, openai-compat, grok)"
            )
        })?;
    let spec = known.map(|preset| preset.spec());
    let grok = kind == ProviderKind::GrokCli;
    Ok(Scaffold {
        alias: alias.clone(),
        kind,
        include_provider_block: !defined_globally && builtin_kind.is_some(),
        supports_judge: kind.supports_judge(),
        judge_alias: alias.clone(),
        warning: None,
        base_url: spec
            .as_ref()
            .and_then(|spec| spec.base_url)
            .unwrap_or("https://api.openai.com/v1")
            .to_string(),
        model: spec
            .as_ref()
            .map(|spec| spec.model.to_string())
            .or_else(|| {
                global
                    .providers
                    .get(&alias)
                    .and_then(|def| def.model.clone())
            })
            .unwrap_or_else(|| if grok { "grok" } else { "gpt-4o-mini" }.to_string()),
        secret: spec
            .as_ref()
            .and_then(|spec| spec.secret)
            .map(str::to_string),
        max_context_tokens: spec
            .as_ref()
            .map(|spec| spec.max_context_tokens)
            .unwrap_or(if grok { 128_000 } else { 32_768 }),
        max_output_tokens: spec
            .as_ref()
            .map(|spec| spec.max_output_tokens)
            .unwrap_or(if grok { 16_384 } else { 4_096 }),
    })
}

fn template_uses_judge(template: ProjectTemplate) -> bool {
    matches!(
        template,
        ProjectTemplate::SelfEvolvingWorkflow
            | ProjectTemplate::Guardrail
            | ProjectTemplate::Router
    )
}

fn kind_for_alias(global: &UserConfig, alias: &str) -> Option<ProviderKind> {
    global
        .providers
        .get(alias)
        .map(|def| def.kind)
        .or_else(|| builtin_kind_for_alias(alias))
}

fn resolve_judge_alias(
    global: &UserConfig,
    template: ProjectTemplate,
    scaffold: &mut Scaffold,
) -> Result<()> {
    if !template_uses_judge(template) || scaffold.supports_judge {
        scaffold.judge_alias = scaffold.alias.clone();
        return Ok(());
    }

    let fallback = global
        .defaults
        .provider
        .as_deref()
        .filter(|alias| *alias != scaffold.alias)
        .into_iter()
        .chain(global.providers.keys().map(String::as_str))
        .find(|alias| kind_for_alias(global, alias).is_some_and(ProviderKind::supports_judge));

    let Some(judge_alias) = fallback else {
        bail!(
            "provider `{}` ({}) does not support judge, which the `{}` template requires; pass a judge-capable --provider or add one to the user config",
            scaffold.alias,
            kind_name(scaffold.kind),
            template_name(template)
        );
    };

    scaffold.judge_alias = judge_alias.to_string();
    scaffold.warning = Some(format!(
        "Provider `{}` does not support judge; judge grants stay on `{judge_alias}`.\n",
        scaffold.alias
    ));
    Ok(())
}

fn render_file(template: ProjectTemplate, rel: &str, raw: &str, scaffold: &Scaffold) -> String {
    match template {
        ProjectTemplate::SelfEvolvingWorkflow => render_self_evolving_workflow(rel, raw, scaffold),
        _ => render_simple(rel, raw, scaffold),
    }
}

fn render_simple(rel: &str, raw: &str, scaffold: &Scaffold) -> String {
    match rel {
        rel if rel.ends_with("manifest.yaml") => apply_simple_manifest(raw, scaffold),
        "lazyhand.toml" if scaffold.include_provider_block => {
            format!("{raw}\n{}", provider_block(scaffold))
        }
        _ => raw.to_string(),
    }
}

fn apply_simple_manifest(raw: &str, scaffold: &Scaffold) -> String {
    let rendered = raw.replace("__PROVIDER__", &scaffold.alias);
    if scaffold.judge_alias == scaffold.alias {
        rendered
    } else {
        rendered.replace(
            &format!("provider: [\"{}\"]", scaffold.alias),
            &format!("provider: [\"{}\"]", scaffold.judge_alias),
        )
    }
}

fn render_self_evolving_workflow(rel: &str, raw: &str, scaffold: &Scaffold) -> String {
    let raised = !scaffold.kind.uses_local_template_budgets();
    match rel {
        "lazyhand.toml" if scaffold.include_provider_block => {
            replace_provider_block(raw, &provider_block(scaffold))
        }
        "lazyhand.toml" if !scaffold.include_provider_block => strip_provider_block(raw),
        rel if rel.ends_with("manifest.yaml") => apply_manifest(raw, scaffold, raised),
        rel if rel.ends_with("workflow.lua") && raised => raw
            .replace(
                "local EVOLVE_MAX_TOKENS = 20480",
                "local EVOLVE_MAX_TOKENS = 65536",
            )
            .replace(
                "local REPAIR_MAX_TOKENS = 16384",
                "local REPAIR_MAX_TOKENS = 49152",
            ),
        _ => raw.to_string(),
    }
}

fn apply_manifest(raw: &str, scaffold: &Scaffold, raised: bool) -> String {
    let mut rendered = raw.replace("ollama", &scaffold.alias);
    if scaffold.judge_alias != scaffold.alias {
        rendered = rendered.replace(
            &format!("provider: [\"{}\"]", scaffold.alias),
            &format!("provider: [\"{}\"]", scaffold.judge_alias),
        );
    }
    if raised {
        rendered = rendered
            .replace("timeout: 5m", "timeout: 15m")
            .replace("max_agent_steps: 12", "max_agent_steps: 16")
            .replace("max_agent_tokens: 24576", "max_agent_tokens: 131072")
            .replace("max_context_tokens: 16384", "max_context_tokens: 65536")
            .replace("max_output_tokens: 4096", "max_output_tokens: 16384");
    }
    rendered
}

fn provider_block(scaffold: &Scaffold) -> String {
    if scaffold.kind == ProviderKind::GrokCli {
        return format!(
            "[providers.{alias}]\nkind = \"grok_cli\"\nmodel = \"{model}\"\nmax_context_tokens = {context}\nmax_output_tokens = {output}\n",
            alias = scaffold.alias,
            model = scaffold.model,
            context = scaffold.max_context_tokens,
            output = scaffold.max_output_tokens,
        );
    }
    let mut block = format!(
        "[providers.{alias}]\nkind = \"{kind}\"\nbase_url = \"{base}\"\nmodel = \"{model}\"\n",
        alias = scaffold.alias,
        kind = kind_name(scaffold.kind),
        base = scaffold.base_url,
        model = scaffold.model,
    );
    if let Some(secret) = &scaffold.secret {
        block.push_str(&format!("api_key = {{ secret = \"{secret}\" }}\n"));
    }
    block.push_str(&format!(
        "max_context_tokens = {context}\nmax_output_tokens = {output}\n",
        context = scaffold.max_context_tokens,
        output = scaffold.max_output_tokens,
    ));
    block
}

fn replace_provider_block(raw: &str, block: &str) -> String {
    let head = raw.find("[providers.").map(|idx| &raw[..idx]).unwrap_or("");
    let tail = raw
        .find("\n# Optional:")
        .map(|idx| &raw[idx..])
        .unwrap_or("");
    format!("{head}{block}{tail}")
}

fn strip_provider_block(raw: &str) -> String {
    let Some(start) = raw.find("[providers.") else {
        return raw.to_string();
    };
    let end = raw.find("\n# Optional:").unwrap_or(raw.len());
    let mut out = String::new();
    out.push_str(&raw[..start]);
    if end < raw.len() {
        out.push_str(&raw[end + 1..]);
    }
    out
}

fn template_files(template: ProjectTemplate) -> &'static [(&'static str, &'static str)] {
    match template {
        ProjectTemplate::SelfEvolvingWorkflow => SELF_EVOLVING_WORKFLOW_FILES,
        ProjectTemplate::Agent => AGENT_FILES,
        ProjectTemplate::Judge => JUDGE_FILES,
        ProjectTemplate::Router => ROUTER_FILES,
        ProjectTemplate::Pipeline => PIPELINE_FILES,
        ProjectTemplate::ApprovalGate => APPROVAL_GATE_FILES,
        ProjectTemplate::MapReduce => MAP_REDUCE_FILES,
        ProjectTemplate::DiffWatch => DIFF_WATCH_FILES,
        ProjectTemplate::CriticLoop => CRITIC_LOOP_FILES,
        ProjectTemplate::PlanExecuteVerify => PLAN_EXECUTE_VERIFY_FILES,
        ProjectTemplate::BestOfN => BEST_OF_N_FILES,
        ProjectTemplate::Council => COUNCIL_FILES,
        ProjectTemplate::Guardrail => GUARDRAIL_FILES,
        ProjectTemplate::Bare => BARE_FILES,
        ProjectTemplate::Daemon => DAEMON_FILES,
    }
}

pub(crate) fn template_name(template: ProjectTemplate) -> &'static str {
    match template {
        ProjectTemplate::SelfEvolvingWorkflow => "self-evolving-workflow",
        ProjectTemplate::Agent => "agent",
        ProjectTemplate::Judge => "judge",
        ProjectTemplate::Router => "router",
        ProjectTemplate::Pipeline => "pipeline",
        ProjectTemplate::ApprovalGate => "approval-gate",
        ProjectTemplate::MapReduce => "map-reduce",
        ProjectTemplate::DiffWatch => "diff-watch",
        ProjectTemplate::CriticLoop => "critic-loop",
        ProjectTemplate::PlanExecuteVerify => "plan-execute-verify",
        ProjectTemplate::BestOfN => "best-of-n",
        ProjectTemplate::Council => "council",
        ProjectTemplate::Guardrail => "guardrail",
        ProjectTemplate::Bare => "bare",
        ProjectTemplate::Daemon => "daemon",
    }
}

fn ready_command(dir: &Path, template: ProjectTemplate) -> String {
    let run = match template {
        ProjectTemplate::Judge => "lazyhand run --input candidate=\"...\" --input criteria=\"...\"",
        ProjectTemplate::Pipeline => "lazyhand run --input text=\"...\"",
        ProjectTemplate::MapReduce => "lazyhand run --input dir=data",
        ProjectTemplate::DiffWatch => "lazyhand run",
        _ => "lazyhand run \"check git status\"",
    };
    if dir == Path::new(".") {
        run.to_string()
    } else {
        format!("cd {} && {run}", dir.display())
    }
}

fn scaffold_rel(rel: &str, name: &str) -> PathBuf {
    const PREFIX: &str = "workflows/root/";
    if let Some(rest) = rel.strip_prefix(PREFIX) {
        PathBuf::from(WORKFLOWS_DIR).join(name).join(rest)
    } else {
        PathBuf::from(rel)
    }
}

fn apply_workflow_name(rel: &str, content: String, name: &str) -> String {
    let mut content = content.replace("name: root", &format!("name: {name}"));
    if rel == "lazyhand.toml" && !content.contains("\ndefault = ") {
        content = content.replacen(
            "promote_to = \"workflows\"",
            &format!("promote_to = \"workflows\"\ndefault = \"{name}\""),
            1,
        );
    }
    if rel.ends_with("workflow.lua") {
        content = content.replace("item.name ~= \"root\"", &format!("item.name ~= \"{name}\""));
    }
    if rel.ends_with(".test.lua") {
        content = content.replace("name = \"root\"", &format!("name = \"{name}\""));
        content = content.replace(
            &format!("path = \"{WORKFLOWS_DIR}/root\""),
            &format!("path = \"{WORKFLOWS_DIR}/{name}\""),
        );
    }
    content
}

fn workflow_name_for_project(dir: &Path) -> Result<String> {
    let resolved = if dir.as_os_str().is_empty() || dir == Path::new(".") {
        std::env::current_dir().context("cannot resolve the current directory")?
    } else if dir.is_absolute() {
        dir.to_path_buf()
    } else {
        std::env::current_dir()
            .context("cannot resolve the current directory")?
            .join(dir)
    };
    let raw = resolved
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty() && *name != "." && *name != "..")
        .ok_or_else(|| {
            anyhow::anyhow!(
                "cannot derive a workflow name from project path `{}`",
                dir.display()
            )
        })?;
    sanitize_workflow_name(raw)
}

fn sanitize_workflow_name(raw: &str) -> Result<String> {
    let mut out = String::new();
    let mut pending_dash = false;
    for c in raw.chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
            if pending_dash && !out.is_empty() && !out.ends_with('-') {
                out.push('-');
            }
            out.push(c);
            pending_dash = false;
        } else {
            pending_dash = true;
        }
    }
    while out.starts_with('-') {
        out.remove(0);
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.len() > 128 {
        out.truncate(128);
        while out.ends_with('-') {
            out.pop();
        }
    }
    validate_workflow_name(&out).map_err(|_| {
        anyhow::anyhow!(
            "cannot derive a valid workflow name from `{raw}`; use letters, digits, `_`, or `-`"
        )
    })?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scaffold(alias: &str, kind: ProviderKind, include: bool) -> Scaffold {
        let preset = preset_for_alias(alias).map(|preset| preset.spec());
        Scaffold {
            alias: alias.to_string(),
            kind,
            include_provider_block: include,
            supports_judge: kind.supports_judge(),
            judge_alias: alias.to_string(),
            warning: None,
            base_url: preset
                .as_ref()
                .and_then(|preset| preset.base_url)
                .unwrap_or("https://example.test/v1")
                .to_string(),
            model: preset
                .as_ref()
                .map(|preset| preset.model.to_string())
                .unwrap_or_else(|| "grok".to_string()),
            secret: preset
                .as_ref()
                .and_then(|preset| preset.secret)
                .map(str::to_string),
            max_context_tokens: preset
                .as_ref()
                .map(|preset| preset.max_context_tokens)
                .unwrap_or(128_000),
            max_output_tokens: preset
                .as_ref()
                .map(|preset| preset.max_output_tokens)
                .unwrap_or(16_384),
        }
    }

    #[test]
    fn self_evolving_workflow_presets_render_manifest_limits_and_can_omit_a_global_provider() {
        let toml_raw = SELF_EVOLVING_WORKFLOW_FILES
            .iter()
            .find(|(rel, _)| *rel == "lazyhand.toml")
            .unwrap()
            .1;
        let manifest_raw = SELF_EVOLVING_WORKFLOW_FILES
            .iter()
            .find(|(rel, _)| *rel == "workflows/root/manifest.yaml")
            .unwrap()
            .1;
        let workflow_raw = SELF_EVOLVING_WORKFLOW_FILES
            .iter()
            .find(|(rel, _)| *rel == "workflows/root/workflow.lua")
            .unwrap()
            .1;

        let ollama = scaffold("ollama", ProviderKind::Ollama, true);
        let manifest =
            render_self_evolving_workflow("workflows/root/manifest.yaml", manifest_raw, &ollama);
        assert!(
            manifest.starts_with("# yaml-language-server: $schema=../../manifest.schema.json\n")
        );
        assert!(manifest.contains("default: ollama"));
        let parsed: lazyhand_format::Manifest =
            lazyhand_format::yaml::parse_yaml(camino::Utf8Path::new("manifest.yaml"), &manifest, 0)
                .unwrap();
        assert_eq!(parsed.limits.max_agent_steps, 12);
        assert_eq!(parsed.limits.max_agent_tokens, 24_576);
        assert_eq!(parsed.limits.timeout.to_string(), "5m");

        let openai = scaffold("openai", ProviderKind::OpenaiCompat, true);
        let rendered_toml = render_self_evolving_workflow("lazyhand.toml", toml_raw, &openai);
        assert!(rendered_toml.contains("[providers.openai]"));
        assert!(rendered_toml.contains("kind = \"openai_compat\""));
        assert!(rendered_toml.contains("OPENAI_API_KEY"));
        assert!(!rendered_toml.contains("[providers.ollama]"));
        let rendered_manifest =
            render_self_evolving_workflow("workflows/root/manifest.yaml", manifest_raw, &openai);
        assert!(rendered_manifest.contains("default: openai"));
        assert!(rendered_manifest.contains("allow: [openai]"));
        let parsed: lazyhand_format::Manifest = lazyhand_format::yaml::parse_yaml(
            camino::Utf8Path::new("manifest.yaml"),
            &rendered_manifest,
            0,
        )
        .unwrap();
        assert_eq!(parsed.limits.max_agent_steps, 16);
        assert_eq!(parsed.limits.max_agent_tokens, 131_072);
        assert_eq!(parsed.limits.timeout.to_string(), "15m");
        let workflow =
            render_self_evolving_workflow("workflows/root/workflow.lua", workflow_raw, &openai);
        assert!(workflow.contains("EVOLVE_MAX_TOKENS = 65536"));
        assert!(workflow.contains("REPAIR_MAX_TOKENS = 49152"));

        let grok = scaffold("grok", ProviderKind::GrokCli, true);
        let grok_toml = render_self_evolving_workflow("lazyhand.toml", toml_raw, &grok);
        assert!(grok_toml.contains("[providers.grok]"), "{grok_toml}");
        assert!(grok_toml.contains("kind = \"grok_cli\""), "{grok_toml}");
        assert!(!grok_toml.contains("[providers.ollama]"), "{grok_toml}");
        let grok_manifest =
            render_self_evolving_workflow("workflows/root/manifest.yaml", manifest_raw, &grok);
        assert!(grok_manifest.contains("default: grok"), "{grok_manifest}");
        assert!(
            grok_manifest.contains("provider: [\"grok\"]"),
            "{grok_manifest}"
        );
        let parsed: lazyhand_format::Manifest = lazyhand_format::yaml::parse_yaml(
            camino::Utf8Path::new("manifest.yaml"),
            &grok_manifest,
            0,
        )
        .unwrap();
        assert_eq!(parsed.limits.max_agent_tokens, 131_072);
        assert_eq!(parsed.limits.timeout.to_string(), "15m");
        let grok_workflow =
            render_self_evolving_workflow("workflows/root/workflow.lua", workflow_raw, &grok);
        assert!(grok_workflow.contains("EVOLVE_MAX_TOKENS = 65536"));

        let omitted = scaffold("openai", ProviderKind::OpenaiCompat, false);
        let stripped = render_self_evolving_workflow("lazyhand.toml", toml_raw, &omitted);
        assert!(!stripped.contains("[providers."));
        assert!(stripped.contains("[workspace]"));
        assert!(stripped.contains("[approvals]"));
        assert!(stripped.contains("# Optional:"));
    }

    #[test]
    fn global_default_is_inherited_unless_a_flag_is_passed() {
        let mut global = UserConfig::default();
        global.defaults.provider = Some("openrouter".into());
        global.providers.insert(
            "openrouter".into(),
            lazyhand_providers::ProviderDef {
                kind: ProviderKind::OpenaiCompat,
                base_url: Some("https://openrouter.ai/api/v1".into()),
                model: Some("openai/gpt-4o-mini".into()),
                api_key: Some(lazyhand_providers::ApiKeyConfig {
                    secret: "OPENROUTER_API_KEY".into(),
                }),
                reasoning_effort: None,
                max_context_tokens: Some(128_000),
                max_output_tokens: Some(16_384),
                command: None,
            },
        );
        let inherited = scaffold_from(&global, None).unwrap();
        assert_eq!(inherited.alias, "openrouter");
        assert!(!inherited.include_provider_block);

        let flagged = scaffold_from(&global, Some("ollama")).unwrap();
        assert_eq!(flagged.alias, "ollama");
        assert!(flagged.include_provider_block);

        let empty = scaffold_from(&UserConfig::default(), None).unwrap();
        assert_eq!(empty.alias, "ollama");
        assert!(empty.include_provider_block);

        let grok = scaffold_from(&UserConfig::default(), Some("grok")).unwrap();
        assert_eq!(grok.kind, ProviderKind::GrokCli);
        assert!(grok.include_provider_block);
        assert!(!grok.kind.uses_local_template_budgets());

        let mut configured = UserConfig::default();
        configured.providers.insert(
            "grok".into(),
            lazyhand_providers::ProviderDef {
                kind: ProviderKind::GrokCli,
                base_url: None,
                model: Some("grok".into()),
                api_key: None,
                reasoning_effort: None,
                max_context_tokens: None,
                max_output_tokens: None,
                command: None,
            },
        );
        let inherited = scaffold_from(&configured, Some("grok")).unwrap();
        assert_eq!(inherited.kind, ProviderKind::GrokCli);
        assert!(!inherited.include_provider_block);

        let unknown = scaffold_from(&UserConfig::default(), Some("missing-llm"))
            .unwrap_err()
            .to_string();
        assert!(
            unknown.contains("unknown provider `missing-llm`"),
            "{unknown}"
        );
    }

    #[test]
    fn judge_grants_follow_capability_and_can_fall_back() {
        let mut grok = scaffold("grok", ProviderKind::GrokCli, true);
        resolve_judge_alias(
            &UserConfig::default(),
            ProjectTemplate::SelfEvolvingWorkflow,
            &mut grok,
        )
        .unwrap();
        assert_eq!(grok.judge_alias, "grok");
        assert!(grok.warning.is_none());

        let mut incapable = scaffold("grok", ProviderKind::GrokCli, false);
        incapable.alias = "cli-only".into();
        incapable.supports_judge = false;
        let mut global = UserConfig::default();
        global.defaults.provider = Some("ollama".into());
        global.providers.insert(
            "ollama".into(),
            lazyhand_providers::ProviderDef {
                kind: ProviderKind::Ollama,
                base_url: None,
                model: None,
                api_key: None,
                reasoning_effort: None,
                max_context_tokens: None,
                max_output_tokens: None,
                command: None,
            },
        );
        resolve_judge_alias(&global, ProjectTemplate::Guardrail, &mut incapable).unwrap();
        assert_eq!(incapable.judge_alias, "ollama");
        assert!(
            incapable
                .warning
                .as_deref()
                .is_some_and(|warning| warning.contains("does not support judge")),
            "{:?}",
            incapable.warning
        );

        let manifest_raw = GUARDRAIL_FILES
            .iter()
            .find(|(rel, _)| *rel == "workflows/root/manifest.yaml")
            .unwrap()
            .1;
        let rendered = render_simple("workflows/root/manifest.yaml", manifest_raw, &incapable);
        assert!(rendered.contains("default: cli-only"), "{rendered}");
        assert!(rendered.contains("provider: [\"ollama\"]"), "{rendered}");

        incapable.warning = None;
        let err = resolve_judge_alias(
            &UserConfig::default(),
            ProjectTemplate::Router,
            &mut incapable,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("does not support judge"), "{err}");
    }

    #[test]
    fn project_names_sanitize_to_valid_workflow_names() {
        assert_eq!(
            sanitize_workflow_name("my-workflows").unwrap(),
            "my-workflows"
        );
        assert_eq!(sanitize_workflow_name("My Project").unwrap(), "My-Project");
        assert_eq!(sanitize_workflow_name("a__b").unwrap(), "a__b");
        assert_eq!(sanitize_workflow_name("café").unwrap(), "caf");
        assert_eq!(sanitize_workflow_name("root").unwrap(), "root");
        let hebrew = sanitize_workflow_name("שלום").unwrap_err().to_string();
        assert!(
            hebrew.contains("cannot derive a valid workflow name"),
            "{hebrew}"
        );
        let err = sanitize_workflow_name("!!!").unwrap_err().to_string();
        assert!(err.contains("cannot derive a valid workflow name"), "{err}");
        assert!(err.contains("!!!"), "{err}");
    }
}
