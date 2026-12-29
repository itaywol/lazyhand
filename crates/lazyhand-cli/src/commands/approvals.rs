use std::process::ExitCode;

use anyhow::{Result, bail};
use clap::{Args, Subcommand};
use lazyhand_runtime::{list_personal_approvals, revoke_personal_approval};

#[derive(Args)]
pub(crate) struct ApprovalsArgs {
    #[command(subcommand)]
    pub(crate) command: ApprovalsCommand,
}

#[derive(Subcommand)]
pub(crate) enum ApprovalsCommand {
    /// List remembered personal host consent and capability grants.
    #[command(visible_alias = "ls")]
    List,
    /// Forget one remembered personal approval by id.
    Revoke {
        /// Id printed by `lazyhand approvals list`.
        id: String,
    },
}

pub(crate) fn execute(args: ApprovalsArgs) -> Result<ExitCode> {
    match args.command {
        ApprovalsCommand::List => {
            let records = list_personal_approvals().map_err(anyhow::Error::msg)?;
            if records.is_empty() {
                println!("no personal approvals");
                return Ok(ExitCode::SUCCESS);
            }
            for record in records {
                if record.workflow.is_empty() {
                    println!(
                        "{}  {}  {} -> {}  {}",
                        record.id, record.kind, record.source, record.target, record.summary
                    );
                } else {
                    println!(
                        "{}  {}  {}  {} -> {}  {}",
                        record.id,
                        record.kind,
                        record.workflow,
                        record.source,
                        record.target,
                        record.summary
                    );
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        ApprovalsCommand::Revoke { id } => {
            if revoke_personal_approval(&id).map_err(anyhow::Error::msg)? {
                println!("revoked {id}");
                Ok(ExitCode::SUCCESS)
            } else {
                bail!("no personal approval `{id}`")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approvals_list_and_revoke_are_sync() {
        let _ = execute(ApprovalsArgs {
            command: ApprovalsCommand::List,
        });
    }
}
