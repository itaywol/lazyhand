use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};

use anyhow::{Context, Result};
use lazyhand_format::{
    ApprovalChannelSetting, HarnessPackage, OnePasswordSecretsConfig, SecretsConfig, Workspace,
    secrets_from_toml,
};
use lazyhand_policy::{
    ApprovalChannel, AutoChannel, ScriptedChannel, TerminalChannel, UnavailableTerminalChannel,
};
use lazyhand_providers::{ProviderRegistry, UserConfig};
use lazyhand_secrets::{
    ChainSecretProvider, DEFAULT_OP_BIN, DEFAULT_OP_FIELD, OnePasswordProviderConfig,
    SecretChainPlan, SecretProvider, user_config_path,
};
use tokio_util::sync::CancellationToken;

pub(crate) const NON_TTY_TERMINAL_NOTE: &str =
    "approvals.channel is \"terminal\" but stdin/stdout is not a TTY; denying approvals";
pub(crate) const TELEGRAM_HEADLESS_NOTE: &str =
    "terminal is not attached; approval requests go to Telegram";

pub(crate) struct ResolvedApprovalChannel {
    /// `None` leaves the manifest channels in effect.
    pub(crate) channel: Option<Arc<dyn ApprovalChannel>>,
    pub(crate) note: Option<&'static str>,
}

/// `--approve` wins over `[approvals].channel`. When neither is set, manifest channels apply.
/// `script_base` is the workspace root used for a relative script path in `lazyhand.toml`.
/// `telegram` keeps a terminal leg when stdin is not a TTY so a Telegram companion can answer.
pub(crate) fn resolve_run_approval_channel(
    cli: Option<&str>,
    configured: Option<&ApprovalChannelSetting>,
    stdio_is_tty: bool,
    script_base: &Path,
    telegram: bool,
) -> Result<ResolvedApprovalChannel> {
    if let Some(mode) = cli {
        return Ok(ResolvedApprovalChannel {
            channel: Some(parse_approval_channel(mode)?),
            note: None,
        });
    }
    match (configured, stdio_is_tty, telegram) {
        (Some(ApprovalChannelSetting::Terminal), true, _) => Ok(ResolvedApprovalChannel {
            channel: Some(Arc::new(TerminalChannel::default())),
            note: None,
        }),
        (Some(ApprovalChannelSetting::Terminal), false, true) => Ok(ResolvedApprovalChannel {
            channel: Some(Arc::new(UnavailableTerminalChannel::new("terminal"))),
            note: Some(TELEGRAM_HEADLESS_NOTE),
        }),
        (Some(ApprovalChannelSetting::Terminal), false, false) => Ok(ResolvedApprovalChannel {
            channel: Some(Arc::new(AutoChannel::deny())),
            note: Some(NON_TTY_TERMINAL_NOTE),
        }),
        (Some(ApprovalChannelSetting::Deny), _, _) => Ok(ResolvedApprovalChannel {
            channel: Some(Arc::new(AutoChannel::deny())),
            note: None,
        }),
        (Some(ApprovalChannelSetting::Script(path)), _, _) => {
            let script = config_script_path(script_base, path);
            let channel =
                ScriptedChannel::from_file(&script).map_err(|err| anyhow::anyhow!(err))?;
            Ok(ResolvedApprovalChannel {
                channel: Some(Arc::new(channel)),
                note: None,
            })
        }
        (None, _, _) => Ok(ResolvedApprovalChannel {
            channel: None,
            note: None,
        }),
    }
}

fn config_script_path(base: &Path, script: &str) -> PathBuf {
    let path = Path::new(script);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    }
}

pub(crate) fn parse_approval_channel(spec: &str) -> Result<Arc<dyn ApprovalChannel>> {
    match spec.trim() {
        "deny" => Ok(Arc::new(AutoChannel::deny())),
        "allow" => Ok(Arc::new(AutoChannel::allow())),
        "terminal" => Ok(Arc::new(TerminalChannel::default())),
        path_str => {
            let ch =
                ScriptedChannel::from_file(Path::new(path_str)).map_err(|e| anyhow::anyhow!(e))?;
            Ok(Arc::new(ch))
        }
    }
}

