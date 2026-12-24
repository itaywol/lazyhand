use std::io::{IsTerminal, Read};
use std::net::{SocketAddr, TcpStream};
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Result, bail};
use clap::Args;
use lazyhand_providers::{ProviderKind, UserConfig, run_providers_doctor};
use lazyhand_secrets::{ChainSecretProvider, Secret, SecretName, StoredAt, store_secret};
use zeroize::Zeroize;

use crate::commands::init_lsp;
use crate::commands::presets::{PresetSpec, ProviderPreset, kind_name, provider_def};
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
    reject_inapplicable_flags(&spec, &args)?;
    let model = choose_model(spec.model, args.model.as_deref(), interactive)?;
    let base_url = if uses_base_url(spec.kind) {
        let url = choose_base_url(spec.base_url, args.base_url.as_deref(), interactive)?;
        require_http_url(&url)?;
        Some(url)
    } else {
        None
    };
    let command = if uses_command(spec.kind) {
        Some(choose_command(args.command.as_deref(), interactive)?)
    } else {
        None
    };

    let secrets = host_chain()?;
    if let Some(name) = spec.secret {
        ensure_secret(&secrets, name, args.key_stdin, interactive).await?;
    }
    if interactive {
        cliclack::outro("Saving the provider")?;
    }

    let def = provider_def(&spec, &model, base_url.as_deref(), command.as_deref());
    let path = UserConfig::save_global_provider(spec.alias, &def, spec.alias)
        .map_err(anyhow::Error::msg)?;
    println!(
        "Saved provider `{alias}` to {path}",
        alias = spec.alias,
        path = path.display()
    );

    if let Some(dir) = lazyhand_secrets::user_config_dir() {
        write_editor_files(&dir)?;
        print_editor_hints(&dir);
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
    let detected = detect_preset();
    let initial = explicit.or(detected).unwrap_or(ProviderPreset::Openai);
    if !interactive {
        return explicit.or(detected).ok_or_else(|| {
            anyhow::anyhow!(
                "no provider selected. Pass --provider openai|openrouter|ollama|openai-compat|grok (no OPENAI_API_KEY, OPENROUTER_API_KEY, Ollama at 127.0.0.1:11434, or grok on PATH)"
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
        .item(ProviderPreset::Grok, "Grok CLI", "local grok login")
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

fn uses_base_url(kind: ProviderKind) -> bool {
    kind != ProviderKind::GrokCli
}

fn uses_command(kind: ProviderKind) -> bool {
    kind == ProviderKind::GrokCli
}

fn reject_inapplicable_flags(spec: &PresetSpec, args: &InitArgs) -> Result<()> {
    if args.base_url.is_some() && !uses_base_url(spec.kind) {
        bail!("--base-url is not used by --provider grok");
    }
    if args.command.is_some() && !uses_command(spec.kind) {
        bail!("--command is only used by --provider grok");
    }
    if args.key_stdin && spec.secret.is_none() {
        bail!("--key-stdin is not used by --provider {}", spec.alias);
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

fn detect_preset() -> Option<ProviderPreset> {
    if env_set("OPENAI_API_KEY") {
        return Some(ProviderPreset::Openai);
    }
    if env_set("OPENROUTER_API_KEY") {
        return Some(ProviderPreset::Openrouter);
    }
    if ollama_port_open() {
        return Some(ProviderPreset::Ollama);
    }
    if which::which("grok").is_ok() {
        return Some(ProviderPreset::Grok);
    }
    None
}

fn env_set(name: &str) -> bool {
    std::env::var(name).is_ok_and(|value| !value.trim().is_empty())
}

fn ollama_port_open() -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], 11434));
    TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok()
}

fn write_editor_files(dir: &std::path::Path) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    for (name, content) in init_lsp::user_editor_files()? {
        std::fs::write(dir.join(name), content)?;
    }
    Ok(())
}

fn print_editor_hints(dir: &std::path::Path) {
    println!("Editor:");
    println!("  Schemas and typings: {}", dir.display());
    println!(
        "  `lazyhand new` writes manifest.schema.json, lazyhand.toml.schema.json, lazyhand.d.lua, and .luarc.json into the project."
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
        println!("  kind: {}", kind_name(def.kind));
        if let Some(url) = &def.base_url {
            println!("  base_url: {url}");
        }
        if let Some(model) = &def.model {
            println!("  model: {model}");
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
    }
}
