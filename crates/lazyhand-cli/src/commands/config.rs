use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Result, bail};
use clap::Args;
use lazyhand_format::{config_form_spec, load_effective_config, validate_form_value};

#[derive(Args)]
pub(crate) struct ConfigArgs {
    /// Edit the user-global config.
    #[arg(long, conflicts_with = "workspace")]
    pub(crate) user: bool,

    /// Edit the workspace `lazyhand.toml`.
    #[arg(long)]
    pub(crate) workspace: bool,
}

pub(crate) fn execute(args: ConfigArgs) -> Result<ExitCode> {
    let cwd = std::env::current_dir()?;
    let loaded = load_effective_config(Some(&cwd)).map_err(anyhow::Error::msg)?;
    let path = if args.user
        || (!args.workspace && loaded.workspace_path.as_ref().is_none_or(|p| !p.is_file()))
    {
        loaded
            .user_path
            .clone()
            .ok_or_else(|| anyhow::anyhow!("no user config directory is available"))?
    } else {
        loaded
            .workspace_path
            .clone()
            .unwrap_or_else(|| cwd.join("lazyhand.toml"))
    };
    if !io::stdin().is_terminal() {
        bail!("lazyhand config requires an interactive terminal");
    }
    let spec = config_form_spec();
    let mut values = Vec::new();
    for field in spec.fields {
        print!("{} [{}]: ", field.label, field.default.unwrap_or(""));
        io::stdout().flush()?;
        let mut line = String::new();
        io::stdin().read_line(&mut line)?;
        let value = if line.trim().is_empty() {
            field.default.unwrap_or("").to_string()
        } else {
            line.trim().to_string()
        };
        validate_form_value(field, &value).map_err(anyhow::Error::msg)?;
        values.push((field.id, value));
    }
    write_fields(&path, &values)?;
    println!("Wrote {}", path.display());
    Ok(ExitCode::SUCCESS)
}

pub(crate) fn write_fields(path: &PathBuf, values: &[(&str, String)]) -> Result<()> {
    let mut root: toml::Value = if path.is_file() {
        toml::from_str(&std::fs::read_to_string(path)?)?
    } else {
        toml::Value::Table(toml::Table::new())
    };
    let table = root
        .as_table_mut()
        .ok_or_else(|| anyhow::anyhow!("{} is not a TOML table", path.display()))?;
    for (id, value) in values {
        if value.is_empty() {
            continue;
        }
        let mut parts = id.split('.');
        let Some(section) = parts.next() else {
            continue;
        };
        let Some(key) = parts.next() else {
            table.insert(section.to_string(), toml::Value::String(value.clone()));
            continue;
        };
        let entry = table
            .entry(section.to_string())
            .or_insert_with(|| toml::Value::Table(toml::Table::new()));
        if let Some(inner) = entry.as_table_mut() {
            inner.insert(key.to_string(), toml::Value::String(value.clone()));
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut body = toml::to_string_pretty(&root)?;
    if path.is_file() {
        let existing = std::fs::read_to_string(path)?;
        let header: String = existing
            .lines()
            .take_while(|line| line.starts_with("#:schema ") || line.trim().is_empty())
            .map(|line| format!("{line}\n"))
            .collect();
        if header.contains("#:schema ") {
            body = format!("{header}{body}");
        }
    }
    std::fs::write(path, body)?;
    Ok(())
}
