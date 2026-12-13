use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::Result;
use clap::{Args, Subcommand};
use lazyhand_mcp::write_harness_lock;
use lazyhand_secrets::EnvSecretProvider;

#[derive(Args)]
pub(crate) struct McpArgs {
    #[command(subcommand)]
    command: McpCommand,
}

#[derive(Subcommand)]
enum McpCommand {
    /// Connect to the harness MCP servers and write `mcp.lock.json`.
    Lock {
        /// Harness directory.
        dir: PathBuf,
    },
}

pub(crate) async fn execute(args: McpArgs) -> Result<ExitCode> {
    match args.command {
        McpCommand::Lock { dir } => {
            let lock = write_harness_lock(&dir, Arc::new(EnvSecretProvider))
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
