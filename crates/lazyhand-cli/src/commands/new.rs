use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use clap::{Args, ValueEnum};
use lazyhand_format::{DRAFTS_DIR, RUNS_DIR};
use lazyhand_providers::{ProviderKind, UserConfig};

use crate::commands::check::{self, CheckArgs};
use crate::commands::init_lsp;
use crate::commands::presets::{kind_name, preset_for_alias, valid_alias};
use crate::commands::test::{self, TestArgs};

const STARTER_FILES: &[(&str, &str)] = &[
    (
        "lazyhand.toml",
        include_str!("../../templates/starter/lazyhand.toml"),
    ),
    (
        ".gitignore",
        include_str!("../../templates/starter/.gitignore"),
    ),
    (
        "README.md",
        include_str!("../../templates/starter/README.md"),
    ),
    (
        "manifest.yaml",
        include_str!("../../templates/starter/manifest.yaml"),
    ),
    (
        "harness.lua",
        include_str!("../../templates/starter/harness.lua"),
    ),
    (
        "prompts/route.md",
        include_str!("../../templates/starter/prompts/route.md"),
    ),
    (
        "prompts/explore.md",
        include_str!("../../templates/starter/prompts/explore.md"),
    ),
    (
        "prompts/criteria.md",
        include_str!("../../templates/starter/prompts/criteria.md"),
    ),
    (
        "prompts/evolve.md",
        include_str!("../../templates/starter/prompts/evolve.md"),
    ),
    (
        "prompts/acceptance.md",
        include_str!("../../templates/starter/prompts/acceptance.md"),
    ),
    (
        "tests/root.test.lua",
        include_str!("../../templates/starter/tests/root.test.lua"),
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
        "manifest.yaml",
        include_str!("../../templates/bare/manifest.yaml"),
    ),
    (
        "harness.lua",
        include_str!("../../templates/bare/harness.lua"),
    ),
    (
        "tests/root.test.lua",
        include_str!("../../templates/bare/tests/root.test.lua"),
    ),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(crate) enum ProjectTemplate {
    Starter,
    Bare,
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

    /// Project template. When omitted on a TTY, prompts; otherwise `starter`.
    #[arg(long, value_enum)]
    pub(crate) template: Option<ProjectTemplate>,

    /// Provider alias for manifest.yaml. Defaults to the user config's `[defaults].provider`, then `ollama`.
    #[arg(long)]
    pub(crate) provider: Option<String>,

    /// Overwrite existing files.
    #[arg(long)]
    pub(crate) force: bool,

    /// Skip writing LuaLS typings and manifest.schema.json.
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

    let mut planned = Vec::new();
    let sources = match template {
        ProjectTemplate::Starter => STARTER_FILES,
        ProjectTemplate::Bare => BARE_FILES,
    };
    for &(rel, raw) in sources {
        let mut content = render_file(template, rel, raw, &scaffold);
        if rel == "lazyhand.toml" {
            content = crate::setup::schema::ensure_schema_header(&content, !args.no_lsp);
        }
        planned.push((PathBuf::from(rel), content));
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
    let dirs = match template {
        ProjectTemplate::Starter => &[DRAFTS_DIR, RUNS_DIR][..],
        ProjectTemplate::Bare => &[RUNS_DIR][..],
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
        "Created {} project in `{}` (provider: {})",
        template_name(template),
        args.dir.display(),
        scaffold.alias
    );

    let check_code = check::execute(CheckArgs {
        dir: Some(args.dir.clone()),
        watch: false,
        no_clear: false,
    })
    .await?;
    let test_code = test::execute(TestArgs {
        dir: Some(args.dir.clone()),
    })
    .await?;
    let failed = check_code != ExitCode::SUCCESS || test_code != ExitCode::SUCCESS;
    if !failed {
        println!("Ready: {}", ready_command(&args.dir));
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
        return Ok(ProjectTemplate::Starter);
    }
    cliclack::intro("lazyhand new")?;
    let template = cliclack::select("Template")
        .item(
            ProjectTemplate::Starter,
            "Starter",
            "route, explore, and draft workflows",
        )
        .item(ProjectTemplate::Bare, "Bare", "one task in, one result out")
        .initial_value(ProjectTemplate::Starter)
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
        ProjectTemplate::Bare => render_bare(rel, raw, scaffold),
        ProjectTemplate::Starter => render_starter(rel, raw, scaffold),
    }
}

fn render_bare(rel: &str, raw: &str, scaffold: &Scaffold) -> String {
    match rel {
        "manifest.yaml" => raw.replace("__PROVIDER__", &scaffold.alias),
        "lazyhand.toml" if scaffold.include_provider_block => {
            format!("{raw}\n{}", provider_block(scaffold))
        }
        _ => raw.to_string(),
    }
}

fn render_starter(rel: &str, raw: &str, scaffold: &Scaffold) -> String {
    let api = scaffold.kind == ProviderKind::OpenaiCompat;
    match rel {
        "lazyhand.toml" if scaffold.include_provider_block && api => {
            replace_provider_block(raw, &provider_block(scaffold))
        }
        "lazyhand.toml" if !scaffold.include_provider_block => strip_provider_block(raw),
        "manifest.yaml" => apply_manifest(raw, scaffold, api),
        "harness.lua" if api => raw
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

fn template_name(template: ProjectTemplate) -> &'static str {
    match template {
        ProjectTemplate::Starter => "starter",
        ProjectTemplate::Bare => "bare",
    }
}

fn ready_command(dir: &Path) -> String {
    let run = "lazyhand run \"check git status\"";
    if dir == Path::new(".") {
        run.to_string()
    } else {
        format!("cd {} && {run}", dir.display())
    }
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
    fn starter_presets_render_manifest_limits_and_can_omit_a_global_provider() {
        let toml_raw = STARTER_FILES
            .iter()
            .find(|(rel, _)| *rel == "lazyhand.toml")
            .unwrap()
            .1;
        let manifest_raw = STARTER_FILES
            .iter()
            .find(|(rel, _)| *rel == "manifest.yaml")
            .unwrap()
            .1;
        let harness_raw = STARTER_FILES
            .iter()
            .find(|(rel, _)| *rel == "harness.lua")
            .unwrap()
            .1;

        let ollama = scaffold("ollama", ProviderKind::Ollama, true);
        let manifest = render_starter("manifest.yaml", manifest_raw, &ollama);
        assert!(manifest.starts_with("# yaml-language-server: $schema=./manifest.schema.json\n"));
        assert!(manifest.contains("default: ollama"));
        let parsed: lazyhand_format::Manifest =
            lazyhand_format::yaml::parse_yaml(camino::Utf8Path::new("manifest.yaml"), &manifest, 0)
                .unwrap();
        assert_eq!(parsed.limits.max_agent_steps, 12);

        let openai = scaffold("openai", ProviderKind::OpenaiCompat, true);
        let rendered_toml = render_starter("lazyhand.toml", toml_raw, &openai);
        assert!(rendered_toml.contains("[providers.openai]"));
        assert!(rendered_toml.contains("kind = \"openai_compat\""));
        assert!(rendered_toml.contains("OPENAI_API_KEY"));
        assert!(!rendered_toml.contains("[providers.ollama]"));
        let rendered_manifest = render_starter("manifest.yaml", manifest_raw, &openai);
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
        let harness = render_starter("harness.lua", harness_raw, &openai);
        assert!(harness.contains("EVOLVE_MAX_TOKENS = 65536"));
        assert!(harness.contains("REPAIR_MAX_TOKENS = 49152"));

        let omitted = scaffold("openai", ProviderKind::OpenaiCompat, false);
        let stripped = render_starter("lazyhand.toml", toml_raw, &omitted);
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
}
