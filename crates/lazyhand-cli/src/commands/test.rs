use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Context, Result};
use camino::Utf8Path;
use clap::Args;
use lazyhand_format::{WorkflowPackage, Workspace, path_is_drafts};
use lazyhand_runtime::{LuaTestSuiteResult, run_lua_tests};
use lazyhand_secrets::{EnvSecretProvider, MapSecretProvider, SecretProvider};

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
    let is_draft = path_is_drafts(dir);
    if is_draft {
        let meta = std::fs::symlink_metadata(dir)
            .with_context(|| format!("failed to inspect draft `{}`", dir.display()))?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            anyhow::bail!("draft `{}` must be a real directory", dir.display());
        }
        if let Some(ws) = Workspace::discover(dir)
            && dir.parent() == Some(ws.drafts_dir().as_path())
            && let Some(name) = dir.file_name().and_then(|n| n.to_str())
        {
            ws.inspect_draft(name).map_err(anyhow::Error::msg)?;
        }
    }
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
        if is_draft {
            anyhow::bail!(
                "draft `{}` has no `tests/*.test.lua` files; generated drafts require tests",
                dir.display()
            );
        }
        return Ok(TestReport {
            dir: dir.to_path_buf(),
            suite: None,
        });
    }
    let secrets: Arc<dyn SecretProvider> = if is_draft {
        Arc::new(MapSecretProvider::new())
    } else {
        Arc::new(EnvSecretProvider)
    };
    let suite = run_lua_tests(&pkg, secrets).await?;
    if is_draft && suite.cases.is_empty() {
        anyhow::bail!("draft `{}` registered 0 tests", dir.display());
    }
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
