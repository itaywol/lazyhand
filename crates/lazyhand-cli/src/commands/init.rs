use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use clap::{Args, ValueEnum};
use lazyhand_format::{DRAFTS_DIR, RUNS_DIR};

use crate::commands::init_lsp;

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

const OPENAI_COMPAT_PROVIDER_BLOCK: &str = r#"[providers.openai-compat]
kind = "openai_compat"
base_url = "https://api.openai.com/v1"
model = "gpt-4o-mini"
api_key = { secret = "OPENAI_API_KEY" }
max_context_tokens = 128000
max_output_tokens = 16384
"#;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub(crate) enum StarterProvider {
    #[default]
    Ollama,
    #[value(name = "openai-compat", alias = "openai_compat", alias = "openai")]
    OpenaiCompat,
}

impl StarterProvider {
    fn alias(self) -> &'static str {
        match self {
            StarterProvider::Ollama => "ollama",
            StarterProvider::OpenaiCompat => "openai-compat",
        }
    }
}

#[derive(Args)]
pub(crate) struct InitArgs {
    /// Directory to initialize (defaults to the current directory).
    #[arg(default_value = ".")]
    pub(crate) dir: PathBuf,

    /// Model provider preset for lazyhand.toml and manifest.yaml.
    #[arg(long, value_enum, default_value_t = StarterProvider::Ollama)]
    pub(crate) provider: StarterProvider,

    /// Overwrite existing files.
    #[arg(long)]
    pub(crate) force: bool,

    /// Skip writing LuaLS typings and manifest.schema.json into the root harness.
    #[arg(long)]
    pub(crate) no_lsp: bool,
}

pub(crate) fn execute(args: InitArgs) -> Result<ExitCode> {
    let mut planned = Vec::with_capacity(STARTER_FILES.len() + 3);
    for &(rel, raw) in STARTER_FILES {
        let content = render_template(rel, raw, args.provider);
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
    for dir in [DRAFTS_DIR, RUNS_DIR] {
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

    print_next_steps(&args.dir, args.provider);
    Ok(ExitCode::SUCCESS)
}

fn render_template(rel: &str, raw: &str, provider: StarterProvider) -> String {
    match (rel, provider) {
        (_, StarterProvider::Ollama) => raw.to_string(),
        ("lazyhand.toml", StarterProvider::OpenaiCompat) => {
            let head = raw
                .find("[providers.ollama]")
                .map(|idx| &raw[..idx])
                .unwrap_or("");
            let tail = raw
                .find("\n# Optional:")
                .map(|idx| &raw[idx..])
                .unwrap_or("");
            format!("{head}{OPENAI_COMPAT_PROVIDER_BLOCK}{tail}")
        }
        ("manifest.yaml", StarterProvider::OpenaiCompat) => raw
            .replace("ollama", provider.alias())
            .replace("max_agent_steps: 12", "max_agent_steps: 16")
            .replace("max_agent_tokens: 24576", "max_agent_tokens: 131072")
            .replace("max_context_tokens: 16384", "max_context_tokens: 65536")
            .replace("max_output_tokens: 4096", "max_output_tokens: 16384"),
        ("harness.lua", StarterProvider::OpenaiCompat) => raw
            .replace(
                "reference.provider = \"ollama\"",
                "reference.provider = \"openai-compat\"",
            )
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

fn print_next_steps(dir: &Path, provider: StarterProvider) {
    println!(
        "Initialized lazyhand workspace in `{}` (provider: {})",
        dir.display(),
        provider.alias()
    );
    if provider == StarterProvider::OpenaiCompat {
        println!("Set OPENAI_API_KEY in your environment before running.");
    }
    println!("\nNext steps:");
    if dir == Path::new(".") {
        println!("  1. lazyhand check && lazyhand test");
    } else {
        println!(
            "  1. cd {} && lazyhand check && lazyhand test",
            dir.display()
        );
    }
    println!("  2. lazyhand run \"check git status\"");
    println!("  3. lazyhand harness promote <name>");
    println!("  4. lazyhand run <name>");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_presets_produce_valid_toml_and_manifest() {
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

        for provider in [StarterProvider::Ollama, StarterProvider::OpenaiCompat] {
            let tmp = tempfile::tempdir().unwrap();
            let rendered_toml = render_template("lazyhand.toml", toml_raw, provider);
            std::fs::write(tmp.path().join("lazyhand.toml"), &rendered_toml).unwrap();
            let (cfg, _) =
                lazyhand_providers::UserConfig::load_with_defaults(Some(tmp.path())).unwrap();
            assert!(cfg.providers.contains_key(provider.alias()));
            assert!(rendered_toml.contains("[workspace]"));
            assert!(rendered_toml.contains("[approvals]"));
            assert!(rendered_toml.contains("channel = \"terminal\""));
            assert!(rendered_toml.contains("# [mcp.github]"));
            let ws = lazyhand_format::Workspace::at(
                camino::Utf8Path::from_path(tmp.path()).expect("utf-8 temp path"),
            );
            assert_eq!(
                ws.approvals().unwrap().channel,
                Some(lazyhand_format::ApprovalChannelSetting::Terminal)
            );

            let rendered_manifest = render_template("manifest.yaml", manifest_raw, provider);
            assert!(rendered_manifest.contains(&format!("default: {}", provider.alias())));
            assert!(rendered_manifest.contains(&format!("allow: [{}]", provider.alias())));
            let parsed: lazyhand_format::Manifest = lazyhand_format::yaml::parse_yaml(
                camino::Utf8Path::new("manifest.yaml"),
                &rendered_manifest,
                0,
            )
            .unwrap();
            let rendered_harness = render_template("harness.lua", harness_raw, provider);
            assert!(
                rendered_harness
                    .contains(&format!("reference.provider = \"{}\"", provider.alias()))
            );
            match provider {
                StarterProvider::Ollama => {
                    assert_eq!(parsed.limits.max_agent_steps, 12);
                    assert_eq!(parsed.limits.max_agent_tokens, 24_576);
                    assert_eq!(parsed.limits.max_context_tokens, 16_384);
                    assert_eq!(parsed.limits.max_output_tokens, 4_096);
                    assert!(rendered_harness.contains("EVOLVE_MAX_TOKENS = 20480"));
                    assert!(rendered_harness.contains("REPAIR_MAX_TOKENS = 16384"));
                }
                StarterProvider::OpenaiCompat => {
                    assert_eq!(parsed.limits.max_agent_steps, 16);
                    assert_eq!(parsed.limits.max_agent_tokens, 131_072);
                    assert_eq!(parsed.limits.max_context_tokens, 65_536);
                    assert_eq!(parsed.limits.max_output_tokens, 16_384);
                    assert!(rendered_harness.contains("EVOLVE_MAX_TOKENS = 65536"));
                    assert!(rendered_harness.contains("REPAIR_MAX_TOKENS = 49152"));
                }
            }
        }
    }
}
