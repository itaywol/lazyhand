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

    /// Attach to a running `lazyhand daemon` and browse its harness catalog.
    #[cfg(feature = "remote")]
    #[arg(long, value_name = "URL", conflicts_with = "path")]
    connect: Option<String>,

    /// Secret name for the daemon bearer token. Used with `--connect`.
    #[cfg(feature = "remote")]
    #[arg(long, value_name = "SECRET", requires = "connect")]
    token: Option<String>,
}

pub(super) async fn execute(args: TuiArgs) -> Result<ExitCode> {
    #[cfg(feature = "remote")]
    if let Some(url) = args.connect.as_deref() {
        return open_remote(url, args.token.as_deref()).await;
    }
    open(args.path.as_deref().unwrap_or(Path::new(".")), None)
}

#[cfg(feature = "remote")]
async fn open_remote(url: &str, token: Option<&str>) -> Result<ExitCode> {
    let client = super::remote::connect(url, token).await?;
    let harnesses = client.harnesses().await?;
    let catalog = Catalog::remote(harnesses.iter().map(remote_meta).collect());
    terminal::run(App::remote(catalog, std::sync::Arc::new(client)))?;
    Ok(ExitCode::SUCCESS)
}

#[cfg(feature = "remote")]
fn remote_meta(harness: &crate::remote::RemoteHarness) -> catalog::RemoteMeta {
    catalog::RemoteMeta {
        id: harness.id.clone(),
        name: harness.name.clone(),
        description: harness.description.clone(),
        quarantined: harness.trust == "quarantined",
        load_error: harness.load_error.clone(),
        inputs: harness.inputs.clone(),
    }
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
