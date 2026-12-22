use std::process::ExitCode;

use anyhow::Result;
use clap::{Args, Subcommand};
use lazyhand_providers::{UserConfig, run_providers_doctor};
use lazyhand_secrets::diagnose_onepassword;

use lazyhand_format::onepassword_provider_config;

use crate::runtime_setup::{host_secrets, load_secrets_config};

#[derive(Args)]
pub(crate) struct ProvidersArgs {
    #[command(subcommand)]
    pub(crate) command: ProvidersCommands,
}

#[derive(Subcommand)]
pub(crate) enum ProvidersCommands {
    /// Check every configured provider (key presence, reachability, Ollama models & WSL hints).
    Doctor,
}

pub(crate) async fn execute(args: ProvidersArgs) -> Result<ExitCode> {
    match args.command {
        ProvidersCommands::Doctor => doctor().await,
    }
}

async fn doctor() -> Result<ExitCode> {
    let cwd = std::env::current_dir().ok();
    let (cfg, loaded_paths) =
        UserConfig::load_with_defaults(cwd.as_deref()).map_err(|e| anyhow::anyhow!(e))?;

    if loaded_paths.is_empty() {
        println!("Config: using built-in defaults (no lazyhand.toml found)");
    } else {
        for p in &loaded_paths {
            println!("Config: {}", p.display());
        }
    }

    let secrets = host_secrets()?;
    let entries = run_providers_doctor(&cfg, secrets.as_ref()).await;
    for entry in entries {
        let status = if entry.ok {
            "OK"
        } else if entry.reachable {
            "FAILED"
        } else {
            "UNREACHABLE"
        };
        println!("\n[{}] ({:?}) — {}", entry.alias, entry.kind, status);
        if let Some(url) = &entry.base_url {
            println!("  base_url: {url}");
        }
        if let Some(model) = &entry.model {
            println!("  model:    {model}");
        }
        if let Some(sec_name) = &entry.api_key_secret {
            let present = entry.api_key_present.unwrap_or(false);
            println!(
                "  api_key:  secret `{sec_name}` ({})",
                if present { "present" } else { "MISSING" }
            );
        }
        if !entry.installed_models.is_empty() {
            println!("  models:   {}", entry.installed_models.join(", "));
        }
        for line in entry.detail.lines() {
            println!("  detail:   {line}");
        }
    }
    print_onepassword_doctor().await?;
    Ok(ExitCode::SUCCESS)
}

async fn print_onepassword_doctor() -> Result<()> {
    let cfg = load_secrets_config()?;
    if !cfg.uses_onepassword() {
        return Ok(());
    }
    let report = diagnose_onepassword(&onepassword_provider_config(&cfg.onepassword)).await;
    println!();
    for line in report.lines() {
        println!("{line}");
    }
    Ok(())
}
