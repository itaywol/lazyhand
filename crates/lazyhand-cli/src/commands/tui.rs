mod app;
mod catalog;
mod commands;
mod drafts;
mod editor;
mod external_editor;
mod keymap;
mod layout;
mod modals;
mod panes;
mod session;
mod terminal;
#[cfg(test)]
mod tests;
mod theme;
mod ui;
mod workspaces;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Result, ensure};
use clap::Args;

use crate::commands::run::RunArgs;
use app::{App, Effect};
use catalog::Catalog;

#[derive(Args)]
pub(crate) struct TuiArgs {
    /// Local directories (projects, members, drafts, or standalone workflows).
    #[arg(value_name = "[ALIAS=]PATH")]
    paths: Vec<PathBuf>,

    /// Browse a running `lazyhand daemon`. Repeat for multiple daemons.
    #[cfg(feature = "remote")]
    #[arg(long, value_name = "[ALIAS=]URL")]
    connect: Vec<String>,

    /// Bearer token secret name, never its value. Specify the alias with multiple daemons.
    #[cfg(feature = "remote")]
    #[arg(long, value_name = "[ALIAS=]SECRET", requires = "connect")]
    token: Vec<String>,
}

pub(super) async fn execute(args: TuiArgs) -> Result<ExitCode> {
    let entries = args.entries()?;
    terminal::run(App::from_catalogs(workspaces::open(entries)?, None))?;
    Ok(ExitCode::SUCCESS)
}

pub(super) fn open(path: &Path, args: Option<RunArgs>) -> Result<ExitCode> {
    let catalog = Catalog::discover(path)?;
    if args.is_some() {
        ensure!(
            lazyhand_format::is_workflow_dir(path),
            "{} is not a workflow",
            path.display()
        );
    }
    terminal::run(App::new(catalog, args))?;
    Ok(ExitCode::SUCCESS)
}

fn next(index: usize, len: usize, forward: bool) -> usize {
    if len == 0 {
        return 0;
    }
    (index + if forward { 1 } else { len - 1 }) % len
}
