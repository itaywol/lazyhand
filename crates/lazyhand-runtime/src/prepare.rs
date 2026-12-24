use std::path::Path;
use std::sync::Arc;

use lazyhand_format::Workspace;
use lazyhand_providers::{ProviderRegistry, UserConfig};
use lazyhand_secrets::SecretProvider;

/// Workspace, secrets, and providers for one workflow run.
pub struct PreparedRun {
    pub workspace: Option<Workspace>,
    pub secrets: Arc<dyn SecretProvider>,
    pub providers: ProviderRegistry,
}

/// Load providers from the workflow's workspace `lazyhand.toml`.
pub fn prepare_run(
    workflow_dir: &Path,
    secrets: Arc<dyn SecretProvider>,
) -> Result<PreparedRun, String> {
    let (user_cfg, _) = UserConfig::load_with_defaults(Some(workflow_dir))?;
    let providers = ProviderRegistry::from_user_config(&user_cfg, Arc::clone(&secrets));
    Ok(PreparedRun {
        workspace: Workspace::discover(workflow_dir),
        secrets,
        providers,
    })
}
