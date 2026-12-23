use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Context, Result};
use camino::Utf8Path;
use clap::Args;
use lazyhand_format::WorkflowPackage;
use lazyhand_runtime::{LuaTestSuiteResult, run_lua_tests};
use lazyhand_secrets::EnvSecretProvider;

use crate::commands::resolve_workflow_dir;

#[derive(Args)]
pub(crate) struct TestArgs {
    /// Path to the workflow folder (defaults to the current directory if it is a workflow).
    pub(crate) dir: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub(crate) struct TestReport {
    pub(crate) dir: PathBuf,
    pub(crate) suite: Option<LuaTestSuiteResult>,
}

impl TestReport {
    pub(crate) fn is_ok(&self) -> bool {
        self.suite
            .as_ref()
            .is_none_or(LuaTestSuiteResult::all_passed)
    }
}

pub(crate) async fn run_workflow_tests(dir: &Path, file: Option<&str>) -> Result<TestReport> {
    let utf8 = Utf8Path::from_path(dir).context("workflow path is not UTF-8")?;
    let mut pkg = WorkflowPackage::load(utf8)?;
    if let Some(file) = file {
        pkg.test_files.retain(|path| {
            path.as_str() == file
                || path.file_name() == Some(file)
                || path.as_str().ends_with(&format!("/{file}"))
        });
        if pkg.test_files.is_empty() {
            anyhow::bail!("no test file matching `{file}` in `{}`", dir.display());
        }
    }
    if pkg.test_files.is_empty() {
        return Ok(TestReport {
            dir: dir.to_path_buf(),
            suite: None,
        });
    }
    let secrets = Arc::new(EnvSecretProvider);
    let suite = run_lua_tests(&pkg, secrets).await?;
    Ok(TestReport {
        dir: dir.to_path_buf(),
        suite: Some(suite),
    })
}

pub(crate) fn format_test_report(report: &TestReport) -> String {
    let Some(suite) = &report.suite else {
        return format!(
            "No tests/*.test.lua files found in `{}`.\n",
            report.dir.display()
        );
    };
    let mut out = String::new();
    for case in &suite.cases {
        if case.passed {
            out.push_str(&format!("  PASS {} ({}ms)\n", case.name, case.duration_ms));
        } else {
            out.push_str(&format!(
                "  FAIL {} ({}ms): {}\n",
                case.name,
                case.duration_ms,
                case.error.as_deref().unwrap_or("unknown error")
            ));
        }
    }
    out.push_str(&format!(
        "\n{} passed, {} failed ({} total)\n",
        suite.passed_count(),
        suite.failed_count(),
        suite.cases.len()
    ));
    out
}

pub(crate) async fn execute(args: TestArgs) -> Result<ExitCode> {
    let dir = resolve_workflow_dir(args.dir)?;
    let report = run_workflow_tests(&dir, None).await?;
    print!("{}", format_test_report(&report));
    if report.is_ok() {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::FAILURE)
    }
}
