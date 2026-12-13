pub(crate) mod check;
pub(crate) mod grants;
pub(crate) mod graph;
pub(crate) mod harness;
pub(crate) mod init;
pub(crate) mod init_lsp;
pub(crate) mod mcp;
pub(crate) mod providers;
pub(crate) mod repl;
pub(crate) mod run;
pub(crate) mod spec;
pub(crate) mod test;
pub(crate) mod trace;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Result, bail};
use lazyhand_format::{Workspace, generate_manifest_schema, is_harness_dir};

use crate::cli::Commands;

pub(crate) fn resolve_harness_dir(target: Option<PathBuf>) -> Result<PathBuf> {
    let cwd = std::env::current_dir()?;
    match target {
        None => {
            if let Some(dir) = find_enclosing_harness(&cwd) {
                return Ok(dir);
            }
            bail!(
                "no harness found in `{}` (expected `manifest.yaml` and `harness.lua`); pass a harness path or run `lazyhand init`",
                cwd.display()
            )
        }
        Some(raw) => {
            if raw.exists() {
                return Ok(raw);
            }
            let name = raw.to_string_lossy();
            let trimmed = name.trim();
            if let Some(workspace) = Workspace::discover(&cwd) {
                let members = workspace.members().map_err(anyhow::Error::msg)?;
                if let Some(member) = members.iter().find(|m| m.name == trimmed) {
                    return Ok(member.dir.clone());
                }
                if members.is_empty() {
                    bail!(
                        "harness `{trimmed}` not found (no harnesses registered in workspace `{}`)",
                        workspace.root
                    );
                }
                let known: Vec<&str> = members.iter().map(|m| m.name.as_str()).collect();
                bail!(
                    "harness `{trimmed}` not found (known workspace harnesses: {})",
                    known.join(", ")
                );
            }
            bail!("harness `{trimmed}` does not exist (and no workspace `lazyhand.toml` found)")
        }
    }
}

fn find_enclosing_harness(start: &Path) -> Option<PathBuf> {
    let stop_at = Workspace::discover(start).map(|w| w.root.into_std_path_buf());
    let mut cur = start.to_path_buf();
    loop {
        if is_harness_dir(&cur) {
            return Some(cur);
        }
        if stop_at.as_deref() == Some(cur.as_path()) {
            return None;
        }
        if !cur.pop() {
            return None;
        }
    }
}

pub(crate) async fn dispatch(command: Commands) -> Result<ExitCode> {
    match command {
        Commands::Init(args) => init::execute(args),
        Commands::Check(args) => check::execute(args).await,
        Commands::Graph(args) => graph::execute(args),
        Commands::Run(args) => run::execute(args).await,
        Commands::Test(args) => test::execute(args).await,
        Commands::Trace(args) => trace::execute(args),
        Commands::Repl(args) => repl::execute(args).await,
        Commands::Providers(args) => providers::execute(args).await,
        Commands::InitLsp(args) => init_lsp::execute(args),
        Commands::Schema => {
            let schema = generate_manifest_schema();
            println!("{}", serde_json::to_string_pretty(&schema)?);
            Ok(ExitCode::SUCCESS)
        }
        Commands::Grants(args) => grants::execute(args),
        Commands::Spec(args) => spec::execute(args),
        Commands::Harness(args) => harness::execute(args).await,
        Commands::Mcp(args) => mcp::execute(args).await,
    }
}
