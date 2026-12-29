use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use camino::Utf8Path;
use lazyhand_format::{ProviderPolicy, WorkflowPackage};
use lazyhand_providers::{
    DEFAULT_OLLAMA_MODEL, ProviderDef, ProviderKind, UserConfig, extract_host_from_url,
};
use lazyhand_runtime::{ExecutionContext, project_access_preview};

impl super::App {
    pub(super) fn project_path(&self) -> &Path {
        if let Some(access) = self.prompt().and_then(|p| p.project_access()) {
            return &access.target;
        }
        if let Some(form) = self.form() {
            match form.kind {
                super::modals::FormKind::Evolve | super::modals::FormKind::RetryEvolve { .. } => {
                    return Path::new(form.text(4));
                }
                _ => {}
            }
        }
        self.inputs
            .run_dir_text()
            .filter(|p| !p.is_empty())
            .map(Path::new)
            .unwrap_or(&self.run_dir)
    }
}

pub(super) fn launch_dir() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

pub(super) fn display_path(path: &Path) -> String {
    if let Some(home) = dirs::home_dir()
        && let Ok(rest) = path.strip_prefix(home)
    {
        return if rest.as_os_str().is_empty() {
            "~".into()
        } else {
            Path::new("~").join(rest).display().to_string()
        };
    }
    path.display().to_string()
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
) -> Vec<(&'static str, String)> {
    let ctx = context(
        pkg.root.as_std_path(),
        launch,
        run_dir,
        explicit,
        provider,
        roles,
    );
    project_access_preview(pkg, &ctx)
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ProviderChoice {
    pub alias: String,
    pub label: String,
    pub detail: Option<String>,
    pub attention: Option<String>,
}

pub(super) fn evolve_provider_choices(
    author: Option<&Path>,
    explicit: Option<&str>,
    doctor: &[lazyhand_providers::DoctorEntry],
) -> (Vec<ProviderChoice>, usize) {
    let policy = author.and_then(|dir| {
        let utf8 = Utf8Path::from_path(dir)?;
        WorkflowPackage::load(utf8)
            .ok()
            .map(|pkg| pkg.manifest.providers)
    });
    match UserConfig::load_with_defaults(author) {
        Ok((cfg, _)) => {
            let (mut choices, selected) =
                evolve_provider_choices_with(&cfg, policy.as_ref(), explicit);
            let default = match &policy {
                Some(policy) => policy.default.as_deref(),
                None => Some(cfg.defaults.provider.as_deref().unwrap_or("ollama")),
            };
            for choice in &mut choices {
                let Some(alias) = trimmed(Some(&choice.alias)).or(default) else {
                    continue;
                };
                if let Some(def) = cfg.providers.get(alias)
                    && let Some(status) =
                        doctor.iter().find_map(|entry| entry.status_for(alias, def))
                {
                    choice
                        .detail
                        .get_or_insert_default()
                        .push_str(&format!(" · last doctor: {status}"));
                }
            }
            (choices, selected)
        }
        Err(err) => {
            let mut choices = vec![ProviderChoice {
                alias: String::new(),
                label: "default".into(),
                detail: None,
                attention: Some(err),
            }];
            let mut selected = 0;
            if let Some(alias) = trimmed(explicit) {
                choices.push(ProviderChoice {
                    alias: alias.to_owned(),
                    label: alias.to_owned(),
                    detail: None,
                    attention: Some("provider config could not be loaded".into()),
                });
                selected = 1;
            }
            (choices, selected)
        }
    }
}

pub(super) fn evolve_provider_choices_with(
    cfg: &UserConfig,
    author: Option<&ProviderPolicy>,
    explicit: Option<&str>,
) -> (Vec<ProviderChoice>, usize) {
    let explicit = trimmed(explicit);
    let mut choices = vec![default_provider_choice(cfg, author)];

    let mut aliases: BTreeSet<String> = cfg.providers.keys().cloned().collect();
    if let Some(policy) = author {
        if let Some(default) = trimmed(policy.default.as_deref()) {
            aliases.insert(default.to_owned());
        }
        for alias in &policy.allow {
            if let Some(alias) = trimmed(Some(alias.as_str())) {
                aliases.insert(alias.to_owned());
            }
        }
    }
    if let Some(default) = trimmed(cfg.defaults.provider.as_deref()) {
        aliases.insert(default.to_owned());
    }
    if let Some(alias) = explicit {
        aliases.insert(alias.to_owned());
    }

    let mut allowed = Vec::new();
    let mut disallowed = Vec::new();
    for alias in aliases {
        if is_disallowed(&alias, author) {
            disallowed.push(alias);
        } else {
            allowed.push(alias);
        }
    }
    for alias in allowed.into_iter().chain(disallowed) {
        choices.push(explicit_provider_choice(&alias, cfg, author));
    }

    let selected = explicit
        .and_then(|alias| choices.iter().position(|choice| choice.alias == alias))
        .unwrap_or(0);
    (choices, selected)
}

fn default_provider_choice(cfg: &UserConfig, author: Option<&ProviderPolicy>) -> ProviderChoice {
    let (resolved, source) = match author {
        Some(policy) => (trimmed(policy.default.as_deref()), "author default"),
        None => match trimmed(cfg.defaults.provider.as_deref()) {
            Some(alias) => (Some(alias), "user default"),
            None => (Some("ollama"), "fallback default"),
        },
    };
    let Some(alias) = resolved else {
        return ProviderChoice {
            alias: String::new(),
            label: "default (none)".into(),
            detail: Some("author default".into()),
            attention: Some(
                "no default provider in installed author manifest; choose a provider".into(),
            ),
        };
    };
    let def = cfg.providers.get(alias);
    let label = match def.and_then(effective_model) {
        Some(model) if model != alias => format!("default ({alias} · {model})"),
        _ => format!("default ({alias})"),
    };
    let detail = match def.and_then(provider_detail) {
        Some(usage) => Some(format!("{source} · {usage}")),
        None => Some(source.into()),
    };
    let attention = provider_attention(alias, def, author, cfg.providers.is_empty());
    ProviderChoice {
        alias: String::new(),
        label,
        detail,
        attention,
    }
}

fn explicit_provider_choice(
    alias: &str,
    cfg: &UserConfig,
    author: Option<&ProviderPolicy>,
) -> ProviderChoice {
    let def = cfg.providers.get(alias);
    let label = match def.and_then(effective_model) {
        Some(model) if model != alias => format!("{alias} · {model}"),
        _ => alias.to_owned(),
    };
    let detail = def.and_then(provider_detail);
    let attention = provider_attention(alias, def, author, false);
    ProviderChoice {
        alias: alias.to_owned(),
        label,
        detail,
        attention,
    }
}

fn effective_model(def: &ProviderDef) -> Option<&str> {
    if let Some(model) = trimmed(def.model.as_deref()) {
        return Some(model);
    }
    match def.kind {
        ProviderKind::Ollama => Some(DEFAULT_OLLAMA_MODEL),
        ProviderKind::OpenaiCompat => Some("gpt-4o-mini"),
        ProviderKind::Systemone => Some("jev-1.14"),
        ProviderKind::GrokCli => Some("grok"),
        ProviderKind::Mock | ProviderKind::Bedrock | ProviderKind::GrokBuild => None,
    }
}

fn provider_detail(def: &ProviderDef) -> Option<String> {
    let usage = def.usage_label();
    let usage = usage.trim();
    let host = def.base_url.as_deref().and_then(extract_host_from_url);
    match (usage.is_empty(), host) {
        (true, None) => None,
        (true, Some(host)) => Some(host),
        (false, Some(host)) if !usage.contains(&host) => Some(format!("{usage} · {host}")),
        (false, _) => Some(usage.to_owned()),
    }
}

fn is_disallowed(alias: &str, author: Option<&ProviderPolicy>) -> bool {
    author.is_some_and(|policy| {
        !policy.allow.is_empty() && !policy.allow.iter().any(|allowed| allowed == alias)
    })
}

fn provider_attention(
    alias: &str,
    def: Option<&ProviderDef>,
    author: Option<&ProviderPolicy>,
    none_configured: bool,
) -> Option<String> {
    let mut notes = Vec::new();
    match def {
        Some(def) => {
            if let Some(issue) = def.availability_issue(true) {
                let issue = issue.trim().trim_end_matches('.');
                if !issue.is_empty() {
                    notes.push(issue.to_owned());
                }
            }
        }
        None if none_configured => {
            notes.push("no provider configured; run lazyhand init".into());
        }
        None => {
            notes.push(format!("`{alias}` is not configured in lazyhand.toml"));
        }
    }
    if is_disallowed(alias, author) {
        notes.push("not allowed by installed author manifest (providers.allow)".into());
    }
    (!notes.is_empty()).then(|| notes.join("; "))
}

fn trimmed(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}
