use lazyhand_format::{
    ActionKind, ApprovalChannelType, EffectiveConfig, GrantDuration, McpAllow, RuleEffect,
    WhenSpec, WorkflowPackage,
};
use lazyhand_policy::ProjectAccess;
use lazyhand_providers::{ProviderKind, UserConfig, extract_host_from_url};

use crate::ExecutionContext;

pub fn project_access_summary(pkg: &WorkflowPackage, ctx: &ExecutionContext) -> String {
    project_access_preview(pkg, ctx)
        .into_iter()
        .map(|(label, value)| format!("{label}: {value}"))
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn project_access_preview(
    pkg: &WorkflowPackage,
    ctx: &ExecutionContext,
) -> Vec<(&'static str, String)> {
    let config = UserConfig::load_with_defaults(Some(pkg.root.as_std_path()))
        .map(|(config, _)| config)
        .unwrap_or_default();
    let mut access = review(
        pkg,
        ctx,
        &EffectiveConfig::from_manifest(&pkg.manifest),
        ctx.roles.get("default").map(String::as_str),
        None,
        &config,
    );
    access
        .details
        .insert(0, ("Source", access.source.display().to_string()));
    access.details
}

pub(super) fn review(
    pkg: &WorkflowPackage,
    ctx: &ExecutionContext,
    effective: &EffectiveConfig,
    provider: Option<&str>,
    approval_override: Option<ApprovalChannelType>,
    config: &UserConfig,
) -> ProjectAccess {
    let mut warnings = Vec::new();
    let mut details = Vec::new();
    let home = std::env::home_dir().and_then(|path| dunce::canonicalize(path).ok());
    if ctx.run_dir.parent().is_none() {
        warnings.push(
            "This is the filesystem root. Cancel and choose a project folder instead.".into(),
        );
    } else if home.as_deref().is_some_and(|path| path == ctx.run_dir) {
        warnings.push(
            "This is your home folder. Cancel and choose a project folder to limit access.".into(),
        );
    }

    let default = provider.or(effective.providers.default.as_deref());
    if let Some(alias) = default {
        details.push((
            "Default model",
            provider_label(config, alias, ctx.restricted),
        ));
        if let Some(def) = config.providers.get(alias) {
            if ctx.restricted && def.kind == ProviderKind::GrokCli {
                warnings.push(format!(
                    "{alias} uses the legacy CLI. Restricted runs require isolated grok_build or an API provider."
                ));
            } else if let Some(issue) = def.availability_issue(ctx.restricted) {
                let issue = issue.trim().trim_end_matches('.');
                if !issue.is_empty() {
                    warnings.push(format!("{alias}: {issue}."));
                }
            }
        }
    }
    for (role, alias) in &ctx.roles {
        if role != "default" {
            let label = if ctx.authoring { "Draft role" } else { "Role" };
            details.push((
                label,
                format!("{role} → {}", provider_label(config, alias, ctx.restricted)),
            ));
        }
    }
    if let Some(existing) = &ctx.existing_workflow {
        details.push((
            "Shares with model",
            format!(
                "Source files for {}",
                existing["name"].as_str().unwrap_or("the selected workflow")
            ),
        ));
    }
    if ctx.authoring {
        details.push((
            "Drafts",
            "Only in the workspace you confirm after reviewing the plan.".into(),
        ));
    }
    let blocked = |action| {
        (ctx.restricted && action == ActionKind::DisableStrictMode)
            || (ctx.authoring
                && matches!(
                    action,
                    ActionKind::FsWrite | ActionKind::ShellRun | ActionKind::WorkflowRun
                ))
            || (ctx.restricted
                && !ctx.authoring
                && matches!(
                    action,
                    ActionKind::DraftsWrite | ActionKind::DraftsCheck | ActionKind::DraftsTest
                ))
    };
    let mut shell = false;
    for grant in &effective.grants {
        if blocked(grant.action) {
            continue;
        }
        shell |= grant.action == ActionKind::ShellRun;
        let mut label = describe(grant.action, &grant.when);
        if grant.duration == GrantDuration::Once {
            label.push_str(" (once)");
        } else if let Some(max) = grant.max_uses {
            label.push_str(&format!(" (up to {max} uses)"));
        }
        details.push(("Granted", label));
    }
    for rule in &effective.approvals.rules {
        if blocked(rule.action) {
            continue;
        }
        let label = describe(rule.action, &rule.when);
        if rule.effect == RuleEffect::Deny {
            details.push(("Denied", label));
            continue;
        }
        shell |= rule.action == ActionKind::ShellRun;
        let channel = rule
            .channel
            .as_deref()
            .or(effective.approvals.default_channel.as_deref())
            .unwrap_or("terminal");
        let route = approval_override.or_else(|| {
            effective
                .approvals
                .channels
                .get(channel)
                .map(|spec| spec.channel_type)
        });
        let decision = match route.unwrap_or_default() {
            ApprovalChannelType::Terminal => "May ask",
            ApprovalChannelType::Allow => "Auto-approved",
            ApprovalChannelType::Deny => "Auto-denied",
            ApprovalChannelType::Scripted => "Script decides",
        };
        details.push((decision, label));
    }
    let folders = &effective.limits.folders;
    if !folders.read.is_empty() {
        details.push(("Read within", paths(&folders.read)));
    }
    if !ctx.authoring && !folders.write.is_empty() {
        details.push(("Write within", paths(&folders.write)));
    }
    if !effective.limits.hosts.is_empty() {
        details.push(("HTTP hosts", effective.limits.hosts.join(", ")));
    }
    if !pkg.manifest.secrets.is_empty() {
        details.push((
            "Secret names",
            pkg.manifest
                .secrets
                .keys()
                .cloned()
                .collect::<Vec<_>>()
                .join(", "),
        ));
    }
    for (server, tools) in &effective.mcp {
        let tools = match tools {
            McpAllow::All => "all tools".to_owned(),
            McpAllow::Tools(names) => names.join(", "),
        };
        details.push(("MCP tools", format!("{server}: {tools}")));
    }
    let aliases: Vec<_> =
        if effective.providers.allow.is_empty() && (default.is_some() || !pkg.prompts.is_empty()) {
            config.providers.keys().collect()
        } else {
            effective.providers.allow.iter().collect()
        };
    for alias in aliases {
        if Some(alias.as_str()) != default && !ctx.roles.values().any(|assigned| assigned == alias)
        {
            details.push((
                "Other provider",
                provider_label(config, alias, ctx.restricted),
            ));
        }
    }
    if ctx.authoring {
        details.push((
            "Blocked",
            "Direct project writes, shell commands and child workflows.".into(),
        ));
    } else if ctx.restricted && shell {
        details.push((
            "Commands",
            "Linux sandbox only; commands have no network access.".into(),
        ));
    }
    if ctx.restricted && !effective.mcp.is_empty() {
        details.push((
            "MCP transport",
            "HTTP only; local stdio servers are blocked.".into(),
        ));
    }
    ProjectAccess {
        workflow: pkg.manifest.name.clone(),
        source: pkg.root.as_std_path().to_path_buf(),
        target: ctx.run_dir.clone(),
        warnings,
        details,
    }
}

fn provider_label(config: &UserConfig, alias: &str, restricted: bool) -> String {
    let Some(def) = config.providers.get(alias) else {
        return alias.to_owned();
    };
    let mut label = alias.to_owned();
    if let Some(model) = def
        .model
        .as_deref()
        .map(str::trim)
        .filter(|model| !model.is_empty())
    {
        label.push_str(&format!(" · {model}"));
    }
    if let Some(host) = def.base_url.as_deref().and_then(extract_host_from_url) {
        label.push_str(&format!(" · {host}"));
    }
    if let Some(key) = &def.api_key {
        label.push_str(&format!(" · secret: {}", key.secret));
    }
    if restricted && def.kind == ProviderKind::GrokCli {
        label.push_str(" (CLI unavailable)");
        return label;
    }
    label.push_str(&format!(" · {}", def.usage_label()));
    if def.kind == ProviderKind::GrokBuild {
        label.push_str(" · isolated CLI with network access");
    }
    if let Some(issue) = def.availability_issue(restricted) {
        label.push_str(&format!(" ({issue})"));
    }
    label
}

fn paths(values: &[String]) -> String {
    values
        .iter()
        .map(|path| match path.as_str() {
            "." | "./" => "project folder",
            "workflow://" => "workflow folder",
            other => other,
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn describe(action: ActionKind, when: &WhenSpec) -> String {
    let mut filters = Vec::new();
    for (label, values) in [
        ("within", &when.path_within),
        ("working folder", &when.dir),
        ("program", &when.program),
        ("host", &when.host),
        ("provider", &when.provider),
        ("prompt", &when.prompt),
        ("secret", &when.secret),
        ("target", &when.target),
        ("server", &when.server),
        ("tool", &when.tool),
        ("name", &when.custom_name),
    ] {
        if let Some(values) = values {
            let list = if values.is_empty() {
                "none".into()
            } else if matches!(label, "within" | "working folder") {
                paths(values)
            } else {
                values.join(", ")
            };
            filters.push(format!("{label}: {list}"));
        }
    }
    let action = lazyhand_policy::action_label(action);
    if filters.is_empty() {
        action.into()
    } else {
        format!("{action} ({})", filters.join("; "))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use camino::Utf8Path;
    use serde_json::json;

    use super::*;

    fn test_package(dir: &std::path::Path, manifest_extra: &str) -> WorkflowPackage {
        std::fs::write(
            dir.join("manifest.yaml"),
            format!("schema: lazyhand/1\nname: demo\nversion: 1.0.0\n{manifest_extra}"),
        )
        .unwrap();
        std::fs::write(
            dir.join("workflow.lua"),
            "function workflow.main() return {} end\n",
        )
        .unwrap();
        WorkflowPackage::load(Utf8Path::from_path(dir).unwrap()).unwrap()
    }

    fn restricted_context(target: &std::path::Path) -> ExecutionContext {
        ExecutionContext {
            run_dir: target.to_path_buf(),
            restricted: true,
            authoring: false,
            existing_workflow: None,
            provider_inventory: json!({}),
            roles: BTreeMap::new(),
        }
    }

    #[test]
    fn consent_review_exposes_bedrock_and_grok_build_billing_region_and_profile() {
        let root = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        let pkg = test_package(
            root.path(),
            "providers:\n  default: aws\n  allow: [aws, aws_chain, gb]\n",
        );
        let config: UserConfig = serde_json::from_value(json!({
            "providers": {
                "aws": {
                    "kind": "bedrock",
                    "model": "anthropic.claude-sonnet-4-6",
                    "region": "us-east-1",
                    "profile": "work"
                },
                "aws_chain": {
                    "kind": "bedrock",
                    "model": "anthropic.claude-sonnet-4-6",
                    "region": "eu-west-1"
                },
                "gb": {
                    "kind": "grok_build",
                    "model": "grok-4.7"
                },
                "gb_invalid": {
                    "kind": "grok_build",
                    "model": "not-a-grok-model"
                }
            }
        }))
        .unwrap();
        let effective = EffectiveConfig::from_manifest(&pkg.manifest);
        let mut ctx = restricted_context(target.path());
        ctx.roles.insert("review".into(), "gb".into());

        let access = review(&pkg, &ctx, &effective, None, None, &config);
        let details = access
            .details
            .iter()
            .map(|(k, v)| format!("{k}: {v}"))
            .collect::<Vec<_>>()
            .join("\n");
        for expected in [
            "Default model: aws · anthropic.claude-sonnet-4-6 · AWS billing · work · us-east-1",
            "Role: review → gb · grok-4.7 · Grok Build · subscription",
            "Other provider: aws_chain · anthropic.claude-sonnet-4-6 · AWS billing · AWS credential chain · eu-west-1",
        ] {
            assert!(details.contains(expected), "{expected}: {details}");
        }
        assert!(access.warnings.is_empty(), "{:?}", access.warnings);

        let invalid = review(&pkg, &ctx, &effective, Some("gb_invalid"), None, &config);
        let invalid_default = invalid
            .details
            .iter()
            .find(|(k, _)| *k == "Default model")
            .map(|(_, v)| v.as_str())
            .unwrap();
        assert!(
            invalid_default.contains("Grok Build · subscription")
                && invalid_default.contains("grok-4.7"),
            "{invalid_default}"
        );
        assert!(
            invalid
                .warnings
                .iter()
                .any(|w| w.contains("gb_invalid") && w.contains("grok-4.7")),
            "{:?}",
            invalid.warnings
        );
    }

    #[test]
    fn consent_review_preserves_restricted_cli_warning_and_label() {
        let root = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        let pkg = test_package(
            root.path(),
            "providers:\n  default: local_cli\n  allow: [local_cli, reviewer]\n",
        );
        let config: UserConfig = serde_json::from_value(json!({
            "providers": {
                "local_cli": { "kind": "grok_cli" },
                "reviewer": {
                    "kind": "openai_compat",
                    "model": "review-model",
                    "base_url": "https://user:password@api.example.com/v1?token=hidden",
                    "api_key": { "secret": "REVIEW_KEY" }
                }
            }
        }))
        .unwrap();
        let effective = EffectiveConfig::from_manifest(&pkg.manifest);
        let mut ctx = restricted_context(target.path());
        ctx.roles.insert("qa".into(), "reviewer".into());

        let access = review(&pkg, &ctx, &effective, None, None, &config);
        let details = access
            .details
            .iter()
            .map(|(k, v)| format!("{k}: {v}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            details.contains("Default model: local_cli (CLI unavailable)"),
            "{details}"
        );
        assert!(
            details.contains("qa → reviewer · review-model · api.example.com")
                && details.contains("secret: REVIEW_KEY")
                && details.contains("API billing"),
            "{details}"
        );
        assert!(
            !details.contains("password") && !details.contains("hidden"),
            "{details}"
        );
        assert!(
            access
                .warnings
                .iter()
                .any(|w| w.contains("Restricted runs require isolated grok_build")),
            "{:?}",
            access.warnings
        );
    }
}