pub(crate) fn load_secrets_config() -> Result<SecretsConfig> {
    let user_path = user_config_path();
    let mut selected = match user_path.as_ref() {
        Some(path) => read_secrets_file(path)?,
        None => None,
    };
    if let Ok(cwd) = std::env::current_dir()
        && let Some(workspace) = Workspace::discover(&cwd)
    {
        let path = workspace.toml_path();
        let same_file = user_path.as_ref().is_some_and(|user| user == &path);
        if !same_file && let Some(project) = workspace.secrets().map_err(anyhow::Error::msg)? {
            selected = Some(project);
        }
    }
    Ok(selected.unwrap_or_default())
}

pub(crate) fn onepassword_provider_config(
    cfg: &OnePasswordSecretsConfig,
) -> OnePasswordProviderConfig {
    OnePasswordProviderConfig {
        vault: nonempty(cfg.vault.clone()),
        account: nonempty(cfg.account.clone()),
        field: nonempty(cfg.field.clone()).unwrap_or_else(|| DEFAULT_OP_FIELD.to_string()),
        op_bin: nonempty(cfg.op_bin.clone()).unwrap_or_else(|| DEFAULT_OP_BIN.to_string()),
        timeout: cfg.timeout_or_default(),
        cache_ttl: cfg.cache_ttl_or_default(),
        refs: cfg.refs.clone(),
    }
}

pub(crate) fn chain_plan(cfg: &SecretsConfig) -> SecretChainPlan {
    SecretChainPlan {
        order: cfg.resolution_order(),
        onepassword: onepassword_provider_config(&cfg.onepassword),
    }
}

pub(crate) fn host_chain() -> Result<ChainSecretProvider> {
    Ok(ChainSecretProvider::from_plan(chain_plan(
        &load_secrets_config()?,
    )))
}

pub(crate) fn host_secrets() -> Result<Arc<dyn SecretProvider>> {
    Ok(Arc::new(host_chain()?))
}

fn read_secrets_file(path: &Path) -> Result<Option<SecretsConfig>> {
    if !path.is_file() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read {}", path.display()))?;
    secrets_from_toml(&text)
        .map_err(|err| anyhow::anyhow!("invalid TOML in {}: {err}", path.display()))
}

fn nonempty(value: Option<String>) -> Option<String> {
    value.filter(|text| !text.trim().is_empty())
}

pub(crate) fn build_provider_registry(
    harness_dir: &Path,
    pkg: &HarnessPackage,
    judge_fixtures: &Option<PathBuf>,
    record_judge: &Option<PathBuf>,
    secrets: Arc<dyn SecretProvider>,
) -> Result<ProviderRegistry> {
    let (user_cfg, _paths) =
        UserConfig::load_with_defaults(Some(harness_dir)).map_err(|e| anyhow::anyhow!(e))?;
    let mut reg = ProviderRegistry::from_user_config(&user_cfg, secrets);
    if let Some(fix_dir) = judge_fixtures {
        let mut aliases = pkg.manifest.providers.allow.clone();
        if let Some(def) = &pkg.manifest.providers.default {
            aliases.push(def.clone());
        }
        reg.override_with_fixtures(fix_dir, &aliases);
    } else if let Some(rec_dir) = record_judge {
        reg.wrap_with_recorder(rec_dir);
    }
    Ok(reg)
}

static SIGNAL_EXIT: AtomicI32 = AtomicI32::new(0);

/// Exit status for SIGTERM or SIGHUP. Ctrl-C keeps the cancelled status (exit 1).
pub(crate) fn signal_exit_code() -> Option<u8> {
    match SIGNAL_EXIT.load(Ordering::SeqCst) {
        code @ (129 | 143) => Some(code as u8),
        _ => None,
    }
}

pub(crate) fn spawn_ctrl_c_token() -> CancellationToken {
    let token = CancellationToken::new();
    let cloned = token.clone();
    tokio::spawn(async move {
        let code = wait_for_stop_signal().await;
        SIGNAL_EXIT.store(code, Ordering::SeqCst);
        cloned.cancel();
        let code = wait_for_stop_signal().await;
        std::process::exit(code);
    });
    token
}

