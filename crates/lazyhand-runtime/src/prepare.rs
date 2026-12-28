use std::path::Path;
use std::sync::Arc;

use lazyhand_format::Workspace;
use lazyhand_providers::{ProviderRegistry, UserConfig};
use lazyhand_secrets::SecretProvider;

use crate::engine::ExecutionContext;

/// Workspace, secrets, providers, and execution target for one workflow run.
pub struct PreparedRun {
    pub workspace: Option<Workspace>,
    pub secrets: Arc<dyn SecretProvider>,
    pub providers: ProviderRegistry,
    pub execution: Option<ExecutionContext>,
}

/// Load providers from the workflow's workspace `lazyhand.toml`.
pub fn prepare_run(
    workflow_dir: &Path,
    secrets: Arc<dyn SecretProvider>,
) -> Result<PreparedRun, String> {
    prepare_run_with_execution(workflow_dir, secrets, None)
}

/// Load a run and, when launch targeting is supplied, resolve [`ExecutionContext`].
pub fn prepare_run_with_execution(
    workflow_dir: &Path,
    secrets: Arc<dyn SecretProvider>,
    targeting: Option<(&Path, Option<&Path>, bool)>,
) -> Result<PreparedRun, String> {
    let (user_cfg, _) = UserConfig::load_with_defaults(Some(workflow_dir))?;
    let providers = ProviderRegistry::from_user_config(&user_cfg, Arc::clone(&secrets));
    let execution = match targeting {
        Some((launch, explicit, headless)) => Some(ExecutionContext::resolve(
            workflow_dir,
            launch,
            explicit,
            headless,
        )?),
        None => None,
    };
    Ok(PreparedRun {
        workspace: Workspace::discover(workflow_dir),
        secrets,
        providers,
        execution,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lazyhand_secrets::MapSecretProvider;

    #[test]
    fn prepare_run_keeps_legacy_execution_unset() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("manifest.yaml"),
            "schema: lazyhand/1\nname: demo\nversion: 0.1.0\n",
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("workflow.lua"),
            "function workflow.main() return {} end\n",
        )
        .unwrap();
        let prepared = prepare_run(tmp.path(), Arc::new(MapSecretProvider::new())).unwrap();
        assert!(prepared.execution.is_none());
    }

    #[test]
    fn prepare_run_with_execution_resolves_target() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("manifest.yaml"),
            "schema: lazyhand/1\nname: demo\nversion: 0.1.0\n",
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("workflow.lua"),
            "function workflow.main() return {} end\n",
        )
        .unwrap();
        let prepared = prepare_run_with_execution(
            tmp.path(),
            Arc::new(MapSecretProvider::new()),
            Some((tmp.path(), None, false)),
        )
        .unwrap();
        let execution = prepared.execution.expect("execution");
        assert_eq!(execution.run_dir, dunce::canonicalize(tmp.path()).unwrap());
        assert!(!execution.restricted);
    }
}
