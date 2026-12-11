use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use lazyhand_format::HarnessPackage;
use lazyhand_policy::{ApprovalChannel, AutoChannel, ScriptedChannel, TerminalChannel};
use lazyhand_providers::{ProviderRegistry, UserConfig};
use lazyhand_secrets::EnvSecretProvider;
use tokio_util::sync::CancellationToken;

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
