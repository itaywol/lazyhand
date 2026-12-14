use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use lazyhand_format::{ApprovalChannelSetting, HarnessPackage};
use lazyhand_policy::{ApprovalChannel, AutoChannel, ScriptedChannel, TerminalChannel};
use lazyhand_providers::{ProviderRegistry, UserConfig};
use lazyhand_secrets::EnvSecretProvider;
use tokio_util::sync::CancellationToken;

pub(crate) const NON_TTY_TERMINAL_NOTE: &str =
    "approvals.channel is \"terminal\" but stdin/stdout is not a TTY; denying approvals";

pub(crate) struct ResolvedApprovalChannel {
    pub(crate) channel: Arc<dyn ApprovalChannel>,
    pub(crate) note: Option<&'static str>,
}

/// `--approve` wins. Otherwise `[approvals].channel = "terminal"` prompts when stdin and
/// stdout are TTYs. Every other case denies, so CI and other headless runs stay closed.
pub(crate) fn resolve_run_approval_channel(
    cli: Option<&str>,
    configured: Option<ApprovalChannelSetting>,
    stdio_is_tty: bool,
) -> Result<ResolvedApprovalChannel> {
    if let Some(mode) = cli {
        return Ok(ResolvedApprovalChannel {
            channel: parse_approval_channel(mode)?,
            note: None,
        });
    }
    match (configured, stdio_is_tty) {
        (Some(ApprovalChannelSetting::Terminal), true) => Ok(ResolvedApprovalChannel {
            channel: Arc::new(TerminalChannel::default()),
            note: None,
        }),
        (Some(ApprovalChannelSetting::Terminal), false) => Ok(ResolvedApprovalChannel {
            channel: Arc::new(AutoChannel::deny()),
            note: Some(NON_TTY_TERMINAL_NOTE),
        }),
        (Some(ApprovalChannelSetting::Deny) | None, _) => Ok(ResolvedApprovalChannel {
            channel: Arc::new(AutoChannel::deny()),
            note: None,
        }),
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

pub(crate) fn build_provider_registry(
    harness_dir: &Path,
    pkg: &HarnessPackage,
    judge_fixtures: &Option<PathBuf>,
    record_judge: &Option<PathBuf>,
    secrets: Arc<EnvSecretProvider>,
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

pub(crate) fn spawn_ctrl_c_token() -> CancellationToken {
    let token = CancellationToken::new();
    let cloned = token.clone();
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        cloned.cancel();
    });
    token
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_channel_prefers_cli_then_config_terminal_on_a_tty() {
        let cli_allow = resolve_run_approval_channel(
            Some("allow"),
            Some(ApprovalChannelSetting::Terminal),
            false,
        )
        .unwrap();
        assert_eq!(cli_allow.channel.id(), "auto-allow");
        assert!(cli_allow.note.is_none());

        let cli_deny = resolve_run_approval_channel(
            Some("deny"),
            Some(ApprovalChannelSetting::Terminal),
            true,
        )
        .unwrap();
        assert_eq!(cli_deny.channel.id(), "auto-deny");
        assert!(cli_deny.note.is_none());

        let cli_terminal = resolve_run_approval_channel(Some("terminal"), None, false).unwrap();
        assert_eq!(cli_terminal.channel.id(), "terminal");
        assert!(cli_terminal.note.is_none());

        let configured =
            resolve_run_approval_channel(None, Some(ApprovalChannelSetting::Terminal), true)
                .unwrap();
        assert_eq!(configured.channel.id(), "terminal");
        assert!(configured.note.is_none());

        let headless =
            resolve_run_approval_channel(None, Some(ApprovalChannelSetting::Terminal), false)
                .unwrap();
        assert_eq!(headless.channel.id(), "auto-deny");
        assert_eq!(headless.note, Some(NON_TTY_TERMINAL_NOTE));

        for (configured, tty) in [
            (Some(ApprovalChannelSetting::Deny), true),
            (Some(ApprovalChannelSetting::Deny), false),
            (None, true),
            (None, false),
        ] {
            let resolved = resolve_run_approval_channel(None, configured, tty).unwrap();
            assert_eq!(resolved.channel.id(), "auto-deny");
            assert!(resolved.note.is_none());
        }
    }
}