async fn wait_for_stop_signal() -> i32 {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).expect("SIGTERM handler");
        let mut hup = signal(SignalKind::hangup()).expect("SIGHUP handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => 1,
            _ = term.recv() => 143,
            _ = hup.recv() => 129,
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_channel_prefers_cli_then_config_then_manifest() {
        let base = Path::new(".");
        let cli_allow = resolve_run_approval_channel(
            Some("allow"),
            Some(&ApprovalChannelSetting::Terminal),
            false,
            base,
            false,
        )
        .unwrap();
        assert_eq!(cli_allow.channel.unwrap().id(), "auto-allow");
        assert!(cli_allow.note.is_none());

        let cli_deny = resolve_run_approval_channel(
            Some("deny"),
            Some(&ApprovalChannelSetting::Terminal),
            true,
            base,
            false,
        )
        .unwrap();
        assert_eq!(cli_deny.channel.unwrap().id(), "auto-deny");
        assert!(cli_deny.note.is_none());

        let cli_terminal =
            resolve_run_approval_channel(Some("terminal"), None, false, base, false).unwrap();
        assert_eq!(cli_terminal.channel.unwrap().id(), "terminal");
        assert!(cli_terminal.note.is_none());

        let configured = resolve_run_approval_channel(
            None,
            Some(&ApprovalChannelSetting::Terminal),
            true,
            base,
            false,
        )
        .unwrap();
        assert_eq!(configured.channel.unwrap().id(), "terminal");
        assert!(configured.note.is_none());

        let headless = resolve_run_approval_channel(
            None,
            Some(&ApprovalChannelSetting::Terminal),
            false,
            base,
            false,
        )
        .unwrap();
        assert_eq!(headless.channel.unwrap().id(), "auto-deny");
        assert_eq!(headless.note, Some(NON_TTY_TERMINAL_NOTE));

        let telegram = resolve_run_approval_channel(
            None,
            Some(&ApprovalChannelSetting::Terminal),
            false,
            base,
            true,
        )
        .unwrap();
        assert!(telegram.channel.unwrap().is_terminal());
        assert_eq!(telegram.note, Some(TELEGRAM_HEADLESS_NOTE));

        for tty in [true, false] {
            let resolved = resolve_run_approval_channel(
                None,
                Some(&ApprovalChannelSetting::Deny),
                tty,
                base,
                false,
            )
            .unwrap();
            assert_eq!(resolved.channel.unwrap().id(), "auto-deny");
            assert!(resolved.note.is_none());

            let manifest = resolve_run_approval_channel(None, None, tty, base, false).unwrap();
            assert!(manifest.channel.is_none());
            assert!(manifest.note.is_none());
        }
    }

    #[test]
    fn approve_flag_beats_toml_script_and_a_missing_script_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let script = tmp.path().join("approvals.yaml");
        std::fs::write(
            &script,
            "default: denied\nrules:\n  - action: shell.run\n    target_glob: echo\n    outcome: approved\n",
        )
        .unwrap();
        let configured = ApprovalChannelSetting::Script("approvals.yaml".into());

        let from_toml =
            resolve_run_approval_channel(None, Some(&configured), false, tmp.path(), false)
                .unwrap();
        assert_eq!(from_toml.channel.unwrap().id(), "scripted");

        let cli_allow = resolve_run_approval_channel(
            Some("allow"),
            Some(&configured),
            false,
            tmp.path(),
            false,
        )
        .unwrap();
        assert_eq!(cli_allow.channel.unwrap().id(), "auto-allow");

        let cli_script = resolve_run_approval_channel(
            Some(script.to_str().unwrap()),
            Some(&ApprovalChannelSetting::Script("missing.yaml".into())),
            false,
            tmp.path(),
            false,
        )
        .unwrap();
        assert_eq!(cli_script.channel.unwrap().id(), "scripted");

        let missing = resolve_run_approval_channel(
            None,
            Some(&ApprovalChannelSetting::Script("missing.yaml".into())),
            false,
            tmp.path(),
            false,
        )
        .map(|_| ())
        .unwrap_err();
        let message = missing.to_string();
        assert!(
            message.contains("missing.yaml") && message.contains("failed to read"),
            "{message}"
        );

        let invalid = tmp.path().join("bad.yaml");
        std::fs::write(&invalid, "default: [not-an-outcome]\n").unwrap();
        let err = resolve_run_approval_channel(
            None,
            Some(&ApprovalChannelSetting::Script("bad.yaml".into())),
            false,
            tmp.path(),
            false,
        )
        .map(|_| ())
        .unwrap_err();
        let message = err.to_string();
        assert!(
            message.contains("bad.yaml") || message.contains("invalid"),
            "{message}"
        );
    }
}
