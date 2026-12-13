use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result};
use camino::Utf8Path;
use clap::{Args, ValueEnum};
use lazyhand_format::{HarnessPackage, build_workflow_graph};

use crate::commands::resolve_harness_dir;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, ValueEnum)]
pub(crate) enum GraphFormat {
    #[default]
    Json,
    Mermaid,
}

#[derive(Args)]
pub(crate) struct GraphArgs {
    /// Path to the harness folder (defaults to the current directory if it is a harness).
    pub(crate) dir: Option<PathBuf>,

    /// Graph output format.
    #[arg(long, value_enum, default_value = "json")]
    pub(crate) format: GraphFormat,

    /// Write the graph to this path instead of stdout.
    #[arg(long)]
    pub(crate) output: Option<PathBuf>,
}

pub(crate) fn execute(args: GraphArgs) -> Result<ExitCode> {
    let dir = resolve_harness_dir(args.dir)?;
    let utf8 = Utf8Path::from_path(&dir).context("harness path is not valid UTF-8")?;
    let pkg = HarnessPackage::load(utf8)?;
    let graph = build_workflow_graph(&pkg)?;
    let body = match args.format {
        GraphFormat::Json => serde_json::to_string_pretty(&graph)?,
        GraphFormat::Mermaid => graph.to_mermaid(),
    };
    let text = if body.ends_with('\n') {
        body
    } else {
        format!("{body}\n")
    };
    if let Some(path) = &args.output {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, text)?;
    } else {
        print!("{text}");
    }
    Ok(ExitCode::SUCCESS)
}
