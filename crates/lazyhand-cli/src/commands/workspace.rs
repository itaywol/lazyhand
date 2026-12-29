use std::fmt::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Result;
use clap::{Args, Subcommand, ValueEnum};
use lazyhand_format::WorkspaceSet;
use serde_json::json;

#[derive(Args)]
pub(crate) struct WorkspaceArgs {
    #[command(subcommand)]
    pub(crate) command: WorkspaceCommand,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub(crate) enum ListFormat {
    #[default]
    Text,
    Json,
}

#[derive(Subcommand)]
pub(crate) enum WorkspaceCommand {
    /// Register a local workspace directory under an alias.
    Add {
        /// Alias for the workspace (letters, digits, `-`, `_`).
        alias: String,
        /// Path to the workspace directory.
        path: PathBuf,
    },
    /// List known local workspaces.
    #[command(visible_alias = "ls")]
    List {
        /// Output format (`text` or `json`).
        #[arg(long, value_enum, default_value_t = ListFormat::Text)]
        format: ListFormat,
    },
    /// Remove a registered workspace alias.
    #[command(visible_alias = "rm")]
    Remove {
        /// Registered workspace alias to remove.
        alias: String,
    },
}

pub(crate) fn execute(args: WorkspaceArgs) -> Result<ExitCode> {
    let cwd = std::env::current_dir()?;
    match args.command {
        WorkspaceCommand::Add { alias, path } => {
            let mut set = WorkspaceSet::load(&cwd).map_err(anyhow::Error::msg)?;
            set.add(&alias, &path).map_err(anyhow::Error::msg)?;
            let display_root = set
                .entry(&alias)
                .map(|entry| entry.root.display().to_string())
                .unwrap_or_else(|| path.display().to_string());
            println!("added workspace `{alias}` -> {display_root}");
            Ok(ExitCode::SUCCESS)
        }
        WorkspaceCommand::List { format } => {
            let set = WorkspaceSet::load(&cwd).map_err(anyhow::Error::msg)?;
            print!("{}", format_list(&set, format)?);
            Ok(ExitCode::SUCCESS)
        }
        WorkspaceCommand::Remove { alias } => {
            let mut set = WorkspaceSet::load(&cwd).map_err(anyhow::Error::msg)?;
            set.remove(&alias).map_err(anyhow::Error::msg)?;
            println!("removed workspace `{alias}`");
            Ok(ExitCode::SUCCESS)
        }
    }
}

pub(crate) fn format_list(set: &WorkspaceSet, format: ListFormat) -> Result<String> {
    match format {
        ListFormat::Text => {
            let width = set
                .entries
                .iter()
                .map(|entry| entry.alias.len())
                .max()
                .unwrap_or(0);
            let mut out = String::new();
            for (idx, entry) in set.entries.iter().enumerate() {
                let status = if entry.available {
                    "available"
                } else {
                    "missing"
                };
                let aliases = set.aliases_for_entry(idx);
                if aliases.len() > 1 {
                    let extras = aliases[1..].join(", ");
                    let _ = writeln!(
                        out,
                        "{:<width$}  {:<9}  {} (aliases: {extras})",
                        entry.alias,
                        status,
                        entry.root.display(),
                        width = width
                    );
                } else {
                    let _ = writeln!(
                        out,
                        "{:<width$}  {:<9}  {}",
                        entry.alias,
                        status,
                        entry.root.display(),
                        width = width
                    );
                }
            }
            Ok(out)
        }
        ListFormat::Json => {
            let rows: Vec<_> = set
                .entries
                .iter()
                .enumerate()
                .map(|(idx, entry)| {
                    let source = set.entry_source(idx).map(|src| src.as_str());
                    let aliases = set.aliases_for_entry(idx);
                    json!({
                        "alias": entry.alias,
                        "root": entry.root,
                        "available": entry.available,
                        "source": source,
                        "aliases": aliases,
                    })
                })
                .collect();
            let mut text = serde_json::to_string_pretty(&rows)?;
            text.push('\n');
            Ok(text)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Wrapper {
        #[command(subcommand)]
        cmd: WorkspaceCommand,
    }

    #[test]
    fn parses_workspace_subcommands_and_aliases() {
        let add = Wrapper::try_parse_from(["ws", "add", "team", "/tmp/team"]).unwrap();
        assert!(matches!(
            add.cmd,
            WorkspaceCommand::Add { alias, path } if alias == "team" && path == std::path::Path::new("/tmp/team")
        ));

        let ls = Wrapper::try_parse_from(["ws", "ls", "--format", "json"]).unwrap();
        assert!(matches!(
            ls.cmd,
            WorkspaceCommand::List {
                format: ListFormat::Json
            }
        ));

        let rm = Wrapper::try_parse_from(["ws", "rm", "team"]).unwrap();
        assert!(matches!(rm.cmd, WorkspaceCommand::Remove { alias } if alias == "team"));
    }
}
