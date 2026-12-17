use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Result, bail};
use clap::Args;

use crate::setup::completions::InstallRequest;
use crate::setup::detect::ShellKind;
use crate::setup::{Layout, powershell_profile};

#[derive(Args)]
pub(crate) struct CompletionsArgs {
    /// Shell to generate. Detected from `$SHELL` when omitted.
    #[arg(value_enum)]
    pub(crate) shell: Option<ShellKind>,

    /// Install the completion file for the current user.
    #[arg(long, conflicts_with = "uninstall")]
    pub(crate) install: bool,

    /// Remove completion files recorded by `--install`.
    #[arg(long, conflicts_with = "install")]
    pub(crate) uninstall: bool,

    /// Directory for the completion file. Defaults to the per-shell user path.
    #[arg(long)]
    pub(crate) dir: Option<PathBuf>,

    /// Overwrite or remove a completion file that no longer matches the receipt.
    #[arg(long)]
    pub(crate) force: bool,

    /// Print the actions without writing.
    #[arg(long)]
    pub(crate) dry_run: bool,

    /// Do not prompt.
    #[arg(long)]
    pub(crate) non_interactive: bool,
}

pub(crate) fn execute(args: CompletionsArgs) -> Result<ExitCode> {
    let _ = args.non_interactive;
    let layout = Layout::from_env()?;
    if args.uninstall {
        let report =
            crate::setup::completions::uninstall(&layout, args.shell, args.force, args.dry_run)?;
        report.print();
        return Ok(ExitCode::SUCCESS);
    }
    let shell = match args.shell.or_else(ShellKind::detect) {
        Some(shell) => shell,
        None => {
            bail!("could not detect shell; pass one of: bash, zsh, fish, powershell")
        }
    };
    if args.install {
        let profile = (shell == ShellKind::Powershell).then(|| powershell_profile(&layout));
        let report = crate::setup::completions::install(&InstallRequest {
            shell,
            layout: &layout,
            dir: args.dir.as_deref(),
            force: args.force,
            dry_run: args.dry_run,
            profile,
        })?;
        report.print();
        return Ok(ExitCode::SUCCESS);
    }
    let script = crate::setup::completions::completion_script(shell)?;
    let mut stdout = io::stdout().lock();
    stdout.write_all(script.as_bytes())?;
    Ok(ExitCode::SUCCESS)
}
