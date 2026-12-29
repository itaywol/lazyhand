use std::io::{IsTerminal, Read};
use std::process::ExitCode;

use anyhow::{Result, bail};
use clap::Args;
use lazyhand_providers::{UserConfig, run_providers_doctor};
use lazyhand_secrets::{ChainSecretProvider, Secret, SecretName, StoredAt, store_secret};
use zeroize::Zeroize;

use crate::commands::init_lsp;
use crate::commands::presets::{PresetSpec, ProviderPreset};
use crate::runtime_setup::{host_chain, load_secrets_config};

#[derive(Args)]
pub(crate) struct InitArgs {
    /// Print the user-global config and which backend holds each key. Never prints secret values.
    #[arg(long)]
    pub(crate) show: bool,

    /// Never prompt. Requires enough flags to finish without reading a TTY.
    #[arg(long)]
    pub(crate) non_interactive: bool,

    /// Provider preset to save.
    #[arg(long, value_enum)]
    pub(crate) provider: Option<ProviderPreset>,

    /// Model name. Defaults to the preset's model.
    #[arg(long)]
    pub(crate) model: Option<String>,

    /// Provider base URL. Required for `openai-compat` when not prompting.
    #[arg(long)]
    pub(crate) base_url: Option<String>,

    /// Grok CLI binary. Defaults to `grok` on `PATH`.
    #[arg(long)]
    pub(crate) command: Option<String>,

    /// AWS region for `--provider bedrock`. Defaults to `us-east-1`.
    #[arg(long)]
    pub(crate) region: Option<String>,

    /// Optional AWS credential profile for `--provider bedrock`.
    #[arg(long)]
    pub(crate) profile: Option<String>,

    /// Assume this AWS IAM role for Bedrock inference.
    #[arg(long)]
    pub(crate) role_arn: Option<String>,

    /// Non-secret AWS STS session tag for --role-arn (repeatable).
    #[arg(long, value_name = "KEY=VALUE")]
    pub(crate) session_tag: Vec<String>,

    /// Read the API key from stdin. Secrets are never accepted as arguments.
    #[arg(long)]
    pub(crate) key_stdin: bool,
}

pub(crate) async fn execute(args: InitArgs) -> Result<ExitCode> {
    if args.show {
        print_show().await?;
        return Ok(ExitCode::SUCCESS);
    }

    let interactive = prompts_enabled(args.non_interactive || args.key_stdin);
    let preset = choose_preset(args.provider, interactive)?;
    let spec = preset.spec();
    reject_inapplicable_flags(preset, &spec, &args)?;
    let model = choose_model(spec.model, args.model.as_deref(), interactive)?;
    let base_url = if spec.kind.uses_base_url() {
        let url = choose_base_url(spec.base_url, args.base_url.as_deref(), interactive)?;
        require_http_url(&url)?;
        Some(url)
    } else {
        None
    };
    let command = if spec.kind.uses_command() {
        Some(choose_command(args.command.as_deref(), interactive)?)
    } else {
        None
    };
    let region = if spec.kind.uses_region() {
        Some(choose_region(
            spec.region,
            args.region.as_deref(),
            interactive,
        )?)
    } else {
        None
    };
    let profile = if spec.kind.uses_profile() {
        choose_profile(args.profile.as_deref(), interactive)?
    } else {
        None
    };

    let mut def = spec.provider_def(
        &model,
        base_url.as_deref(),
        command.as_deref(),
        region.as_deref(),
        profile.as_deref(),
    );
    def.role_arn = args.role_arn;
    for pair in args.session_tag {
        let Some((key, value)) = pair.split_once('=') else {
            bail!("--session-tag expects KEY=VALUE");
        };
        if def
            .session_tags
            .insert(key.to_owned(), value.to_owned())
            .is_some()
        {
            bail!("duplicate --session-tag key");
        }
    }
    def.validate().map_err(anyhow::Error::msg)?;

    let secrets = host_chain()?;
    if let Some(name) = spec.secret {
        ensure_secret(&secrets, name, args.key_stdin, interactive).await?;
    }
    if interactive {
        cliclack::outro("Saving the provider")?;
    }

    let path = UserConfig::save_global_provider(spec.alias, &def, spec.alias)
        .map_err(anyhow::Error::msg)?;
    println!(
        "Saved provider `{alias}` to {path}",
        alias = spec.alias,
        path = path.display()
    );

    if let Some(dir) = lazyhand_format::user_share_dir() {
        init_lsp::write_shared_assets(&dir)?;
        print_editor_hints(&dir);
    }

    let evolve_dir = crate::commands::evolve::install::install_default(Some(spec.alias))?;
    println!("Evolve workflow: {}", evolve_dir.display());
    if spec.kind.user_global_only()
        && let Some(path) = camino::Utf8Path::from_path(&evolve_dir)
        && let Ok(pkg) = lazyhand_format::WorkflowPackage::load(path)
        && pkg.manifest.providers.default.as_deref() != Some(spec.alias)
    {
        println!(
            "Existing Evolve kept its settings. Check providers.allow and judge.call in {path}/manifest.yaml, then select `{}` in the TUI or pass `--provider {}` to evolve.",
            spec.alias, spec.alias
        );
    }

    let code = verify_provider(spec.alias).await?;
    if interactive {
        crate::setup::offer_machine_setup();
    }
    println!("Next: lazyhand new my-workflows");
    Ok(code)
}

