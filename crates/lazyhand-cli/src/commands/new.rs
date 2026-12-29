use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use clap::{Args, ValueEnum};
use lazyhand_format::{DRAFTS_DIR, RUNS_DIR, WORKFLOWS_DIR, validate_workflow_name};
use lazyhand_providers::{ProviderKind, UserConfig, valid_alias};

use crate::commands::check::{self, CheckArgs};
use crate::commands::init_lsp;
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
        "workflows/root/prompts/scope.md",
        include_str!("../../templates/self-evolving-workflow/workflows/root/prompts/scope.md"),
    ),
    (
        "workflows/root/prompts/brainstorm.md",
        include_str!("../../templates/self-evolving-workflow/workflows/root/prompts/brainstorm.md"),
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
    base_url: Option<String>,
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

    /// Write per-repo LuaLS typings and schemas.
    #[arg(long)]
    pub(crate) local_lsp: bool,

    /// Prompt for template and provider using the shared form spec.
    #[arg(long)]
    pub(crate) interactive: bool,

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
        out
    }
}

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
    local_lsp: bool,
) -> Result<CreatedProject> {
    let global = UserConfig::load_global().map_err(anyhow::Error::msg)?;
    let scaffold = scaffold_from(&global, provider)?;
    let provider_missing =
        !scaffold.include_provider_block && !global.providers.contains_key(&scaffold.alias);

    let workflow_name = workflow_name_for_project(dir)?;
    let workflow_rel = PathBuf::from(WORKFLOWS_DIR).join(&workflow_name);

    let mut planned = Vec::new();
    if !no_lsp
        && !local_lsp
        && let Some(dir) = lazyhand_format::user_share_dir()
        && !dir.is_dir()
    {
        let _ = std::fs::create_dir_all(dir.join("lua"));
        let _ = std::fs::create_dir_all(dir.join("schemas"));
        let _ = init_lsp::write_shared_assets(&dir);
    }
    let sources = template_files(template);
    for &(rel, raw) in sources {
        let mut content = render_file(template, rel, raw, &scaffold);
        if rel == "lazyhand.toml" {
            content = if no_lsp && !local_lsp {
                crate::setup::schema::omit_schema_header(&content)
            } else if local_lsp {
                crate::setup::schema::ensure_schema_header(&content)
            } else {
                crate::setup::schema::ensure_shared_schema_header(&content)
            };
        }
        if rel.ends_with("manifest.yaml") {
            content = rewrite_manifest_schema(&content, local_lsp, no_lsp);
        }
        content = apply_workflow_name(rel, content, &workflow_name);
        planned.push((scaffold_rel(rel, &workflow_name), content));
    }
    if local_lsp {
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
    })
}

