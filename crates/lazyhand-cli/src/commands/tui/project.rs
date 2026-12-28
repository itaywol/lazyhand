use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use lazyhand_format::WorkflowPackage;
use lazyhand_runtime::{ExecutionContext, project_access_summary};

pub(super) fn launch_dir() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

pub(super) fn default_target(
    source: &Path,
    launch: &Path,
    explicit: Option<&Path>,
) -> (PathBuf, bool) {
    match ExecutionContext::resolve(source, launch, explicit, false) {
        Ok(ctx) => (ctx.run_dir, ctx.restricted),
        Err(_) => (explicit.unwrap_or(launch).to_path_buf(), true),
    }
}

pub(super) fn context(
    source: &Path,
    launch: &Path,
    run_dir: &Path,
    explicit: bool,
    provider: Option<&str>,
    roles: &BTreeMap<String, String>,
) -> ExecutionContext {
    let target = explicit.then_some(run_dir);
    let mut ctx =
        ExecutionContext::resolve(source, launch, target, false).unwrap_or(ExecutionContext {
            run_dir: run_dir.to_path_buf(),
            restricted: true,
            authoring: false,
            existing_workflow: None,
            provider_inventory: serde_json::json!({}),
            roles: BTreeMap::new(),
        });
    if crate::commands::evolve::install::is_author(source) {
        ctx.authoring = true;
        ctx.restricted = true;
    }
    ctx.roles.extend(roles.clone());
    if let Some(provider) = provider.filter(|value| !value.is_empty()) {
        ctx.roles
            .entry("default".into())
            .or_insert_with(|| provider.to_string());
    }
    ctx
}

pub(super) fn access_preview(
    pkg: &WorkflowPackage,
    launch: &Path,
    run_dir: &Path,
    explicit: bool,
    provider: Option<&str>,
    roles: &BTreeMap<String, String>,
) -> String {
    let ctx = context(
        pkg.root.as_std_path(),
        launch,
        run_dir,
        explicit,
        provider,
        roles,
    );
    let mut text = project_access_summary(pkg, &ctx);
    if let Ok((cfg, _)) =
        lazyhand_providers::UserConfig::load_with_defaults(Some(pkg.root.as_std_path()))
    {
        if !cfg.providers.is_empty() {
            text.push_str("\nmodels:");
            for (alias, def) in cfg.providers {
                text.push_str(&format!(
                    "\n  {alias}  {}",
                    def.model.as_deref().unwrap_or("default model")
                ));
            }
        }
    }
    text
}

pub(super) fn parse_roles(raw: &str) -> Vec<String> {
    raw.split([',', '\n'])
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect()
}

pub(super) fn roles_map(roles: &[String]) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for role in roles {
        if let Some((prompt, alias)) = role.split_once('=') {
            let prompt = prompt.trim();
            let alias = alias.trim();
            if !prompt.is_empty() && !alias.is_empty() {
                map.insert(prompt.to_string(), alias.to_string());
            }
        }
    }
    map
}

pub(super) fn provider_aliases(root: Option<&Path>) -> Vec<String> {
    let mut aliases = vec!["default".into()];
    if let Ok((cfg, _)) = lazyhand_providers::UserConfig::load_with_defaults(root) {
        aliases.extend(cfg.providers.keys().cloned());
    }
    aliases[1..].sort();
    aliases.dedup();
    aliases
}