fn prompts_enabled(skip: bool) -> bool {
    !skip && std::io::stdin().is_terminal() && std::io::stderr().is_terminal()
}

fn choose_preset(explicit: Option<ProviderPreset>, interactive: bool) -> Result<ProviderPreset> {
    if let Some(preset) = explicit
        && !interactive
    {
        return Ok(preset);
    }
    let detected = lazyhand_providers::ProviderPreset::detect().map(Into::into);
    let initial = explicit.or(detected).unwrap_or(ProviderPreset::Openai);
    if !interactive {
        return explicit.or(detected).ok_or_else(|| {
            anyhow::anyhow!(
                "no provider selected. Pass --provider openai|openrouter|ollama|openai-compat|grok|bedrock|grok-build (no OPENAI_API_KEY, OPENROUTER_API_KEY, Ollama at 127.0.0.1:11434, or grok on PATH)"
            )
        });
    }
    cliclack::intro("lazyhand init")?;
    let preset = cliclack::select("Provider")
        .item(ProviderPreset::Openai, "OpenAI", "gpt-4o-mini")
        .item(
            ProviderPreset::Openrouter,
            "OpenRouter",
            "openai/gpt-4o-mini",
        )
        .item(ProviderPreset::Ollama, "Ollama", "local gpt-oss:20b")
        .item(
            ProviderPreset::OpenaiCompat,
            "OpenAI-compatible",
            "custom base URL",
        )
        .item(
            ProviderPreset::Grok,
            "Grok CLI",
            "legacy, unrestricted runs only",
        )
        .item(
            ProviderPreset::Bedrock,
            "AWS Bedrock",
            "us.xai.grok-4.7 · AWS billing",
        )
        .item(
            ProviderPreset::GrokBuild,
            "Grok Build",
            "grok-4.7 · subscription · Linux + Bubblewrap",
        )
        .initial_value(initial)
        .interact()?;
    Ok(preset)
}

fn choose_model(default_model: &str, explicit: Option<&str>, interactive: bool) -> Result<String> {
    if let Some(model) = explicit {
        if model.trim().is_empty() {
            bail!("--model is empty");
        }
        return Ok(model.to_string());
    }
    if !interactive {
        return Ok(default_model.to_string());
    }
    let model: String = cliclack::input("Model")
        .default_input(default_model)
        .interact()?;
    if model.trim().is_empty() {
        bail!("model is empty");
    }
    Ok(model)
}

fn choose_base_url(
    default_url: Option<&str>,
    explicit: Option<&str>,
    interactive: bool,
) -> Result<String> {
    if let Some(url) = explicit {
        return Ok(url.trim().trim_end_matches('/').to_string());
    }
    if let Some(url) = default_url {
        return Ok(url.to_string());
    }
    if !interactive {
        bail!("--base-url is required for --provider openai-compat");
    }
    let url: String = cliclack::input("Base URL")
        .default_input("https://api.openai.com/v1")
        .interact()?;
    Ok(url.trim().trim_end_matches('/').to_string())
}

fn require_http_url(url: &str) -> Result<()> {
    if url.starts_with("http://") || url.starts_with("https://") {
        Ok(())
    } else {
        bail!("base url `{url}` must start with http:// or https://")
    }
}

