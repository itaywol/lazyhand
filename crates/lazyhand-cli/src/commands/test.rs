use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Context, Result};
use camino::Utf8Path;
use clap::Args;
use lazyhand_format::WorkflowPackage;
use lazyhand_runtime::run_lua_tests;
use lazyhand_secrets::EnvSecretProvider;

use crate::commands::resolve_workflow_dir;

#[derive(Args)]
pub(crate) struct TestArgs {
    /// Path to the workflow folder (defaults to the current directory if it is a workflow).
    pub(crate) dir: Option<PathBuf>,
}

pub(crate) async fn execute(args: TestArgs) -> Result<ExitCode> {
    let dir = resolve_workflow_dir(args.dir)?;
    let utf8 = Utf8Path::from_path(&dir).context("workflow path is not UTF-8")?;
    let pkg = WorkflowPackage::load(utf8)?;
    if pkg.test_files.is_empty() {
        println!("No tests/*.test.lua files found in `{}`.", dir.display());
        return Ok(ExitCode::SUCCESS);
    }

    let secrets = Arc::new(EnvSecretProvider);
    let suite = run_lua_tests(&pkg, secrets).await?;
    for case in &suite.cases {
        if case.passed {
            println!("  PASS {} ({}ms)", case.name, case.duration_ms);
        } else {
            println!(
                "  FAIL {} ({}ms): {}",
                case.name,
                case.duration_ms,
                case.error.as_deref().unwrap_or("unknown error")
            );
        }
    }
    println!(
        "\n{} passed, {} failed ({} total)",
        suite.passed_count(),
        suite.failed_count(),
        suite.cases.len()
    );
    if suite.all_passed() {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::FAILURE)
    }
}
