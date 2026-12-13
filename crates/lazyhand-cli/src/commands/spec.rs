use std::process::ExitCode;

use anyhow::Result;
use clap::Args;
use lazyhand_format::spec_document;

#[derive(Args)]
pub(crate) struct SpecArgs {
    /// `json` or `md`.
    #[arg(long, default_value = "json")]
    pub(crate) format: String,
}

pub(crate) fn execute(args: SpecArgs) -> Result<ExitCode> {
    let document = spec_document(&args.format).map_err(anyhow::Error::msg)?;
    println!("{document}");
    Ok(ExitCode::SUCCESS)
}
