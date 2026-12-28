use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use lazyhand_format::{
    ActionKind, Manifest, ProviderPolicy, RuleEffect, WhenSpec, WorkflowPackage,
    load_effective_config, scan_agent_calls, scan_judge_calls,
};
use lazyhand_secrets::MapSecretProvider;
use serde_json::{Map, Value, json};

use crate::config::{DEFAULT_OLLAMA_URL, ProviderDef, UserConfig, resolve_ollama_env_url};
use crate::presets::valid_alias;
use crate::registry::ProviderRegistry;
use crate::types::DecisionProvider;

pub fn role_bindings(raw: &[String]) -> Result<BTreeMap<String, String>, String> {
    let mut bindings = BTreeMap::new();
    for item in raw {
        let Some((prompt, alias)) = item.split_once('=') else {
            return Err(format!(
                "invalid role binding `{item}`; expected `<prompt>=<alias>`"
            ));
        };
        let prompt = prompt.trim();
        let alias = alias.trim();
        validate_role_entry(prompt, alias, item)?;
        if bindings
            .insert(prompt.to_string(), alias.to_string())
            .is_some()
        {
            return Err(format!("duplicate role binding for prompt `{prompt}`"));
        }
    }
    Ok(bindings)
}

pub fn provider_inventory(source: &Path) -> Result<Value, String> {
    let (cfg, _) = UserConfig::load_with_defaults(Some(source))?;
    let registry = ProviderRegistry::from_user_config(&cfg, Arc::new(MapSecretProvider::new()));
    let mut entries = Map::new();
    let aliases: BTreeSet<&String> = cfg.providers.keys().collect();
    for alias in aliases {
        let def = &cfg.providers[alias.as_str()];
        let provider = registry
            .get(alias)
            .map_err(|err| format!("failed to inspect provider `{alias}`: {err}"))?;
        let caps = provider.capabilities();
        let cli_agent = provider.cli_agent().is_some();
        let supports_agent = provider.as_agent().is_some() || cli_agent;

        let mut entry = Map::new();
        entry.insert("kind".into(), json!(def.kind.as_str()));
        if let Some(model) = effective_model(def, provider.as_ref()) {
            entry.insert("model".into(), json!(model));
        }
        if let Some(effort) = &def.reasoning_effort {
            entry.insert("reasoning_effort".into(), json!(effort));
        }
        if let Some(max_context) = caps.context_tokens() {
            entry.insert("max_context_tokens".into(), json!(max_context));
        }
        if let Some(max_output) = caps.max_output_tokens {
            entry.insert("max_output_tokens".into(), json!(max_output));
        }
        entry.insert("supports_agent".into(), json!(supports_agent));
        entry.insert("cli_agent".into(), json!(cli_agent));
        if cfg.defaults.provider.as_deref() == Some(alias.as_str()) {
            entry.insert("default".into(), json!(true));
        }
        entries.insert(alias.clone(), Value::Object(entry));
    }
    Ok(Value::Object(entries))
}

pub fn validate_draft_bindings(
    pkg: &WorkflowPackage,
    destination: &Path,
    roles: &BTreeMap<String, String>,
) -> Result<(), String> {
    for (prompt, alias) in roles {
        validate_role_entry(prompt, alias, &format!("{prompt}={alias}"))?;
    }

    let cfg = load_destination_config(destination)?;
    let registry = ProviderRegistry::from_user_config(&cfg, Arc::new(MapSecretProvider::new()));
    let policy = &pkg.manifest.providers;

    for alias in &policy.allow {
        ensure_provider_available(&registry, alias, destination, "manifest providers.allow")?;
    }
    if let Some(default_alias) = &policy.default {
        ensure_provider_available(
            &registry,
            default_alias,
            destination,
            "manifest providers.default",
        )?;
        ensure_provider_allowed(policy, default_alias, "manifest providers.default")?;
    }
    for grant in &pkg.manifest.grants {
        if grant.action == ActionKind::JudgeCall
            && let Some(providers) = &grant.when.provider
        {
            for alias in providers {
                if alias != "*" {
                    ensure_provider_available(
                        &registry,
                        alias,
                        destination,
                        "manifest judge.call grant",
                    )?;
                    ensure_provider_allowed(policy, alias, "manifest judge.call grant")?;
                }
            }
        }
    }

    let calls = collect_provider_calls(pkg);
    let (personal, _) = UserConfig::load_with_defaults(None)?;
    for (prompt, alias) in roles {
        let context = format!("role binding `{prompt}={alias}`");
        ensure_provider_available(&registry, alias, destination, &context)?;
        ensure_provider_allowed(policy, alias, &context)?;
        if let Some(expected) = personal.providers.get(alias)
            && cfg.providers.get(alias) != Some(expected)
        {
            return Err(format!(
                "{context} has different provider settings in the destination; choose a matching alias or workspace"
            ));
        }
        if !calls.iter().any(|call| call.prompt == *prompt) {
            return Err(format!(
                "selected role `{prompt}={alias}` is not called in generated workflow `{}`",
                pkg.manifest.name
            ));
        }
    }

    for call in &calls {
        if let Some(expected) = roles.get(&call.prompt) {
            match call.provider.as_deref() {
                Some(actual) if actual == expected.as_str() => {}
                Some(actual) => {
                    return Err(format!(
                        "{} call for prompt `{}` at line {} pins provider `{actual}` which conflicts with selected `{expected}`",
                        call.kind.label(),
                        call.prompt,
                        call.line
                    ));
                }
                None => {
                    return Err(format!(
                        "{} call for prompt `{}` at line {} must pin selected provider `{expected}`",
                        call.kind.label(),
                        call.prompt,
                        call.line
                    ));
                }
            }
        }

        let alias = call
            .provider
            .as_deref()
            .or(policy.default.as_deref())
            .ok_or_else(|| {
                format!(
                    "{} call for prompt `{}` at line {} has no provider and manifest providers.default is unset",
                    call.kind.label(),
                    call.prompt,
                    call.line
                )
            })?;
        let context = format!("{} call for prompt `{}`", call.kind.label(), call.prompt);
        let provider = ensure_provider_available(&registry, alias, destination, &context)?;
        ensure_provider_allowed(policy, alias, &context)?;
        match call.kind {
            CallKind::Agent => ensure_agent_capable(alias, provider.as_ref(), &call.prompt)?,
            CallKind::Judge => {
                ensure_judge_grant_allows(&pkg.manifest, alias, &call.prompt, &context)?;
            }
        }
    }

    Ok(())
}

