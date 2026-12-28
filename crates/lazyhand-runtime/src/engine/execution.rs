use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use super::RunMode;
use lazyhand_format::{WorkflowPackage, Workspace};
use lazyhand_policy::PathResolver;
use serde_json::{Value as JsonValue, json};

/// Resolved source package, execution target, and host flags for one run.
#[derive(Debug, Clone)]
pub struct ExecutionContext {
    pub run_dir: PathBuf,
    pub restricted: bool,
    pub authoring: bool,
    pub existing_workflow: Option<JsonValue>,
    pub provider_inventory: JsonValue,
    pub roles: BTreeMap<String, String>,
}

impl ExecutionContext {
    /// `source` is the workflow directory. Auto target is the nearest own workspace
    /// (standalone fallback: the package) when `launch` is inside it, otherwise `launch`.
    /// External headless execution requires an explicit target. An explicit target is
    /// always restricted. An external target is restricted.
    pub fn resolve(
        source: &Path,
        launch: &Path,
        explicit: Option<&Path>,
        headless: bool,
    ) -> Result<Self, String> {
        let source = canonical_dir(source, "workflow source")?;
        let launch = canonical_dir(launch, "launch directory")?;
        let own_root = own_root(&source);

        let (run_dir, restricted) = if let Some(explicit) = explicit {
            (
                canonical_dir(&launch.join(explicit), "execution target")?,
                true,
            )
        } else if is_within(&launch, &own_root) {
            (own_root, false)
        } else if headless {
            return Err("external headless execution requires an explicit --dir target".into());
        } else {
            (launch, true)
        };

        Ok(Self {
            run_dir,
            restricted,
            authoring: false,
            existing_workflow: None,
            provider_inventory: json!({}),
            roles: BTreeMap::new(),
        })
    }

    pub fn drafts_dir(&self, workspace: Option<&Workspace>) -> Option<PathBuf> {
        if self.authoring {
            workspace.map(Workspace::drafts_dir)
        } else {
            None
        }
    }
}

pub(crate) fn path_resolver_for_run(
    pkg: &WorkflowPackage,
    workspace: Option<&Workspace>,
    work_base_override: Option<&Path>,
    workflow_root_override: Option<&Path>,
    inputs: HashMap<String, String>,
    execution: Option<&ExecutionContext>,
) -> PathResolver {
    let workflow_dir = workflow_root_override
        .or(work_base_override)
        .map(Path::to_path_buf)
        .unwrap_or_else(|| pkg.root.as_std_path().to_path_buf());
    let base_dir = if let Some(base) = work_base_override {
        base.to_path_buf()
    } else if workflow_root_override.is_some() {
        if let Some(workspace) = workspace {
            workspace.root.as_std_path().to_path_buf()
        } else {
            workflow_dir.clone()
        }
    } else if let Some(execution) = execution {
        execution.run_dir.clone()
    } else if let Some(workspace) = workspace {
        workspace.root.as_std_path().to_path_buf()
    } else {
        workflow_dir.clone()
    };
    PathResolver::new(base_dir, inputs).with_workflow_dir(workflow_dir)
}

pub(crate) fn resolve_provider_alias(
    execution: Option<&ExecutionContext>,
    prompt_id: &str,
    from_opts: Option<String>,
    provider_override: Option<&str>,
    default_provider: Option<&str>,
    allow: &[String],
    mode: RunMode,
) -> Result<String, String> {
    let from_role = execution
        .filter(|exec| !exec.authoring)
        .and_then(|exec| exec.roles.get(prompt_id))
        .cloned();
    let alias = from_role
        .or(from_opts)
        .or_else(|| provider_override.map(str::to_string))
        .or_else(|| default_provider.map(str::to_string))
        .ok_or_else(|| lazyhand_providers::missing_provider_message().to_string())?;
    if !allow.is_empty() && !allow.contains(&alias) && alias != "fixtures" && mode != RunMode::Test
    {
        return Err(format!(
            "provider `{alias}` is not in allowed providers {allow:?}"
        ));
    }
    Ok(alias)
}

pub(crate) fn canonical_path_string(path: &Path) -> String {
    dunce::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .display()
        .to_string()
}

