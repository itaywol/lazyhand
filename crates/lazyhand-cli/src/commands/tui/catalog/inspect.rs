use std::fmt::Write;

use anyhow::Result;
use lazyhand_format::{WorkflowPackage, format_grant};
use lazyhand_providers::UserConfig;
use serde_json::Value;

use super::Catalog;

fn settings(settings: &impl serde::Serialize) -> Result<String> {
    fn omit_unset(value: &mut Value) {
        match value {
            Value::Object(fields) => {
                fields.retain(|_, field| !field.is_null());
                fields.values_mut().for_each(omit_unset);
            }
            Value::Array(items) => items.iter_mut().for_each(omit_unset),
            _ => {}
        }
    }
    let mut value = serde_json::to_value(settings)?;
    omit_unset(&mut value);
    Ok(serde_json::to_string_pretty(&value)?)
}

pub fn inspect(
    pkg: &WorkflowPackage,
    catalog: &Catalog,
    provider: Option<&str>,
) -> Result<Vec<(&'static str, String)>> {
    let m = &pkg.manifest;
    let overview = format!(
        "{}  v{}\n{}\n\nWorkflow    {}\nWorkspace  {}\nLazyhand   v{}\n\nInputs     {}\nOutputs    {}\nStrict     {}",
        m.name,
        m.version,
        m.description.as_deref().unwrap_or_default(),
        pkg.root,
        catalog.root.display(),
        env!("CARGO_PKG_VERSION"),
        m.inputs.len(),
        m.outputs.len(),
        m.strict
    );
    let active = provider
        .or(m.providers.default.as_deref())
        .unwrap_or("none");
    let mut models = format!(
        "Selected provider: {active}\nAllow: {:?}\n\nConfigured providers\n",
        m.providers.allow
    );
    match UserConfig::load_with_defaults(Some(pkg.root.as_std_path())) {
        Ok((cfg, _)) => {
            for (name, def) in cfg.providers {
                let model = def.model.as_deref().unwrap_or("default model");
                write!(models, "{name}  {model}")?;
                let usage = def.usage_label();
                let usage = usage.trim();
                if !usage.is_empty() {
                    write!(models, "  ·  {usage}")?;
                }
                if let Some(issue) = def.availability_issue(false) {
                    let issue = issue.trim().trim_end_matches('.');
                    if !issue.is_empty() {
                        write!(models, "  ·  ! {issue}")?;
                    }
                }
                writeln!(models)?;
            }
        }
        Err(err) => writeln!(models, "{err}")?,
    }
    let mut access = format!(
        "Grants: {}  ·  Overlays: {}\n",
        m.grants.len(),
        pkg.overlay_paths.len()
    );
    for path in &pkg.overlay_paths {
        writeln!(access, "  {path}")?;
    }
    for grant in &m.grants {
        writeln!(access, "  {}", format_grant(grant))?;
    }
    if let Some(ws) = &catalog.workspace {
        let approvals = ws.approvals().map_err(anyhow::Error::msg)?;
        if let Some(channel) = approvals.channel {
            writeln!(access, "\nWorkspace approvals: {channel:?}")?;
        }
        if approvals.telegram.enabled {
            writeln!(
                access,
                "Telegram approvals: {} allowed chat(s)",
                approvals.telegram.allowed_chat_ids.len()
            )?;
        }
    }
    writeln!(access, "\nApprovals\n{}", settings(&m.approvals)?)?;
    let limits = format!(
        "Limits\n{}\n\nMCP\n{}",
        settings(&m.limits)?,
        settings(&m.mcp)?
    );
    let mut runs = String::new();
    for run in catalog.history(pkg, 5)? {
        writeln!(runs, "{}\n{}\n", run.label, run.summary)?;
    }
    if runs.is_empty() {
        runs.push_str("No recorded runs");
    }
    Ok(vec![
        ("Overview", overview),
        ("Models", models),
        ("Permissions", access),
        ("Limits", limits),
        ("Runs", runs),
    ])
}