pub fn validate_run_bindings(
    pkg: &WorkflowPackage,
    source: &Path,
    roles: &BTreeMap<String, String>,
    authoring: bool,
) -> Result<(), String> {
    if roles.is_empty() {
        return Ok(());
    }

    let (cfg, _) = UserConfig::load_with_defaults(Some(source))?;
    let registry = ProviderRegistry::from_user_config(&cfg, Arc::new(MapSecretProvider::new()));
    let calls = if authoring {
        Vec::new()
    } else {
        collect_provider_calls(pkg)
    };

    for (prompt, alias) in roles {
        validate_role_entry(prompt, alias, &format!("{prompt}={alias}"))?;
        let context = format!("role binding `{prompt}={alias}`");
        let provider = ensure_provider_available(&registry, alias, source, &context)?;
        if authoring {
            continue;
        }
        let tpl = pkg.prompts.get(prompt).ok_or_else(|| {
            format!(
                "role binding `{prompt}={alias}` references unknown prompt `{prompt}` in workflow `{}`",
                pkg.manifest.name
            )
        })?;
        ensure_provider_allowed(&pkg.manifest.providers, alias, &context)?;
        let is_agent = tpl.meta.output.is_some()
            || calls
                .iter()
                .any(|call| call.kind == CallKind::Agent && call.prompt == *prompt);
        if is_agent {
            ensure_agent_capable(alias, provider.as_ref(), prompt)?;
        }
        let is_judge = !tpl.meta.questions.is_empty()
            || calls
                .iter()
                .any(|call| call.kind == CallKind::Judge && call.prompt == *prompt);
        if is_judge {
            ensure_judge_grant_allows(&pkg.manifest, alias, prompt, &context)?;
        }
    }

    Ok(())
}

/// Load destination providers without walking up to ancestor `lazyhand.toml` files.
/// Uses user config only when `destination/lazyhand.toml` is absent.
fn load_destination_config(destination: &Path) -> Result<UserConfig, String> {
    let workspace_root = destination
        .join("lazyhand.toml")
        .is_file()
        .then_some(destination);
    let loaded = load_effective_config(workspace_root)?;
    let mut cfg: UserConfig = loaded
        .raw
        .try_into()
        .map_err(|e| format!("invalid merged provider config: {e}"))?;
    if let Some(existing) = cfg.providers.get_mut("ollama") {
        if let Some(env_url) = resolve_ollama_env_url() {
            existing.base_url = Some(env_url);
        } else if existing.base_url.is_none() {
            existing.base_url = Some(DEFAULT_OLLAMA_URL.into());
        }
    }
    Ok(cfg)
}

fn validate_role_entry(prompt: &str, alias: &str, raw: &str) -> Result<(), String> {
    if prompt.is_empty() || prompt.chars().any(char::is_whitespace) {
        return Err(format!(
            "invalid prompt name `{prompt}` in role binding `{raw}`"
        ));
    }
    if !valid_alias(alias) {
        return Err(format!(
            "invalid provider alias `{alias}` in role binding `{raw}`"
        ));
    }
    Ok(())
}

