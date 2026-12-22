use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use clap::{Args, ValueEnum};
use lazyhand_format::{DRAFTS_DIR, HARNESSES_DIR, RUNS_DIR, validate_harness_name};
use lazyhand_providers::{ProviderKind, UserConfig};

use crate::commands::check::{self, CheckArgs};
use crate::commands::init_lsp;
use crate::commands::presets::{kind_name, preset_for_alias, valid_alias};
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
        "harnesses/root/manifest.yaml",
        include_str!("../../templates/self-evolving-workflow/harnesses/root/manifest.yaml"),
    ),
    (
        "harnesses/root/harness.lua",
        include_str!("../../templates/self-evolving-workflow/harnesses/root/harness.lua"),
    ),
    (
        "harnesses/root/prompts/route.md",
        include_str!("../../templates/self-evolving-workflow/harnesses/root/prompts/route.md"),
    ),
    (
        "harnesses/root/prompts/explore.md",
        include_str!("../../templates/self-evolving-workflow/harnesses/root/prompts/explore.md"),
    ),
    (
        "harnesses/root/prompts/criteria.md",
        include_str!("../../templates/self-evolving-workflow/harnesses/root/prompts/criteria.md"),
    ),
    (
        "harnesses/root/prompts/evolve.md",
        include_str!("../../templates/self-evolving-workflow/harnesses/root/prompts/evolve.md"),
    ),
    (
        "harnesses/root/prompts/acceptance.md",
        include_str!("../../templates/self-evolving-workflow/harnesses/root/prompts/acceptance.md"),
    ),
    (
        "harnesses/root/tests/root.test.lua",
        include_str!("../../templates/self-evolving-workflow/harnesses/root/tests/root.test.lua"),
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
        "harnesses/root/manifest.yaml",
        include_str!("../../templates/bare/harnesses/root/manifest.yaml"),
    ),
    (
        "harnesses/root/harness.lua",
        include_str!("../../templates/bare/harnesses/root/harness.lua"),
    ),
    (
        "harnesses/root/tests/root.test.lua",
        include_str!("../../templates/bare/harnesses/root/tests/root.test.lua"),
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
        "harnesses/root/manifest.yaml",
        include_str!("../../templates/daemon/harnesses/root/manifest.yaml"),
    ),
    (
        "harnesses/root/harness.lua",
        include_str!("../../templates/daemon/harnesses/root/harness.lua"),
    ),
    (
        "harnesses/root/tests/root.test.lua",
        include_str!("../../templates/daemon/harnesses/root/tests/root.test.lua"),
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
        "harnesses/root/manifest.yaml",
        include_str!("../../templates/agent/harnesses/root/manifest.yaml"),
    ),
    (
        "harnesses/root/harness.lua",
        include_str!("../../templates/agent/harnesses/root/harness.lua"),
    ),
    (
        "harnesses/root/prompts/task.md",
        include_str!("../../templates/agent/harnesses/root/prompts/task.md"),
    ),
    (
        "harnesses/root/tests/root.test.lua",
        include_str!("../../templates/agent/harnesses/root/tests/root.test.lua"),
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
        "harnesses/root/manifest.yaml",
        include_str!("../../templates/judge/harnesses/root/manifest.yaml"),
    ),
    (
        "harnesses/root/harness.lua",
        include_str!("../../templates/judge/harnesses/root/harness.lua"),
    ),
    (
        "harnesses/root/prompts/judge.md",
        include_str!("../../templates/judge/harnesses/root/prompts/judge.md"),
    ),
    (
        "harnesses/root/tests/root.test.lua",
        include_str!("../../templates/judge/harnesses/root/tests/root.test.lua"),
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
        "harnesses/root/manifest.yaml",
        include_str!("../../templates/router/harnesses/root/manifest.yaml"),
    ),
    (
        "harnesses/root/harness.lua",
        include_str!("../../templates/router/harnesses/root/harness.lua"),
    ),
    (
        "harnesses/root/prompts/extract.md",
        include_str!("../../templates/router/harnesses/root/prompts/extract.md"),
    ),
    (
        "harnesses/root/prompts/route.md",
        include_str!("../../templates/router/harnesses/root/prompts/route.md"),
    ),
    (
        "harnesses/root/prompts/summarize.md",
        include_str!("../../templates/router/harnesses/root/prompts/summarize.md"),
    ),
    (
        "harnesses/root/tests/root.test.lua",
        include_str!("../../templates/router/harnesses/root/tests/root.test.lua"),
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
        "harnesses/root/manifest.yaml",
        include_str!("../../templates/pipeline/harnesses/root/manifest.yaml"),
    ),
    (
        "harnesses/root/harness.lua",
        include_str!("../../templates/pipeline/harnesses/root/harness.lua"),
    ),
    (
        "harnesses/root/prompts/extract.md",
        include_str!("../../templates/pipeline/harnesses/root/prompts/extract.md"),
    ),
    (
        "harnesses/root/tests/root.test.lua",
        include_str!("../../templates/pipeline/harnesses/root/tests/root.test.lua"),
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
        "harnesses/root/manifest.yaml",
        include_str!("../../templates/approval-gate/harnesses/root/manifest.yaml"),
    ),
    (
        "harnesses/root/harness.lua",
        include_str!("../../templates/approval-gate/harnesses/root/harness.lua"),
    ),
    (
        "harnesses/root/prompts/draft.md",
        include_str!("../../templates/approval-gate/harnesses/root/prompts/draft.md"),
    ),
    (
        "harnesses/root/tests/root.test.lua",
        include_str!("../../templates/approval-gate/harnesses/root/tests/root.test.lua"),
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
        "harnesses/root/manifest.yaml",
        include_str!("../../templates/map-reduce/harnesses/root/manifest.yaml"),
    ),
    (
        "harnesses/root/harness.lua",
        include_str!("../../templates/map-reduce/harnesses/root/harness.lua"),
    ),
    (
        "harnesses/root/data/alpha.txt",
        include_str!("../../templates/map-reduce/harnesses/root/data/alpha.txt"),
    ),
    (
        "harnesses/root/data/beta.txt",
        include_str!("../../templates/map-reduce/harnesses/root/data/beta.txt"),
    ),
    (
        "harnesses/root/prompts/summarize.md",
        include_str!("../../templates/map-reduce/harnesses/root/prompts/summarize.md"),
    ),
    (
        "harnesses/root/prompts/synthesize.md",
        include_str!("../../templates/map-reduce/harnesses/root/prompts/synthesize.md"),
    ),
    (
        "harnesses/root/tests/root.test.lua",
        include_str!("../../templates/map-reduce/harnesses/root/tests/root.test.lua"),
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
        "harnesses/root/manifest.yaml",
        include_str!("../../templates/diff-watch/harnesses/root/manifest.yaml"),
    ),
    (
        "harnesses/root/harness.lua",
        include_str!("../../templates/diff-watch/harnesses/root/harness.lua"),
    ),
    (
        "harnesses/root/prompts/summarize.md",
        include_str!("../../templates/diff-watch/harnesses/root/prompts/summarize.md"),
    ),
    (
        "harnesses/root/snapshot.txt",
        include_str!("../../templates/diff-watch/harnesses/root/snapshot.txt"),
    ),
    (
        "harnesses/root/state.txt",
        include_str!("../../templates/diff-watch/harnesses/root/state.txt"),
    ),
    (
        "harnesses/root/tests/root.test.lua",
        include_str!("../../templates/diff-watch/harnesses/root/tests/root.test.lua"),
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
        "harnesses/root/manifest.yaml",
        include_str!("../../templates/critic-loop/harnesses/root/manifest.yaml"),
    ),
    (
        "harnesses/root/harness.lua",
        include_str!("../../templates/critic-loop/harnesses/root/harness.lua"),
    ),
    (
        "harnesses/root/prompts/critique.md",
        include_str!("../../templates/critic-loop/harnesses/root/prompts/critique.md"),
    ),
    (
        "harnesses/root/prompts/draft.md",
        include_str!("../../templates/critic-loop/harnesses/root/prompts/draft.md"),
    ),
    (
        "harnesses/root/tests/root.test.lua",
        include_str!("../../templates/critic-loop/harnesses/root/tests/root.test.lua"),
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
        "harnesses/root/manifest.yaml",
        include_str!("../../templates/plan-execute-verify/harnesses/root/manifest.yaml"),
    ),
    (
        "harnesses/root/harness.lua",
        include_str!("../../templates/plan-execute-verify/harnesses/root/harness.lua"),
    ),
    (
        "harnesses/root/prompts/execute.md",
        include_str!("../../templates/plan-execute-verify/harnesses/root/prompts/execute.md"),
    ),
    (
        "harnesses/root/prompts/plan.md",
        include_str!("../../templates/plan-execute-verify/harnesses/root/prompts/plan.md"),
    ),
    (
        "harnesses/root/prompts/verify.md",
        include_str!("../../templates/plan-execute-verify/harnesses/root/prompts/verify.md"),
    ),
    (
        "harnesses/root/tests/root.test.lua",
        include_str!("../../templates/plan-execute-verify/harnesses/root/tests/root.test.lua"),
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
        "harnesses/root/manifest.yaml",
        include_str!("../../templates/best-of-n/harnesses/root/manifest.yaml"),
    ),
    (
        "harnesses/root/harness.lua",
        include_str!("../../templates/best-of-n/harnesses/root/harness.lua"),
    ),
    (
        "harnesses/root/prompts/candidate.md",
        include_str!("../../templates/best-of-n/harnesses/root/prompts/candidate.md"),
    ),
    (
        "harnesses/root/prompts/pick.md",
        include_str!("../../templates/best-of-n/harnesses/root/prompts/pick.md"),
    ),
    (
        "harnesses/root/tests/root.test.lua",
        include_str!("../../templates/best-of-n/harnesses/root/tests/root.test.lua"),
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
        "harnesses/root/manifest.yaml",
        include_str!("../../templates/council/harnesses/root/manifest.yaml"),
    ),
    (
        "harnesses/root/harness.lua",
        include_str!("../../templates/council/harnesses/root/harness.lua"),
    ),
    (
        "harnesses/root/prompts/member.md",
        include_str!("../../templates/council/harnesses/root/prompts/member.md"),
    ),
    (
        "harnesses/root/prompts/synthesize.md",
        include_str!("../../templates/council/harnesses/root/prompts/synthesize.md"),
    ),
    (
        "harnesses/root/tests/root.test.lua",
        include_str!("../../templates/council/harnesses/root/tests/root.test.lua"),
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
        "harnesses/root/manifest.yaml",
        include_str!("../../templates/guardrail/harnesses/root/manifest.yaml"),
    ),
    (
        "harnesses/root/harness.lua",
        include_str!("../../templates/guardrail/harnesses/root/harness.lua"),
    ),
    (
        "harnesses/root/prompts/policy.md",
        include_str!("../../templates/guardrail/harnesses/root/prompts/policy.md"),
    ),
    (
        "harnesses/root/prompts/propose.md",
        include_str!("../../templates/guardrail/harnesses/root/prompts/propose.md"),
    ),
    (
        "harnesses/root/tests/root.test.lua",
        include_str!("../../templates/guardrail/harnesses/root/tests/root.test.lua"),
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

struct Scaffold {
    alias: String,
    kind: ProviderKind,
    include_provider_block: bool,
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

pub(crate) async fn execute(args: NewArgs) -> Result<ExitCode> {
    let template = choose_template(args.template, prompts_enabled(args.non_interactive))?;
    let global = UserConfig::load_global().map_err(anyhow::Error::msg)?;
    let scaffold = scaffold_from(&global, args.provider.as_deref())?;
    if !scaffold.include_provider_block && !global.providers.contains_key(&scaffold.alias) {
        println!(
            "No [providers.{}] in the user config. Run `lazyhand init` before a live model call.",
            scaffold.alias
        );
    }

    let harness_name = harness_name_for_project(&args.dir)?;
    let harness_rel = PathBuf::from(HARNESSES_DIR).join(&harness_name);

    let mut planned = Vec::new();
    let sources = template_files(template);
    for &(rel, raw) in sources {
        let mut content = render_file(template, rel, raw, &scaffold);
        if rel == "lazyhand.toml" {
            content = crate::setup::schema::ensure_schema_header(&content, !args.no_lsp);
        }
        content = apply_harness_name(rel, content, &harness_name);
        planned.push((scaffold_rel(rel, &harness_name), content));
    }
    if !args.no_lsp {
        for (name, content) in init_lsp::lsp_files()? {
            planned.push((PathBuf::from(name), content));
        }
    }

    if !args.force {
        let conflicts: Vec<String> = planned
            .iter()
            .filter(|(rel, _)| args.dir.join(rel).exists())
            .map(|(rel, _)| rel.display().to_string())
            .collect();
        if !conflicts.is_empty() {
            bail!(
                "refusing to overwrite existing file(s) in `{}` (re-run with --force to overwrite):\n  {}",
                args.dir.display(),
                conflicts.join("\n  ")
            );
        }
    }

    std::fs::create_dir_all(&args.dir)
        .with_context(|| format!("failed to create `{}`", args.dir.display()))?;
    std::fs::create_dir_all(args.dir.join(&harness_rel))
        .with_context(|| format!("failed to create `{}`", harness_rel.display()))?;
    let dirs = match template {
        ProjectTemplate::SelfEvolvingWorkflow => &[DRAFTS_DIR, RUNS_DIR][..],
        _ => &[RUNS_DIR][..],
    };
    for dir in dirs {
        std::fs::create_dir_all(args.dir.join(dir))
            .with_context(|| format!("failed to create `{dir}/`"))?;
    }
    for (rel, content) in &planned {
        let dest = args.dir.join(rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&dest, content)
            .with_context(|| format!("failed to write `{}`", dest.display()))?;
    }

    println!(
        "Created {} project in `{}` (provider: {}, harness: {})",
        template_name(template),
        args.dir.display(),
        scaffold.alias,
        harness_name
    );

    let harness_dir = args.dir.join(&harness_rel);
    let check_code = check::execute(CheckArgs {
        dir: Some(harness_dir.clone()),
        watch: false,
        no_clear: false,
    })
    .await?;
    let test_code = test::execute(TestArgs {
        dir: Some(harness_dir),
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
            "minimal harness with a local daemon config",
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
    let kind = global
        .providers
        .get(&alias)
        .map(|def| def.kind)
        .or_else(|| known.map(|preset| preset.spec().kind))
        .unwrap_or(ProviderKind::Ollama);
    let spec = known.map(|preset| preset.spec());
    Ok(Scaffold {
        alias,
        kind,
        include_provider_block: !defined_globally && spec.is_some(),
        base_url: spec
            .as_ref()
            .and_then(|spec| spec.base_url)
            .unwrap_or("https://api.openai.com/v1")
            .to_string(),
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
        "lazyhand.toml" if scaffold.include_provider_block => {
            format!("{raw}\n{}", provider_block(scaffold))
        }
        _ => raw.to_string(),
    }
}

fn render_self_evolving_workflow(rel: &str, raw: &str, scaffold: &Scaffold) -> String {
    let api = scaffold.kind == ProviderKind::OpenaiCompat;
    match rel {
        "lazyhand.toml" if scaffold.include_provider_block && api => {
            replace_provider_block(raw, &provider_block(scaffold))
        }
        "lazyhand.toml" if !scaffold.include_provider_block => strip_provider_block(raw),
        rel if rel.ends_with("manifest.yaml") => apply_manifest(raw, scaffold, api),
        rel if rel.ends_with("harness.lua") && api => raw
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

fn apply_manifest(raw: &str, scaffold: &Scaffold, api: bool) -> String {
    let mut rendered = raw.replace("ollama", &scaffold.alias);
    if api {
        rendered = rendered
            .replace("max_agent_steps: 12", "max_agent_steps: 16")
            .replace("max_agent_tokens: 24576", "max_agent_tokens: 131072")
            .replace("max_context_tokens: 16384", "max_context_tokens: 65536")
            .replace("max_output_tokens: 4096", "max_output_tokens: 16384");
    }
    rendered
}

fn provider_block(scaffold: &Scaffold) -> String {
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

fn template_name(template: ProjectTemplate) -> &'static str {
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
    const PREFIX: &str = "harnesses/root/";
    if let Some(rest) = rel.strip_prefix(PREFIX) {
        PathBuf::from(HARNESSES_DIR).join(name).join(rest)
    } else {
        PathBuf::from(rel)
    }
}

fn apply_harness_name(rel: &str, content: String, name: &str) -> String {
    let mut content = content.replace("name: root", &format!("name: {name}"));
    if rel == "lazyhand.toml" && !content.contains("\ndefault = ") {
        content = content.replacen(
            "promote_to = \"harnesses\"",
            &format!("promote_to = \"harnesses\"\ndefault = \"{name}\""),
            1,
        );
    }
    if rel.ends_with("harness.lua") {
        content = content.replace("item.name ~= \"root\"", &format!("item.name ~= \"{name}\""));
    }
    if rel.ends_with(".test.lua") {
        content = content.replace("name = \"root\"", &format!("name = \"{name}\""));
        content = content.replace(
            &format!("path = \"{HARNESSES_DIR}/root\""),
            &format!("path = \"{HARNESSES_DIR}/{name}\""),
        );
    }
    content
}

fn harness_name_for_project(dir: &Path) -> Result<String> {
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
                "cannot derive a harness name from project path `{}`",
                dir.display()
            )
        })?;
    sanitize_harness_name(raw)
}

fn sanitize_harness_name(raw: &str) -> Result<String> {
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
    validate_harness_name(&out).map_err(|_| {
        anyhow::anyhow!(
            "cannot derive a valid harness name from `{raw}`; use letters, digits, `_`, or `-`"
        )
    })?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scaffold(alias: &str, kind: ProviderKind, include: bool) -> Scaffold {
        let preset = preset_for_alias(alias).unwrap().spec();
        Scaffold {
            alias: alias.to_string(),
            kind,
            include_provider_block: include,
            base_url: preset
                .base_url
                .unwrap_or("https://example.test/v1")
                .to_string(),
            model: preset.model.to_string(),
            secret: preset.secret.map(str::to_string),
            max_context_tokens: preset.max_context_tokens,
            max_output_tokens: preset.max_output_tokens,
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
            .find(|(rel, _)| *rel == "harnesses/root/manifest.yaml")
            .unwrap()
            .1;
        let harness_raw = SELF_EVOLVING_WORKFLOW_FILES
            .iter()
            .find(|(rel, _)| *rel == "harnesses/root/harness.lua")
            .unwrap()
            .1;

        let ollama = scaffold("ollama", ProviderKind::Ollama, true);
        let manifest =
            render_self_evolving_workflow("harnesses/root/manifest.yaml", manifest_raw, &ollama);
        assert!(
            manifest.starts_with("# yaml-language-server: $schema=../../manifest.schema.json\n")
        );
        assert!(manifest.contains("default: ollama"));
        let parsed: lazyhand_format::Manifest =
            lazyhand_format::yaml::parse_yaml(camino::Utf8Path::new("manifest.yaml"), &manifest, 0)
                .unwrap();
        assert_eq!(parsed.limits.max_agent_steps, 12);

        let openai = scaffold("openai", ProviderKind::OpenaiCompat, true);
        let rendered_toml = render_self_evolving_workflow("lazyhand.toml", toml_raw, &openai);
        assert!(rendered_toml.contains("[providers.openai]"));
        assert!(rendered_toml.contains("kind = \"openai_compat\""));
        assert!(rendered_toml.contains("OPENAI_API_KEY"));
        assert!(!rendered_toml.contains("[providers.ollama]"));
        let rendered_manifest =
            render_self_evolving_workflow("harnesses/root/manifest.yaml", manifest_raw, &openai);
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
        let harness =
            render_self_evolving_workflow("harnesses/root/harness.lua", harness_raw, &openai);
        assert!(harness.contains("EVOLVE_MAX_TOKENS = 65536"));
        assert!(harness.contains("REPAIR_MAX_TOKENS = 49152"));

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
    }

    #[test]
    fn project_names_sanitize_to_valid_harness_names() {
        assert_eq!(
            sanitize_harness_name("my-workflows").unwrap(),
            "my-workflows"
        );
        assert_eq!(sanitize_harness_name("My Project").unwrap(), "My-Project");
        assert_eq!(sanitize_harness_name("a__b").unwrap(), "a__b");
        assert_eq!(sanitize_harness_name("café").unwrap(), "caf");
        assert_eq!(sanitize_harness_name("root").unwrap(), "root");
        let hebrew = sanitize_harness_name("שלום").unwrap_err().to_string();
        assert!(
            hebrew.contains("cannot derive a valid harness name"),
            "{hebrew}"
        );
        let err = sanitize_harness_name("!!!").unwrap_err().to_string();
        assert!(err.contains("cannot derive a valid harness name"), "{err}");
        assert!(err.contains("!!!"), "{err}");
    }
}
