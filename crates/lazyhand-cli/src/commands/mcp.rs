use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Result;
use clap::{Args, Subcommand};
use lazyhand_mcp::write_workflow_lock;

use crate::commands::resolve_workflow_dir;
use crate::runtime_setup::host_secrets;

#[derive(Args)]
pub(crate) struct McpArgs {
    #[command(subcommand)]
    command: McpCommand,
}

#[derive(Subcommand)]
enum McpCommand {
    /// Connect to the workflow MCP servers and write `mcp.lock.json`.
    Lock {
        /// Workflow directory (defaults to the current directory if it is a workflow).
        dir: Option<PathBuf>,
    },
}

pub(crate) async fn execute(args: McpArgs) -> Result<ExitCode> {
    match args.command {
        McpCommand::Lock { dir } => {
            let dir = resolve_workflow_dir(dir)?;
            let lock = write_workflow_lock(&dir, host_secrets()?)
                .await
                .map_err(anyhow::Error::msg)?;
            for (server, pinned) in &lock.servers {
                for (tool, pin) in &pinned.tools {
                    println!("locked {server}.{tool} {}", pin.schema_sha256);
                }
            }
            println!("wrote {}", dir.join("mcp.lock.json").display());
            Ok(ExitCode::SUCCESS)
        }
    }
}