fn effective_model(def: &ProviderDef, provider: &dyn DecisionProvider) -> Option<String> {
    if let Some(model) = def
        .model
        .as_deref()
        .map(str::trim)
        .filter(|model| !model.is_empty())
    {
        return Some(model.to_string());
    }
    if let Some(cli) = provider.cli_agent()
        && !cli.model.trim().is_empty()
    {
        return Some(cli.model);
    }
    if let Some(agent) = provider.as_agent()
        && !agent.model().trim().is_empty()
    {
        return Some(agent.model().to_string());
    }
    None
}

fn ensure_provider_available(
    registry: &ProviderRegistry,
    alias: &str,
    root: &Path,
    context: &str,
) -> Result<Arc<dyn DecisionProvider>, String> {
    registry.get(alias).map_err(|_| {
        format!(
            "{context} references unknown provider `{alias}` for `{}`",
            root.display()
        )
    })
}

fn ensure_provider_allowed(
    policy: &ProviderPolicy,
    alias: &str,
    context: &str,
) -> Result<(), String> {
    if !policy.allow.is_empty() && !policy.allow.iter().any(|allowed| allowed == alias) {
        return Err(format!(
            "{context} uses provider `{alias}` which is not in allowed providers {:?}",
            policy.allow
        ));
    }
    Ok(())
}

fn ensure_agent_capable(
    alias: &str,
    provider: &dyn DecisionProvider,
    prompt: &str,
) -> Result<(), String> {
    if provider.as_agent().is_none() && provider.cli_agent().is_none() {
        return Err(format!(
            "provider `{alias}` for agent prompt `{prompt}` does not support agent tool calling"
        ));
    }
    Ok(())
}

fn ensure_judge_grant_allows(
    manifest: &Manifest,
    alias: &str,
    prompt: &str,
    context: &str,
) -> Result<(), String> {
    if let Some(rule) = manifest.approvals.rules.iter().find(|rule| {
        rule.action == ActionKind::JudgeCall
            && rule.effect == RuleEffect::Deny
            && judge_when_matches(&rule.when, alias, prompt)
    }) {
        let reason = rule
            .reason
            .as_deref()
            .map(|r| format!(": {r}"))
            .unwrap_or_default();
        return Err(format!(
            "{context} is denied by manifest judge.call rule for provider `{alias}` and prompt `{prompt}`{reason}"
        ));
    }

    let judge_grants: Vec<_> = manifest
        .grants
        .iter()
        .filter(|grant| grant.action == ActionKind::JudgeCall)
        .collect();
    if judge_grants.is_empty() {
        return Ok(());
    }
    let granted = judge_grants
        .iter()
        .any(|grant| judge_when_matches(&grant.when, alias, prompt));
    let asked = manifest.approvals.rules.iter().any(|rule| {
        rule.action == ActionKind::JudgeCall
            && rule.effect == RuleEffect::Ask
            && judge_when_matches(&rule.when, alias, prompt)
    });
    if !granted && !asked {
        return Err(format!(
            "{context} uses provider `{alias}` for prompt `{prompt}` which is not covered by manifest judge.call grants"
        ));
    }
    Ok(())
}

fn judge_when_matches(when: &WhenSpec, alias: &str, prompt: &str) -> bool {
    let provider_ok = when
        .provider
        .as_ref()
        .is_none_or(|providers| providers.iter().any(|p| p == "*" || p == alias));
    let prompt_ok = when
        .prompt
        .as_ref()
        .is_none_or(|prompts| prompts.iter().any(|p| p == "*" || p == prompt));
    provider_ok && prompt_ok
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CallKind {
    Agent,
    Judge,
}

impl CallKind {
    fn label(self) -> &'static str {
        match self {
            Self::Agent => "agent.run",
            Self::Judge => "judge",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProviderCall {
    kind: CallKind,
    prompt: String,
    provider: Option<String>,
    line: usize,
}

fn collect_provider_calls(pkg: &WorkflowPackage) -> Vec<ProviderCall> {
    let mut calls = Vec::new();
    scan_source(&pkg.lua_source.text, &mut calls);
    for path in pkg.required_lua_files() {
        if path == pkg.lua_source.path {
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(&path) {
            scan_source(&text, &mut calls);
        }
    }
    calls
}

fn scan_source(src: &str, out: &mut Vec<ProviderCall>) {
    for call in scan_agent_calls(src) {
        out.push(ProviderCall {
            kind: CallKind::Agent,
            prompt: call.prompt,
            provider: call.provider,
            line: call.line,
        });
    }
    for call in scan_judge_calls(src) {
        out.push(ProviderCall {
            kind: CallKind::Judge,
            prompt: call.prompt,
            provider: call.provider,
            line: call.line,
        });
    }
}

#[cfg(test)]
mod tests;