fn canonical_dir(path: &Path, label: &str) -> Result<PathBuf, String> {
    if !path.exists() {
        return Err(format!("{label} `{}` does not exist", path.display()));
    }
    let canon = dunce::canonicalize(path)
        .map_err(|err| format!("{label} `{}` cannot be resolved: {err}", path.display()))?;
    if !canon.is_dir() {
        return Err(format!("{label} `{}` is not a directory", path.display()));
    }
    Ok(canon)
}

fn own_root(source: &Path) -> PathBuf {
    Workspace::discover(source)
        .map(|workspace| {
            dunce::canonicalize(workspace.root.as_std_path())
                .unwrap_or_else(|_| workspace.root.into_std_path_buf())
        })
        .unwrap_or_else(|| source.to_path_buf())
}

fn is_within(path: &Path, root: &Path) -> bool {
    path == root || path.starts_with(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_workspace(root: &Path, package: &Path) {
        std::fs::create_dir_all(package).unwrap();
        std::fs::write(root.join("lazyhand.toml"), "[workspace]\n").unwrap();
        std::fs::write(
            package.join("manifest.yaml"),
            "schema: lazyhand/1\nname: demo\nversion: 0.1.0\n",
        )
        .unwrap();
        std::fs::write(
            package.join("workflow.lua"),
            "function workflow.main() return {} end\n",
        )
        .unwrap();
    }

    #[test]
    fn resolve_targets_own_workspace_when_launch_is_inside() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("ws");
        let package = root.join("workflows").join("demo");
        write_workspace(&root, &package);
        let nested = root.join("src");
        std::fs::create_dir_all(&nested).unwrap();

        let ctx = ExecutionContext::resolve(&package, &nested, None, true).unwrap();
        assert_eq!(ctx.run_dir, dunce::canonicalize(&root).unwrap());
        assert!(!ctx.restricted);
        assert!(!ctx.authoring);
        assert_eq!(ctx.provider_inventory, json!({}));
        assert!(ctx.roles.is_empty());
    }

    #[test]
    fn resolve_standalone_package_when_launch_is_inside() {
        let tmp = tempfile::tempdir().unwrap();
        let package = tmp.path().join("pkg");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(
            package.join("manifest.yaml"),
            "schema: lazyhand/1\nname: demo\nversion: 0.1.0\n",
        )
        .unwrap();
        std::fs::write(
            package.join("workflow.lua"),
            "function workflow.main() return {} end\n",
        )
        .unwrap();

        let ctx = ExecutionContext::resolve(&package, &package, None, false).unwrap();
        assert_eq!(ctx.run_dir, dunce::canonicalize(&package).unwrap());
        assert!(!ctx.restricted);
    }

    #[test]
    fn resolve_external_launch_is_restricted_and_headless_needs_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("ws");
        let package = root.join("workflows").join("demo");
        write_workspace(&root, &package);
        let other = tmp.path().join("other");
        std::fs::create_dir_all(&other).unwrap();

        let err = ExecutionContext::resolve(&package, &other, None, true).unwrap_err();
        assert!(err.contains("--dir"), "{err}");

        let ctx = ExecutionContext::resolve(&package, &other, None, false).unwrap();
        assert_eq!(ctx.run_dir, dunce::canonicalize(&other).unwrap());
        assert!(ctx.restricted);
    }

    #[test]
    fn resolve_explicit_target_is_always_restricted() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("ws");
        let package = root.join("workflows").join("demo");
        write_workspace(&root, &package);
        let other = tmp.path().join("other");
        std::fs::create_dir_all(&other).unwrap();

        let inside = ExecutionContext::resolve(&package, &root, Some(&root), false).unwrap();
        assert_eq!(inside.run_dir, dunce::canonicalize(&root).unwrap());
        assert!(inside.restricted);

        let outside = ExecutionContext::resolve(&package, &root, Some(&other), true).unwrap();
        assert_eq!(outside.run_dir, dunce::canonicalize(&other).unwrap());
        assert!(outside.restricted);
    }

    #[test]
    fn drafts_bind_only_when_authoring() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("ws");
        let package = root.join("workflows").join("demo");
        write_workspace(&root, &package);
        let workspace = Workspace::discover(&package).unwrap();
        let mut ctx = ExecutionContext::resolve(&package, &root, None, false).unwrap();
        assert!(ctx.drafts_dir(Some(&workspace)).is_none());
        ctx.authoring = true;
        assert_eq!(
            ctx.drafts_dir(Some(&workspace)).as_deref(),
            Some(workspace.drafts_dir().as_path())
        );
    }
}
