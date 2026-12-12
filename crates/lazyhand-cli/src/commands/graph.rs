use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result};
use camino::Utf8Path;
use clap::{Args, ValueEnum};
use lazyhand_format::{HarnessPackage, build_workflow_graph};

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, ValueEnum)]
pub(crate) enum GraphFormat {
    #[default]
    Json,
    Mermaid,
}

#[derive(Args)]
pub(crate) struct GraphArgs {
    /// Path to the harness folder.
    pub(crate) dir: PathBuf,

    /// Graph output format.
    #[arg(long, value_enum, default_value = "json")]
    pub(crate) format: GraphFormat,

    /// Write the graph to this path instead of stdout.
    #[arg(long)]
    pub(crate) output: Option<PathBuf>,
}

pub(crate) fn execute(args: GraphArgs) -> Result<ExitCode> {
    let utf8 = Utf8Path::from_path(&args.dir).context("harness path is not valid UTF-8")?;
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