fn reject_inapplicable_flags(
    preset: ProviderPreset,
    spec: &PresetSpec,
    args: &InitArgs,
) -> Result<()> {
    let flag = preset.cli_name();
    if args.base_url.is_some() && !spec.kind.uses_base_url() {
        bail!("--base-url is not used by --provider {flag}");
    }
    if args.command.is_some() && !spec.kind.uses_command() {
        bail!("--command is only used by --provider grok");
    }
    if args.region.is_some() && !spec.kind.uses_region() {
        bail!("--region is only used by --provider bedrock");
    }
    if args.profile.is_some() && !spec.kind.uses_profile() {
        bail!("--profile is only used by --provider bedrock");
    }
    if (args.role_arn.is_some() || !args.session_tag.is_empty())
        && preset != ProviderPreset::Bedrock
    {
        bail!("--role-arn and --session-tag are only used by --provider bedrock");
    }
    if !args.session_tag.is_empty() && args.role_arn.is_none() {
        bail!("--session-tag requires --role-arn");
    }
    if args.key_stdin && spec.secret.is_none() {
        bail!("--key-stdin is not used by --provider {flag}");
    }
    Ok(())
}

fn choose_command(explicit: Option<&str>, interactive: bool) -> Result<String> {
    if let Some(command) = explicit {
        if command.trim().is_empty() {
            bail!("--command is empty");
        }
        return Ok(command.trim().to_string());
    }
    if !interactive {
        return Ok("grok".to_string());
    }
    let command: String = cliclack::input("Grok CLI command")
        .default_input("grok")
        .interact()?;
    if command.trim().is_empty() {
        bail!("command is empty");
    }
    Ok(command.trim().to_string())
}

fn choose_region(
    default_region: Option<&str>,
    explicit: Option<&str>,
    interactive: bool,
) -> Result<String> {
    if let Some(region) = explicit {
        let trimmed = region.trim();
        if trimmed.is_empty() {
            bail!("--region is empty");
        }
        return Ok(trimmed.to_string());
    }
    let default_region = default_region.unwrap_or("us-east-1");
    if !interactive {
        return Ok(default_region.to_string());
    }
    let region: String = cliclack::input("AWS region")
        .default_input(default_region)
        .interact()?;
    let trimmed = region.trim();
    if trimmed.is_empty() {
        bail!("region is empty");
    }
    Ok(trimmed.to_string())
}

fn choose_profile(explicit: Option<&str>, interactive: bool) -> Result<Option<String>> {
    if let Some(profile) = explicit {
        let trimmed = profile.trim();
        if trimmed.is_empty() {
            bail!("--profile is empty");
        }
        return Ok(Some(trimmed.to_string()));
    }
    if !interactive {
        return Ok(None);
    }
    let profile: String = cliclack::input("AWS profile (optional)")
        .placeholder("leave blank for default credential chain")
        .required(false)
        .interact()?;
    let trimmed = profile.trim();
    if trimmed.is_empty() {
        Ok(None)
    } else {
        Ok(Some(trimmed.to_string()))
    }
}

async fn ensure_secret(
    secrets: &ChainSecretProvider,
    name: &str,
    key_stdin: bool,
    interactive: bool,
) -> Result<()> {
    let secret_name = SecretName::new(name);
    if key_stdin {
        let secret = read_key_stdin()?;
        report_store(name, store_blocking(secret_name, secret).await?)?;
        return Ok(());
    }
    if let Some(backend) = secrets.locate(&secret_name).await {
        println!("Using {name} from {}", backend_label(&backend));
        return Ok(());
    }
    if !interactive {
        let backends = if load_secrets_config()?.uses_onepassword() {
            "the environment, 1Password, OS keychain, or credentials file"
        } else {
            "the environment, OS keychain, or credentials file"
        };
        bail!(
            "provider needs secret `{name}`, and it is not in {backends}. Pass --key-stdin or export {name}. Secrets are not accepted as arguments"
        );
    }
    let mut entered = cliclack::password(name.to_string()).mask('•').interact()?;
    if entered.trim().is_empty() {
        entered.zeroize();
        bail!("{name} is empty");
    }
    let secret = Secret::new(entered.trim());
    entered.zeroize();
    report_store(name, store_blocking(secret_name, secret).await?)?;
    Ok(())
}

async fn store_blocking(name: SecretName, secret: Secret) -> Result<StoredAt> {
    tokio::task::spawn_blocking(move || store_secret(&name, &secret))
        .await
        .map_err(|err| anyhow::anyhow!("secret store task failed: {err}"))?
        .map_err(|err| anyhow::anyhow!(err))
}