pub(crate) async fn execute(args: NewArgs) -> Result<ExitCode> {
    let mut template = args.template;
    if args.interactive && !args.non_interactive {
        let spec = lazyhand_format::manifest_form_spec();
        for field in spec.fields {
            print!("{} [{}]: ", field.label, field.default.unwrap_or(""));
            std::io::Write::flush(&mut std::io::stdout())?;
            let mut line = String::new();
            std::io::stdin().read_line(&mut line)?;
            let value = if line.trim().is_empty() {
                field.default.unwrap_or("").to_string()
            } else {
                line.trim().to_string()
            };
            lazyhand_format::validate_form_value(field, &value).map_err(anyhow::Error::msg)?;
            if field.id == "template" && !value.is_empty() {
                template = Some(parse_template(&value)?);
            }
        }
    }
    let template = choose_template(template, prompts_enabled(args.non_interactive))?;
    let created = create_project(
        &args.dir,
        template,
        args.provider.as_deref(),
        args.force,
        args.no_lsp,
        args.local_lsp,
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
    let requested = if let Some(alias) = explicit {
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

    let known = lazyhand_providers::ProviderPreset::from_alias(&requested);
    let spec = known.map(|preset| preset.spec());
    let alias = if global.providers.contains_key(&requested) {
        requested
    } else if let Some(spec) = spec.as_ref() {
        spec.alias.to_string()
    } else {
        requested
    };
    let defined_globally = global.providers.contains_key(&alias);
    let kind = global
        .providers
        .get(&alias)
        .map(|def| def.kind)
        .or_else(|| spec.as_ref().map(|spec| spec.kind))
        .ok_or_else(|| {
            anyhow::anyhow!(
                "unknown provider `{alias}`; add [providers.{alias}] to the user config or pass a built-in alias (openai, openrouter, ollama, openai-compat, grok, bedrock, grok_build)"
            )
        })?;
    Ok(Scaffold {
        alias,
        kind,
        include_provider_block: !defined_globally && spec.is_some() && !kind.user_global_only(),
        base_url: spec.as_ref().and_then(|spec| {
            spec.base_url.map(str::to_string).or_else(|| {
                (spec.kind == ProviderKind::OpenaiCompat)
                    .then(|| "https://api.openai.com/v1".to_string())
            })
        }),
        model: spec
            .as_ref()
            .map(|spec| spec.model)
            .unwrap_or("gpt-4o-mini")
            .to_string(),
        secret: spec
            .as_ref()
            .and_then(|spec| spec.secret)
            .map(str::to_string),
        max_context_tokens: spec
            .as_ref()
            .map(|spec| spec.max_context_tokens)
            .unwrap_or(32_768),
        max_output_tokens: spec
            .as_ref()
            .map(|spec| spec.max_output_tokens)
            .unwrap_or(4_096),
    })
}

fn render_file(template: ProjectTemplate, rel: &str, raw: &str, scaffold: &Scaffold) -> String {
    match template {
        ProjectTemplate::SelfEvolvingWorkflow => render_self_evolving_workflow(rel, raw, scaffold),
        _ => render_simple(rel, raw, scaffold),
    }
}

fn render_simple(rel: &str, raw: &str, scaffold: &Scaffold) -> String {
    match rel {
        rel if rel.ends_with("manifest.yaml") => raw.replace("__PROVIDER__", &scaffold.alias),
        "lazyhand.toml" if scaffold.include_provider_block && !scaffold.kind.user_global_only() => {
            format!("{raw}\n{}", provider_block(scaffold))
        }
        _ => raw.to_string(),
    }
}

pub(crate) fn render_evolve_workflow_files(
    provider: Option<&str>,
) -> Result<Vec<(PathBuf, String)>> {
    let global = UserConfig::load_global().map_err(anyhow::Error::msg)?;
    render_evolve_workflow_files_with(&global, provider)
}

fn render_evolve_workflow_files_with(
    global: &UserConfig,
    provider: Option<&str>,
) -> Result<Vec<(PathBuf, String)>> {
    let scaffold = scaffold_from(global, provider)?;
    let allowed = allowed_provider_aliases(global, &scaffold.alias);
    let raised = scaffold.kind.raised_limits();
    let mut files = Vec::new();
    for &(rel, raw) in SELF_EVOLVING_WORKFLOW_FILES {
        let Some(rest) = rel.strip_prefix("workflows/root/") else {
            continue;
        };
        let mut content = if rel.ends_with("manifest.yaml") {
            let rendered = apply_manifest(raw, &scaffold, &allowed, raised);
            rewrite_manifest_schema(&rendered, false, false)
        } else {
            render_self_evolving_workflow(rel, raw, &scaffold)
        };
        content = apply_workflow_name(rel, content, "evolve");
        files.push((PathBuf::from(rest), content));
    }
    Ok(files)
}

fn allowed_provider_aliases(global: &UserConfig, primary: &str) -> Vec<String> {
    let mut allowed = vec![primary.to_string()];
    for alias in global.providers.keys() {
        if alias != primary && valid_alias(alias) {
            allowed.push(alias.clone());
        }
    }
    allowed
}

fn render_self_evolving_workflow(rel: &str, raw: &str, scaffold: &Scaffold) -> String {
    let raised = scaffold.kind.raised_limits();
    match rel {
        "lazyhand.toml" if scaffold.include_provider_block && !scaffold.kind.user_global_only() => {
            format!("{raw}\n{}", provider_block(scaffold))
        }
        rel if rel.ends_with("manifest.yaml") => {
            apply_manifest(raw, scaffold, std::slice::from_ref(&scaffold.alias), raised)
        }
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

fn apply_manifest(raw: &str, scaffold: &Scaffold, allowed: &[String], raised: bool) -> String {
    let allow_yaml = allowed.join(", ");
    let provider_yaml = allowed
        .iter()
        .map(|alias| format!("\"{alias}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let mut rendered = raw
        .replace("default: ollama", &format!("default: {}", scaffold.alias))
        .replace("allow: [ollama]", &format!("allow: [{allow_yaml}]"))
        .replace(
            "provider: [\"ollama\"]",
            &format!("provider: [{provider_yaml}]"),
        );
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
    let mut block = format!(
        "[providers.{}]\nkind = \"{}\"\n",
        scaffold.alias,
        scaffold.kind.as_str()
    );
    if let Some(base) = scaffold.base_url.as_deref().filter(|base| !base.is_empty()) {
        block.push_str(&format!("base_url = \"{base}\"\n"));
    }
    block.push_str(&format!("model = \"{}\"\n", scaffold.model));
    if let Some(secret) = &scaffold.secret {
        block.push_str(&format!("api_key = {{ secret = \"{secret}\" }}\n"));
    }
    block.push_str(&format!(
        "max_context_tokens = {}\nmax_output_tokens = {}\n",
        scaffold.max_context_tokens, scaffold.max_output_tokens
    ));
    block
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

fn rewrite_manifest_schema(content: &str, local_lsp: bool, no_lsp: bool) -> String {
    let mut lines = content.lines();
    let Some(first) = lines.next() else {
        return content.to_string();
    };
    if !first.starts_with("# yaml-language-server:") {
        return content.to_string();
    }
    let rest = lines.collect::<Vec<_>>().join("\n");
    let body = if content.ends_with('\n') {
        format!("{rest}\n")
    } else {
        rest
    };
    if no_lsp && !local_lsp {
        return body;
    }
    if local_lsp {
        return format!("# yaml-language-server: $schema=../../manifest.schema.json\n{body}");
    }
    match lazyhand_format::schema_header_path("manifest.schema.json") {
        Some(path) => format!("# yaml-language-server: $schema={path}\n{body}"),
        None => body,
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
        let preset =
            lazyhand_providers::ProviderPreset::from_alias(alias).map(|preset| preset.spec());
        Scaffold {
            alias: alias.to_string(),
            kind,
            include_provider_block: include,
            base_url: preset
                .as_ref()
                .and_then(|preset| preset.base_url)
                .map(str::to_string),
            model: preset
                .as_ref()
                .map(|preset| preset.model.to_string())
                .unwrap_or_else(|| "gpt-4o-mini".to_string()),
            secret: preset
                .as_ref()
                .and_then(|preset| preset.secret)
                .map(str::to_string),
            max_context_tokens: preset
                .as_ref()
                .map(|preset| preset.max_context_tokens)
                .unwrap_or(32_768),
            max_output_tokens: preset
                .as_ref()
                .map(|preset| preset.max_output_tokens)
                .unwrap_or(4_096),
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
        assert!(!grok_toml.contains("base_url"), "{grok_toml}");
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
        assert_eq!(stripped, toml_raw);
    }

    #[test]
    fn overridden_builtin_alias_uses_the_configured_kind_for_limits() {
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

        let mut ollama_as_compat = UserConfig::default();
        ollama_as_compat.providers.insert(
            "ollama".into(),
            lazyhand_providers::ProviderDef {
                kind: ProviderKind::OpenaiCompat,
                base_url: Some("https://api.openai.com/v1".into()),
                model: Some("gpt-4o-mini".into()),
                api_key: None,
                reasoning_effort: None,
                max_context_tokens: None,
                max_output_tokens: None,
                command: None,
                region: None,
                profile: None,
                role_arn: None,
                session_tags: Default::default(),
            },
        );
        let raised = scaffold_from(&ollama_as_compat, Some("ollama")).unwrap();
        assert_eq!(raised.kind, ProviderKind::OpenaiCompat);
        let manifest =
            render_self_evolving_workflow("workflows/root/manifest.yaml", manifest_raw, &raised);
        let parsed: lazyhand_format::Manifest =
            lazyhand_format::yaml::parse_yaml(camino::Utf8Path::new("manifest.yaml"), &manifest, 0)
                .unwrap();
        assert_eq!(parsed.limits.timeout.to_string(), "15m");
        let workflow =
            render_self_evolving_workflow("workflows/root/workflow.lua", workflow_raw, &raised);
        assert!(workflow.contains("EVOLVE_MAX_TOKENS = 65536"));

        let mut openai_as_ollama = UserConfig::default();
        openai_as_ollama.providers.insert(
            "openai".into(),
            lazyhand_providers::ProviderDef {
                kind: ProviderKind::Ollama,
                base_url: Some("http://127.0.0.1:11434".into()),
                model: Some("gpt-oss:20b".into()),
                api_key: None,
                reasoning_effort: None,
                max_context_tokens: None,
                max_output_tokens: None,
                command: None,
                region: None,
                profile: None,
                role_arn: None,
                session_tags: Default::default(),
            },
        );
        let local = scaffold_from(&openai_as_ollama, Some("openai")).unwrap();
        assert_eq!(local.kind, ProviderKind::Ollama);
        let manifest =
            render_self_evolving_workflow("workflows/root/manifest.yaml", manifest_raw, &local);
        let parsed: lazyhand_format::Manifest =
            lazyhand_format::yaml::parse_yaml(camino::Utf8Path::new("manifest.yaml"), &manifest, 0)
                .unwrap();
        assert_eq!(parsed.limits.timeout.to_string(), "5m");
        let workflow =
            render_self_evolving_workflow("workflows/root/workflow.lua", workflow_raw, &local);
        assert!(workflow.contains("EVOLVE_MAX_TOKENS = 20480"));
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
                region: None,
                profile: None,
                role_arn: None,
                session_tags: Default::default(),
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
        assert!(grok.base_url.is_none());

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
                region: None,
                profile: None,
                role_arn: None,
                session_tags: Default::default(),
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
    fn bedrock_and_grok_build_never_emit_workspace_provider_blocks() {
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

        let bedrock = scaffold_from(&UserConfig::default(), Some("bedrock")).unwrap();
        assert_eq!(bedrock.alias, "bedrock");
        assert_eq!(bedrock.kind, ProviderKind::Bedrock);
        assert!(!bedrock.include_provider_block);
        assert_eq!(
            render_self_evolving_workflow("lazyhand.toml", toml_raw, &bedrock),
            toml_raw
        );
        assert_eq!(render_simple("lazyhand.toml", toml_raw, &bedrock), toml_raw);
        let bedrock_manifest =
            render_self_evolving_workflow("workflows/root/manifest.yaml", manifest_raw, &bedrock);
        assert!(bedrock_manifest.contains("default: bedrock"));
        assert!(bedrock_manifest.contains("timeout: 15m"));

        for flag in ["grok_build", "grok-build"] {
            let gb = scaffold_from(&UserConfig::default(), Some(flag)).unwrap();
            assert_eq!(gb.alias, "grok_build");
            assert_eq!(gb.kind, ProviderKind::GrokBuild);
            assert!(!gb.include_provider_block);
            assert_eq!(
                render_self_evolving_workflow("lazyhand.toml", toml_raw, &gb),
                toml_raw
            );
            assert_eq!(render_simple("lazyhand.toml", toml_raw, &gb), toml_raw);
            let gb_manifest =
                render_self_evolving_workflow("workflows/root/manifest.yaml", manifest_raw, &gb);
            assert!(gb_manifest.contains("default: grok_build"));
            assert!(gb_manifest.contains("timeout: 15m"));
        }

        let mut global = UserConfig::default();
        global.defaults.provider = Some("bedrock".into());
        global.providers.insert(
            "bedrock".into(),
            lazyhand_providers::ProviderDef {
                kind: ProviderKind::Bedrock,
                base_url: None,
                model: Some("us.xai.grok-4.7".into()),
                api_key: None,
                reasoning_effort: Some("medium".into()),
                max_context_tokens: Some(128_000),
                max_output_tokens: Some(16_384),
                command: None,
                region: Some("us-east-1".into()),
                profile: None,
                role_arn: None,
                session_tags: Default::default(),
            },
        );
        global.providers.insert(
            "grok_build".into(),
            lazyhand_providers::ProviderDef {
                kind: ProviderKind::GrokBuild,
                base_url: None,
                model: Some("grok-4.7".into()),
                api_key: None,
                reasoning_effort: Some("medium".into()),
                max_context_tokens: Some(128_000),
                max_output_tokens: Some(16_384),
                command: None,
                region: None,
                profile: None,
                role_arn: None,
                session_tags: Default::default(),
            },
        );
        let inherited = scaffold_from(&global, None).unwrap();
        assert_eq!(inherited.alias, "bedrock");
        assert!(!inherited.include_provider_block);
        let gb_from_flag = scaffold_from(&global, Some("grok-build")).unwrap();
        assert_eq!(gb_from_flag.alias, "grok_build");
        assert!(!gb_from_flag.include_provider_block);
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

    #[test]
    fn first_new_points_manifest_at_shared_schema() {
        let data = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("demo-app");
        let old_data = std::env::var_os("XDG_DATA_HOME");
        let old_share = std::env::var_os("LAZYHAND_SHARE_DIR");
        unsafe {
            std::env::set_var("XDG_DATA_HOME", data.path());
            std::env::remove_var("LAZYHAND_SHARE_DIR");
        }
        let result = create_project(&project, ProjectTemplate::Agent, None, false, false, false);
        unsafe {
            match old_data {
                Some(value) => std::env::set_var("XDG_DATA_HOME", value),
                None => std::env::remove_var("XDG_DATA_HOME"),
            }
            match old_share {
                Some(value) => std::env::set_var("LAZYHAND_SHARE_DIR", value),
                None => std::env::remove_var("LAZYHAND_SHARE_DIR"),
            }
        }
        result.unwrap();
        let manifest =
            std::fs::read_to_string(project.join("workflows/demo-app/manifest.yaml")).unwrap();
        let schema = data.path().join("lazyhand/schemas/manifest.schema.json");
        assert!(
            manifest.contains(&format!("$schema={}", schema.display())),
            "{manifest}"
        );
        assert!(schema.is_file());
    }

    #[test]
    fn evolve_workflow_render_sets_exact_name_and_allows_configured_aliases() {
        let mut global = UserConfig::default();
        global.defaults.provider = Some("openai".into());
        global.providers.insert(
            "openai".into(),
            lazyhand_providers::ProviderDef {
                kind: ProviderKind::OpenaiCompat,
                base_url: Some("https://api.openai.com/v1".into()),
                model: Some("gpt-4o-mini".into()),
                api_key: None,
                reasoning_effort: None,
                max_context_tokens: None,
                max_output_tokens: None,
                command: None,
                region: None,
                profile: None,
                role_arn: None,
                session_tags: Default::default(),
            },
        );
        global.providers.insert(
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
                region: None,
                profile: None,
                role_arn: None,
                session_tags: Default::default(),
            },
        );
        let files = render_evolve_workflow_files_with(&global, None).unwrap();
        assert!(
            files
                .iter()
                .all(|(rel, _)| rel != Path::new("lazyhand.toml"))
        );
        let manifest = &files
            .iter()
            .find(|(rel, _)| rel == Path::new("manifest.yaml"))
            .unwrap()
            .1;
        assert!(manifest.contains("name: evolve"), "{manifest}");
        assert!(manifest.contains("default: openai"), "{manifest}");
        assert!(manifest.contains("allow: [openai, grok]"), "{manifest}");
        assert!(
            manifest.contains("provider: [\"openai\", \"grok\"]"),
            "{manifest}"
        );
        let parsed: lazyhand_format::Manifest =
            lazyhand_format::yaml::parse_yaml(camino::Utf8Path::new("manifest.yaml"), manifest, 0)
                .unwrap();
        assert_eq!(parsed.name, "evolve");
        assert_eq!(parsed.providers.allow, vec!["openai", "grok"]);
    }
}
