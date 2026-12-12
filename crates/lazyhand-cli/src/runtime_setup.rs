use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use lazyhand_format::HarnessPackage;
use lazyhand_policy::{ApprovalChannel, AutoChannel, ScriptedChannel, TerminalChannel};
use lazyhand_providers::{ProviderRegistry, UserConfig};
use lazyhand_secrets::EnvSecretProvider;
use tokio_util::sync::CancellationToken;

/// `--approve` installs an override channel. Omitting it on a TTY leaves the manifest's
/// `approvals` in place; omitting it without a TTY fails closed to deny.
pub(crate) fn resolve_run_approval_channel(
    spec: Option<&str>,
    stdin_is_tty: bool,
) -> Result<Option<Arc<dyn ApprovalChannel>>> {
    match spec {
        Some(mode) => Ok(Some(parse_approval_channel(mode)?)),
        None if stdin_is_tty => Ok(None),
        None => Ok(Some(Arc::new(AutoChannel::deny()))),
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
    fn omitted_approve_follows_the_tty_and_explicit_modes_still_override() {
        let denied = resolve_run_approval_channel(None, false)
            .unwrap()
            .expect("non-tty must fail closed");
        assert_eq!(denied.id(), "auto-deny");
        assert!(resolve_run_approval_channel(None, true).unwrap().is_none());

        assert_eq!(
            resolve_run_approval_channel(Some("deny"), true)
                .unwrap()
                .unwrap()
                .id(),
            "auto-deny"
        );
        assert_eq!(
            resolve_run_approval_channel(Some("allow"), false)
                .unwrap()
                .unwrap()
                .id(),
            "auto-allow"
        );
        assert_eq!(
            resolve_run_approval_channel(Some("terminal"), false)
                .unwrap()
                .unwrap()
                .id(),
            "terminal"
        );
    }
}
