mod app;
mod catalog;
mod drafts;
mod editor;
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

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Result, ensure};
use clap::Args;

use crate::commands::run::RunArgs;
use app::{App, Effect};
use catalog::Catalog;

#[derive(Args)]
pub(crate) struct TuiArgs {
    /// Workspace, member, draft, or standalone harness directory.
    path: Option<PathBuf>,
}

pub(super) fn execute(args: TuiArgs) -> Result<ExitCode> {
    open(args.path.as_deref().unwrap_or(Path::new(".")), None)
}

pub(super) fn open(path: &Path, args: Option<RunArgs>) -> Result<ExitCode> {
    let catalog = Catalog::discover(path)?;
    if args.is_some() {
        ensure!(
            lazyhand_format::is_harness_dir(path),
            "{} is not a harness",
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
