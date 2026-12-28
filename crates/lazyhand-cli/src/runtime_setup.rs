use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};

use anyhow::Result;
use lazyhand_format::{SecretsConfig, WorkflowPackage, Workspace};
use lazyhand_policy::{ResolvedApprovalChannel, TerminalLeg, resolve_approval_channel};
use lazyhand_providers::ProviderRegistry;
use lazyhand_runtime::prepare_run;
use lazyhand_secrets::{ChainSecretProvider, SecretProvider};
use tokio_util::sync::CancellationToken;

/// `--approve` wins over `[approvals].channel`. When neither is set, manifest channels apply.
/// `script_base` is the workspace root used for a relative script path in `lazyhand.toml`.
/// `telegram` keeps a terminal leg when stdin is not a TTY so a Telegram companion can answer.
pub(crate) fn resolve_run_approval_channel(
    cli: Option<&str>,
    configured: Option<&lazyhand_format::ApprovalChannelSetting>,
    stdio_is_tty: bool,
    script_base: &Path,
    telegram: bool,
) -> Result<ResolvedApprovalChannel> {
    let terminal = if stdio_is_tty {
        TerminalLeg::Interactive
    } else if telegram {
        TerminalLeg::HeadlessTelegram
    } else {
        TerminalLeg::HeadlessDeny
    };
    resolve_approval_channel(cli, configured, terminal, script_base).map_err(anyhow::Error::msg)
}

pub(crate) fn load_secrets_config() -> Result<SecretsConfig> {
    secrets_config_for(&std::env::current_dir()?)
}

fn secrets_config_for(source: &Path) -> Result<SecretsConfig> {
    let project = Workspace::discover(source).map(|workspace| workspace.toml_path());
    lazyhand_format::load_secrets_config(project.as_deref()).map_err(anyhow::Error::msg)
}

pub(crate) fn workflow_secrets(source: &Path) -> Result<Arc<dyn SecretProvider>> {
    Ok(Arc::new(ChainSecretProvider::from_plan(
        lazyhand_format::secret_chain_plan(&secrets_config_for(source)?),
    )))
}

pub(crate) fn local_channel() -> Option<Arc<dyn lazyhand_policy::InteractionChannel>> {
    use std::io::IsTerminal;
    if std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
        Some(Arc::new(lazyhand_policy::TerminalChannel::default()))
    } else {
        None
    }
}

pub(crate) fn host_chain() -> Result<ChainSecretProvider> {
    Ok(ChainSecretProvider::from_plan(
        lazyhand_format::secret_chain_plan(&load_secrets_config()?),
    ))
}

pub(crate) fn host_secrets() -> Result<Arc<dyn SecretProvider>> {
    Ok(Arc::new(host_chain()?))
}

pub(crate) fn build_provider_registry(
    workflow_dir: &Path,
    pkg: &WorkflowPackage,
    judge_fixtures: &Option<PathBuf>,
    record_judge: &Option<PathBuf>,
    secrets: Arc<dyn SecretProvider>,
) -> Result<ProviderRegistry> {
    let mut prepared = prepare_run(workflow_dir, secrets).map_err(anyhow::Error::msg)?;
    if let Some(fix_dir) = judge_fixtures {
        let mut aliases = pkg.manifest.providers.allow.clone();
        if let Some(def) = &pkg.manifest.providers.default {
            aliases.push(def.clone());
        }
        prepared.providers.override_with_fixtures(fix_dir, &aliases);
    } else if let Some(rec_dir) = record_judge {
        prepared.providers.wrap_with_recorder(rec_dir);
    }
    Ok(prepared.providers)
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
    use lazyhand_format::ApprovalChannelSetting;
    use lazyhand_policy::{NON_TTY_TERMINAL_NOTE, TELEGRAM_HEADLESS_NOTE};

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
