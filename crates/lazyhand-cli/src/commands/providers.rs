use std::path::Path;
use std::process::ExitCode;

use anyhow::Result;
use clap::{Args, Subcommand};
use lazyhand_providers::{
    UserConfig, collect_config_hints, format_config_hints, run_providers_doctor,
};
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

pub(crate) async fn doctor_report(
    cwd: Option<&Path>,
) -> Result<(String, Vec<lazyhand_providers::DoctorEntry>)> {
    let (cfg, loaded_paths) =
        UserConfig::load_with_defaults(cwd).map_err(|e| anyhow::anyhow!(e))?;

    let mut out = String::new();
    if loaded_paths.is_empty() {
        out.push_str("Config: using built-in defaults (no lazyhand.toml found)\n");
    } else {
        for p in &loaded_paths {
            out.push_str(&format!("Config: {}\n", p.display()));
        }
    }

    let secrets = host_secrets()?;
    let entries = run_providers_doctor(&cfg, secrets.as_ref()).await;
    for entry in &entries {
        let status = if entry.kind.user_global_only() {
            if entry.ok && cfg.providers[&entry.alias].role_arn.is_some() {
                "SOURCE AUTH OK · role and inference untested"
            } else if entry.ok {
                "AUTH OK · inference untested"
            } else {
                "SETUP REQUIRED"
            }
        } else if entry.ok {
            "OK"
        } else if entry.reachable {
            "FAILED"
        } else {
            "UNREACHABLE"
        };
        out.push_str(&format!(
            "\n[{}] ({:?}) — {}\n",
            entry.alias, entry.kind, status
        ));
        if entry.kind == lazyhand_providers::ProviderKind::GrokCli && entry.ok {
            out.push_str(
                "  Legacy CLI login only. For Evolve use isolated grok_build or an API provider.\n",
            );
        }
        if let Some(url) = &entry.base_url {
            out.push_str(&format!("  base_url: {url}\n"));
        }
        if let Some(model) = &entry.model {
            out.push_str(&format!("  model:    {model}\n"));
        }
        if let Some(sec_name) = &entry.api_key_secret {
            let present = entry.api_key_present.unwrap_or(false);
            out.push_str(&format!(
                "  api_key:  secret `{sec_name}` ({})\n",
                if present { "present" } else { "MISSING" }
            ));
        }
        if !entry.installed_models.is_empty() {
            out.push_str(&format!(
                "  models:   {}\n",
                entry.installed_models.join(", ")
            ));
        }
        for line in entry.detail.lines() {
            out.push_str(&format!("  detail:   {line}\n"));
        }
    }
    let hints = collect_config_hints(&cfg);
    if !hints.is_empty() {
        out.push('\n');
        out.push_str(&format_config_hints(&hints));
    }
    if let Some(extra) = onepassword_doctor_text().await? {
        out.push('\n');
        out.push_str(&extra);
        if !extra.ends_with('\n') {
            out.push('\n');
        }
    }
    Ok((out, entries))
}

async fn doctor() -> Result<ExitCode> {
    let cwd = std::env::current_dir().ok();
    let (report, _) = doctor_report(cwd.as_deref()).await?;
    print!("{report}");
    Ok(ExitCode::SUCCESS)
}

async fn onepassword_doctor_text() -> Result<Option<String>> {
    let cfg = load_secrets_config()?;
    if !cfg.uses_onepassword() {
        return Ok(None);
    }
    let report = diagnose_onepassword(&onepassword_provider_config(&cfg.onepassword)).await;
    Ok(Some(report.lines().join("\n")))
}
