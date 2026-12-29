use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Result;
use camino::Utf8Path;
use chrono::Local;
use clap::Args;
use lazyhand_format::{Diagnostic, DiagnosticLevel, WorkflowPackage};
use lazyhand_runtime::check_package;

use crate::commands::resolve_check_target;
use crate::runtime_setup::spawn_ctrl_c_token;
use crate::watch;

#[derive(Args)]
pub(crate) struct CheckArgs {
    /// Path, member name, `_drafts/<name>`, or draft name (defaults to the enclosing workflow).
    pub(crate) dir: Option<PathBuf>,

    /// Re-run check on every file change for live feedback (never executes the workflow).
    #[arg(long)]
    pub(crate) watch: bool,

    /// Do not clear the terminal between --watch re-checks.
    #[arg(long)]
    pub(crate) no_clear: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct CheckSummary {
    pub(crate) errors: usize,
    pub(crate) warnings: usize,
    pub(crate) diagnostics: Vec<Diagnostic>,
    pub(crate) load_error: Option<String>,
}

impl CheckSummary {
    pub(crate) fn is_ok(&self) -> bool {
        self.load_error.is_none() && self.errors == 0
    }
}

pub(crate) fn run_check_once(dir: &Path) -> CheckSummary {
    let Some(utf8) = Utf8Path::from_path(dir) else {
        return CheckSummary {
            errors: 1,
            warnings: 0,
            diagnostics: vec![],
            load_error: Some(format!("path `{}` is not valid UTF-8", dir.display())),
        };
    };

    match WorkflowPackage::load(utf8) {
        Err(e) => CheckSummary {
            errors: 1,
            warnings: 0,
            diagnostics: vec![],
            load_error: Some(e.to_string()),
        },
        Ok(pkg) => {
            let diags = check_package(&pkg);
            let errors = diags
                .iter()
                .filter(|d| d.level == DiagnosticLevel::Error)
                .count();
            let warnings = diags
                .iter()
                .filter(|d| d.level == DiagnosticLevel::Warning)
                .count();
            CheckSummary {
                errors,
                warnings,
                diagnostics: diags,
                load_error: None,
            }
        }
    }
}

#[cfg(feature = "tui")]
pub(crate) fn format_check_summary(dir: &Path, summary: &CheckSummary, show_time: bool) -> String {
    let mut out = String::new();
    if let Some(err) = &summary.load_error {
        out.push_str(&format!("error: {err}\n"));
    }
    for d in &summary.diagnostics {
        out.push_str(&format!("{d}\n"));
    }

    let time_prefix = if show_time {
        format!("[{}] ", Local::now().format("%H:%M:%S"))
    } else {
        String::new()
    };

    if summary.is_ok() {
        out.push_str(&format!(
            "{time_prefix}check `{}`: OK (0 errors, {} warnings)\n",
            dir.display(),
            summary.warnings
        ));
    } else {
        out.push_str(&format!(
            "{time_prefix}check `{}`: FAILED ({} errors, {} warnings)\n",
            dir.display(),
            summary.errors,
            summary.warnings
        ));
    }
    out
}

pub(crate) fn print_check_summary(dir: &Path, summary: &CheckSummary, show_time: bool) {
    if let Some(err) = &summary.load_error {
        eprintln!("error: {err}");
    }
    for d in &summary.diagnostics {
        eprintln!("{d}");
    }

    let time_prefix = if show_time {
        format!("[{}] ", Local::now().format("%H:%M:%S"))
    } else {
        String::new()
    };

    if summary.is_ok() {
        println!(
            "{time_prefix}check `{}`: OK (0 errors, {} warnings)",
            dir.display(),
            summary.warnings
        );
    } else {
        println!(
            "{time_prefix}check `{}`: FAILED ({} errors, {} warnings)",
            dir.display(),
            summary.errors,
            summary.warnings
        );
    }
}

#[cfg(feature = "tui")]
pub(crate) struct CheckReport {
    pub failure: Option<String>,
    pub warnings: usize,
    pub text: String,
}

#[cfg(feature = "tui")]
pub(crate) fn check_targets(dirs: &[PathBuf]) -> CheckReport {
    let mut failure = None;
    let mut warnings = 0;
    let mut out = String::new();
    for dir in dirs {
        let summary = run_check_once(dir);
        warnings += summary.warnings;
        if failure.is_none() && !summary.is_ok() {
            failure = summary.load_error.clone().or_else(|| {
                summary
                    .diagnostics
                    .iter()
                    .find(|d| d.level == DiagnosticLevel::Error)
                    .map(|d| d.message.clone())
            });
        }
        out.push_str(&format_check_summary(dir, &summary, false));
        if dirs.len() > 1 {
            out.push('\n');
        }
    }
    CheckReport {
        failure,
        warnings,
        text: out,
    }
}

pub(crate) async fn execute(args: CheckArgs) -> Result<ExitCode> {
    let dir = resolve_check_target(args.dir)?;
    if let Some(workspace) = lazyhand_format::Workspace::discover(&dir) {
        workspace.members().map_err(anyhow::Error::msg)?;
    }
    if args.watch {
        let shutdown = spawn_ctrl_c_token();
        watch::run_check_watch(dir, args.no_clear, shutdown).await?;
        return Ok(ExitCode::SUCCESS);
    }

    let summary = run_check_once(&dir);
    print_check_summary(&dir, &summary, false);
    if summary.is_ok() {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::FAILURE)
    }
}