fn report_store(name: &str, stored: StoredAt) -> Result<()> {
    match stored {
        StoredAt::Keychain => println!("Saved {name} to the OS keychain."),
        StoredAt::File(path) => println!(
            "Saved {name} to {} (owner-only). The OS keychain is unavailable.",
            path.display()
        ),
    }
    Ok(())
}

fn read_key_stdin() -> Result<Secret> {
    let mut buf = String::new();
    std::io::stdin().read_to_string(&mut buf)?;
    let trimmed = buf.trim();
    if trimmed.is_empty() {
        buf.zeroize();
        bail!("--key-stdin was empty");
    }
    let secret = Secret::new(trimmed);
    buf.zeroize();
    Ok(secret)
}

fn print_editor_hints(dir: &std::path::Path) {
    println!("Editor:");
    println!("  Schemas and typings: {}", dir.display());
    println!(
        "  Shared schemas and typings live in this directory. `lazyhand new` points #:schema here; pass `--local-lsp` for per-repo files."
    );
    println!("  manifest.yaml uses a yaml-language-server modeline. lazyhand.toml uses #:schema.");
    println!("  Shell completions and editor settings are optional and default to no.");
}

async fn verify_provider(alias: &str) -> Result<ExitCode> {
    let cfg = UserConfig::load_global().map_err(anyhow::Error::msg)?;
    let mut only = UserConfig::default();
    let Some(def) = cfg.providers.get(alias).cloned() else {
        println!("verify: FAIL — provider `{alias}` was not saved");
        return Ok(ExitCode::FAILURE);
    };
    only.providers.insert(alias.to_string(), def);
    let secrets = host_chain()?;
    let report = run_providers_doctor(&only, &secrets).await;
    let Some(entry) = report.into_iter().next() else {
        println!("verify: FAIL — no provider to check");
        return Ok(ExitCode::FAILURE);
    };
    let status = if entry.ok { "PASS" } else { "FAIL" };
    println!("verify: {status} — {}", entry.detail.replace('\n', " — "));
    if entry.ok {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::FAILURE)
    }
}

async fn print_show() -> Result<()> {
    let path = UserConfig::default_config_path();
    let cfg = UserConfig::load_global().map_err(anyhow::Error::msg)?;
    match &path {
        Some(path) if path.is_file() => println!("config: {}", path.display()),
        Some(path) => {
            println!("No user config at {}", path.display());
            return Ok(());
        }
        None => {
            println!("No user config directory is available");
            return Ok(());
        }
    }
    match cfg.defaults.provider.as_deref() {
        Some(provider) if !provider.is_empty() => println!("defaults.provider: {provider}"),
        _ => println!("defaults.provider: (unset)"),
    }
    if cfg.providers.is_empty() {
        println!("No providers configured.");
        return Ok(());
    }
    let secrets = host_chain()?;
    for (alias, def) in &cfg.providers {
        println!("\n[providers.{alias}]");
        println!("  kind: {}", def.kind.as_str());
        if let Some(url) = &def.base_url {
            println!("  base_url: {url}");
        }
        if let Some(model) = &def.model {
            println!("  model: {model}");
        }
        if let Some(region) = &def.region {
            println!("  region: {region}");
        }
        if let Some(profile) = &def.profile {
            println!("  profile: {profile}");
        }
        if let Some(role) = &def.role_arn {
            println!("  role_arn: {role}");
        }
        for key in def.session_tags.keys() {
            println!("  session_tag: {key}");
        }
        if let Some(reasoning_effort) = &def.reasoning_effort {
            println!("  reasoning_effort: {reasoning_effort}");
        }
        if let Some(command) = &def.command {
            println!("  command: {command}");
        }
        if let Some(secret) = &def.api_key {
            let backend = secrets
                .locate(&SecretName::new(&secret.secret))
                .await
                .map(|id| backend_label(&id).to_string())
                .unwrap_or_else(|| "missing".to_string());
            println!("  api_key: {} ({backend})", secret.secret);
        }
    }
    Ok(())
}

