use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Result;
use clap::{Args, Subcommand};

use crate::commands::init_lsp::InitLspArgs;
use crate::setup::completions::InstallRequest;
use crate::setup::detect::ShellKind;
use crate::setup::{Layout, powershell_profile};

#[derive(Args)]
pub(crate) struct SetupArgs {
    /// Do not prompt. With no subcommand, print status.
    #[arg(long)]
    pub(crate) non_interactive: bool,

    #[command(subcommand)]
    pub(crate) command: Option<SetupCommand>,
}

#[derive(Subcommand)]
pub(crate) enum SetupCommand {
    /// Report detected editors, completions, the language server, and schemas.
    Status,
    /// Opt in to editor extensions and schema associations.
    Editors(EditorsArgs),
    /// Write LuaLS typings and schema files. Alias of `init-lsp`.
    Lsp(InitLspArgs),
}

#[derive(Args)]
pub(crate) struct EditorsArgs {
    /// Print Neovim, Zed, Helix, and lua-language-server snippets.
    #[arg(long)]
    pub(crate) print: bool,

    /// Write `.vscode/settings.json` and `.vscode/extensions.json` in the current directory.
    #[arg(long)]
    pub(crate) workspace: bool,

    /// Remove settings recorded by a previous setup.
    #[arg(long)]
    pub(crate) uninstall: bool,

    /// Print the actions without writing.
    #[arg(long)]
    pub(crate) dry_run: bool,

    /// Do not prompt. Apply setup for detected editors.
    #[arg(long)]
    pub(crate) non_interactive: bool,

    /// Replace existing `.vscode` files, or replace an unreadable settings file.
    #[arg(long)]
    pub(crate) force: bool,

    /// Project directory for `--workspace`. Defaults to the current directory.
    #[arg(long)]
    pub(crate) dir: Option<PathBuf>,
}

pub(crate) fn execute(args: SetupArgs) -> Result<ExitCode> {
    match args.command {
        Some(SetupCommand::Status) | None
            if args.non_interactive || !std::io::stdin().is_terminal() =>
        {
            print_status()
        }
        None => interactive(),
        Some(SetupCommand::Status) => print_status(),
        Some(SetupCommand::Editors(editors)) => editors_command(editors),
        Some(SetupCommand::Lsp(lsp)) => crate::commands::init_lsp::execute(lsp),
    }
}

fn print_status() -> Result<ExitCode> {
    let layout = Layout::from_env()?;
    crate::setup::status_report(&layout).print();
    Ok(ExitCode::SUCCESS)
}

fn interactive() -> Result<ExitCode> {
    let layout = Layout::from_env()?;
    let env = crate::setup::detect::detect();
    let shell_label = env.shell.map(ShellKind::as_str).unwrap_or("choose a shell");
    cliclack::intro("lazyhand setup")?;
    let selected: Vec<&str> = cliclack::multiselect("Set up")
        .item(
            "completions",
            format!("Shell completions ({shell_label})"),
            "",
        )
        .item("editors", "Editors, extensions, and schemas", "")
        .interact()?;
    if selected.contains(&"completions") {
        let shell = match env.shell {
            Some(shell) => shell,
            None => cliclack::select("Shell")
                .item(ShellKind::Bash, "bash", "")
                .item(ShellKind::Zsh, "zsh", "")
                .item(ShellKind::Fish, "fish", "")
                .item(ShellKind::Powershell, "powershell", "")
                .interact()?,
        };
        let profile = (shell == ShellKind::Powershell).then(|| powershell_profile(&layout));
        let report = crate::setup::completions::install(&InstallRequest {
            shell,
            layout: &layout,
            dir: None,
            force: false,
            dry_run: false,
            profile,
        })?;
        report.print();
    }
    if selected.contains(&"editors") {
        crate::setup::editors::apply_detected(&layout, &env, false, false)?.print();
    }
    crate::setup::status_report(&layout).print();
    cliclack::outro("Setup finished")?;
    Ok(ExitCode::SUCCESS)
}

fn editors_command(args: EditorsArgs) -> Result<ExitCode> {
    let layout = Layout::from_env()?;
    if args.print {
        println!("{}", crate::setup::editors::snippets(&layout.lazyhand));
        return Ok(ExitCode::SUCCESS);
    }
    let dir = args
        .dir
        .clone()
        .unwrap_or(std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    if args.uninstall {
        crate::setup::editors::uninstall_editors(&layout, args.force, args.dry_run)?.print();
        if args.workspace {
            crate::setup::editors::uninstall_workspace(&layout, &dir, args.force, args.dry_run)?
                .print();
        }
        return Ok(ExitCode::SUCCESS);
    }
    if args.workspace {
        crate::setup::editors::write_workspace(&layout, &dir, args.force, args.dry_run)?.print();
    }
    let interactive = !args.non_interactive
        && !args.dry_run
        && std::io::stdin().is_terminal()
        && std::io::stderr().is_terminal();
    if args.dry_run || args.non_interactive {
        crate::setup::editors::apply_detected(
            &layout,
            &crate::setup::detect::detect(),
            args.dry_run,
            args.force,
        )?
        .print();
        return Ok(ExitCode::SUCCESS);
    }
    if !interactive {
        println!(
            "No TTY. Re-run with --non-interactive to set up detected editors, or --print to show snippets."
        );
        return Ok(ExitCode::SUCCESS);
    }
    let env = crate::setup::detect::detect();
    if env.editors.is_empty() {
        println!("{}", crate::setup::detect::detection_line(&env));
        println!("No editors detected.");
        return Ok(ExitCode::SUCCESS);
    }
    let list = env
        .editors
        .iter()
        .map(|editor| editor.kind.label())
        .collect::<Vec<_>>()
        .join(", ");
    let yes = cliclack::confirm(format!(
        "Set up detected editors ({list}) with extensions & schemas?"
    ))
    .initial_value(false)
    .interact()?;
    if yes {
        crate::setup::editors::apply_detected(&layout, &env, false, args.force)?.print();
    }
    Ok(ExitCode::SUCCESS)
}