fn backend_label(id: &str) -> &'static str {
    match id {
        "env" => "environment",
        "1password" => "1password",
        "keychain" => "os keychain",
        "file" => "credentials file",
        _ => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_args(provider: ProviderPreset) -> InitArgs {
        InitArgs {
            show: false,
            non_interactive: true,
            provider: Some(provider),
            model: None,
            base_url: None,
            command: None,
            region: None,
            profile: None,
            role_arn: None,
            session_tag: Vec::new(),
            key_stdin: false,
        }
    }

    #[test]
    fn preset_defaults_match_the_quickstart() {
        assert_eq!(ProviderPreset::Openai.spec().model, "gpt-4o-mini");
        assert_eq!(
            ProviderPreset::Openrouter.spec().model,
            "openai/gpt-4o-mini"
        );
        assert_eq!(ProviderPreset::Ollama.spec().model, "gpt-oss:20b");
        assert!(ProviderPreset::OpenaiCompat.spec().base_url.is_none());
        assert!(ProviderPreset::Grok.spec().base_url.is_none());
        assert!(ProviderPreset::Grok.spec().secret.is_none());
        assert_eq!(
            ProviderPreset::Openai.spec().kind,
            lazyhand_providers::ProviderKind::OpenaiCompat
        );
        assert_eq!(
            ProviderPreset::Grok.spec().kind,
            lazyhand_providers::ProviderKind::GrokCli
        );

        let bedrock = ProviderPreset::Bedrock.spec();
        assert_eq!(bedrock.alias, "bedrock");
        assert_eq!(bedrock.kind, lazyhand_providers::ProviderKind::Bedrock);
        assert_eq!(bedrock.model, "us.xai.grok-4.7");
        assert_eq!(bedrock.region, Some("us-east-1"));
        assert_eq!(bedrock.reasoning_effort, Some("medium"));
        assert!(bedrock.base_url.is_none());
        assert!(bedrock.secret.is_none());

        let grok_build = ProviderPreset::GrokBuild.spec();
        assert_eq!(grok_build.alias, "grok_build");
        assert_eq!(grok_build.kind, lazyhand_providers::ProviderKind::GrokBuild);
        assert_eq!(grok_build.model, "grok-4.7");
        assert_eq!(grok_build.region, None);
        assert_eq!(grok_build.reasoning_effort, Some("medium"));
        assert!(grok_build.base_url.is_none());
        assert!(grok_build.secret.is_none());
    }

    #[test]
    fn region_and_profile_are_only_accepted_for_bedrock_and_overrides_rejected() {
        let mut bedrock_args = empty_args(ProviderPreset::Bedrock);
        bedrock_args.region = Some("us-west-2".into());
        bedrock_args.profile = Some("work".into());
        reject_inapplicable_flags(
            ProviderPreset::Bedrock,
            &ProviderPreset::Bedrock.spec(),
            &bedrock_args,
        )
        .unwrap();

        for preset in [
            ProviderPreset::Openai,
            ProviderPreset::Openrouter,
            ProviderPreset::Ollama,
            ProviderPreset::OpenaiCompat,
            ProviderPreset::Grok,
            ProviderPreset::GrokBuild,
        ] {
            let mut region_args = empty_args(preset);
            region_args.region = Some("us-east-1".into());
            let err = reject_inapplicable_flags(preset, &preset.spec(), &region_args)
                .unwrap_err()
                .to_string();
            assert!(
                err.contains("--region is only used by --provider bedrock"),
                "{err}"
            );

            let mut profile_args = empty_args(preset);
            profile_args.profile = Some("work".into());
            let err = reject_inapplicable_flags(preset, &preset.spec(), &profile_args)
                .unwrap_err()
                .to_string();
            assert!(
                err.contains("--profile is only used by --provider bedrock"),
                "{err}"
            );
        }

        for preset in [ProviderPreset::Bedrock, ProviderPreset::GrokBuild] {
            let mut base_url_args = empty_args(preset);
            base_url_args.base_url = Some("https://example.test/v1".into());
            assert!(
                reject_inapplicable_flags(preset, &preset.spec(), &base_url_args)
                    .unwrap_err()
                    .to_string()
                    .contains("--base-url is not used")
            );

            let mut command_args = empty_args(preset);
            command_args.command = Some("/opt/grok".into());
            assert!(
                reject_inapplicable_flags(preset, &preset.spec(), &command_args)
                    .unwrap_err()
                    .to_string()
                    .contains("--command is only used by --provider grok")
            );

            let mut key_args = empty_args(preset);
            key_args.key_stdin = true;
            assert!(
                reject_inapplicable_flags(preset, &preset.spec(), &key_args)
                    .unwrap_err()
                    .to_string()
                    .contains("--key-stdin is not used")
            );
        }
    }
}
