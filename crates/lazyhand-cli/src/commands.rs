pub(crate) mod check;
pub(crate) mod grants;
pub(crate) mod graph;
pub(crate) mod harness;
pub(crate) mod init;
pub(crate) mod init_lsp;
pub(crate) mod mcp;
pub(crate) mod providers;
pub(crate) mod repl;
pub(crate) mod run;
pub(crate) mod spec;
pub(crate) mod test;
pub(crate) mod trace;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use camino::Utf8Path;
use lazyhand_format::{HarnessPackage, Workspace, generate_manifest_schema, is_harness_dir};

use crate::cli::Commands;

#[derive(Debug)]
pub(crate) struct RunInvocation {
    pub(crate) dir: PathBuf,
    pub(crate) positional_task: Option<String>,
}

pub(crate) fn resolve_harness_dir(target: Option<PathBuf>) -> Result<PathBuf> {
    resolve_harness_dir_from(&std::env::current_dir()?, target)
}

pub(crate) fn resolve_harness_dir_from(cwd: &Path, target: Option<PathBuf>) -> Result<PathBuf> {
    match target {
        None => find_enclosing_harness(cwd).ok_or_else(|| {
            anyhow::anyhow!(
                "no harness found in `{}` (expected `manifest.yaml` and `harness.lua`); pass a harness path or run `lazyhand init`",
                cwd.display()
            )
        }),
        Some(raw) => resolve_named_harness(cwd, &raw),
    }
}

/// `lazyhand run [target] [task]`.
///
/// The first positional is a harness when it is an existing path or a workspace member name.
/// A single positional that is neither, and is not path-like, is the `task` input when the
/// harness in `cwd` declares one. A second positional is always that task, and the first must
/// name a harness. `--input task=` is unchanged.
pub(crate) fn resolve_run_invocation(
    cwd: &Path,
    target: Option<&str>,
    task: Option<&str>,
) -> Result<RunInvocation> {
    match (target, task) {
        (None, None) => Ok(RunInvocation {
            dir: resolve_harness_dir_from(cwd, None)?,
            positional_task: None,
        }),
        (None, Some(_)) => bail!("pass a harness target before a positional task"),
        (Some(first), Some(second)) => Ok(RunInvocation {
            dir: resolve_named_harness(cwd, Path::new(first))?,
            positional_task: Some(second.to_string()),
        }),
        (Some(first), None) => {
            if let Some(dir) = try_resolve_harness_target(cwd, first)? {
                return Ok(RunInvocation {
                    dir,
                    positional_task: None,
                });
            }
            if !looks_like_path(first)
                && let Some(dir) = find_enclosing_harness(cwd)
                && harness_declares_task(&dir)?
            {
                return Ok(RunInvocation {
                    dir,
                    positional_task: Some(first.to_string()),
                });
            }
            Ok(RunInvocation {
                dir: resolve_named_harness(cwd, Path::new(first))?,
                positional_task: None,
            })
        }
    }
}

fn try_resolve_harness_target(cwd: &Path, raw: &str) -> Result<Option<PathBuf>> {
    let candidate = candidate_path(cwd, Path::new(raw));
    if candidate.exists() {
        return Ok(Some(candidate));
    }
    let trimmed = raw.trim();
    if let Some(workspace) = Workspace::discover(cwd) {
        let members = workspace.members().map_err(anyhow::Error::msg)?;
        if let Some(member) = members.iter().find(|m| m.name == trimmed) {
            return Ok(Some(member.dir.clone()));
        }
    }
    Ok(None)
}

fn resolve_named_harness(cwd: &Path, raw: &Path) -> Result<PathBuf> {
    if let Some(found) = try_resolve_harness_target(cwd, &raw.to_string_lossy())? {
        return Ok(found);
    }
    let name = raw.to_string_lossy();
    let trimmed = name.trim();
    if let Some(workspace) = Workspace::discover(cwd) {
        let members = workspace.members().map_err(anyhow::Error::msg)?;
        if members.is_empty() {
            bail!(
                "harness `{trimmed}` not found (no harnesses registered in workspace `{}`)",
                workspace.root
            );
        }
        let known: Vec<&str> = members.iter().map(|m| m.name.as_str()).collect();
        bail!(
            "harness `{trimmed}` not found (known workspace harnesses: {})",
            known.join(", ")
        );
    }
    bail!("harness `{trimmed}` does not exist (and no workspace `lazyhand.toml` found)")
}

fn candidate_path(cwd: &Path, raw: &Path) -> PathBuf {
    if raw.as_os_str().is_empty() || raw.is_absolute() {
        raw.to_path_buf()
    } else {
        cwd.join(raw)
    }
}

fn looks_like_path(raw: &str) -> bool {
    raw.contains('/') || raw.contains('\\') || raw == "." || raw == ".."
}

fn harness_declares_task(dir: &Path) -> Result<bool> {
    let utf8 = Utf8Path::from_path(dir).context("harness path is not UTF-8")?;
    let pkg = HarnessPackage::load(utf8)?;
    Ok(pkg.manifest.inputs.contains_key("task"))
}

fn find_enclosing_harness(start: &Path) -> Option<PathBuf> {
    let stop_at = Workspace::discover(start).map(|w| w.root.into_std_path_buf());
    let mut cur = start.to_path_buf();
    loop {
        if is_harness_dir(&cur) {
            return Some(cur);
        }
        if stop_at.as_deref() == Some(cur.as_path()) {
            return None;
        }
        if !cur.pop() {
            return None;
        }
    }
}

pub(crate) async fn dispatch(command: Commands) -> Result<ExitCode> {
    match command {
        Commands::Init(args) => init::execute(args),
        Commands::Check(args) => check::execute(args).await,
        Commands::Graph(args) => graph::execute(args),
        Commands::Run(args) => run::execute(args).await,
        Commands::Test(args) => test::execute(args).await,
        Commands::Trace(args) => trace::execute(args),
        Commands::Repl(args) => repl::execute(args).await,
        Commands::Providers(args) => providers::execute(args).await,
        Commands::InitLsp(args) => init_lsp::execute(args),
        Commands::Schema => {
            let schema = generate_manifest_schema();
            println!("{}", serde_json::to_string_pretty(&schema)?);
            Ok(ExitCode::SUCCESS)
        }
        Commands::Grants(args) => grants::execute(args),
        Commands::Spec(args) => spec::execute(args),
        Commands::Harness(args) => harness::execute(args).await,
        Commands::Mcp(args) => mcp::execute(args).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_harness(dir: &Path, name: &str, task: bool) {
        std::fs::create_dir_all(dir).unwrap();
        let inputs = if task {
            "inputs:\n  task: { type: string }\n"
        } else {
            ""
        };
        std::fs::write(
            dir.join("manifest.yaml"),
            format!("schema: lazyhand/1\nname: {name}\nversion: 0.1.0\n{inputs}"),
        )
        .unwrap();
        std::fs::write(
            dir.join("harness.lua"),
            "function harness.main() return {} end\n",
        )
        .unwrap();
    }

    fn same_dir(left: &Path, right: &Path) -> bool {
        std::fs::canonicalize(left).unwrap() == std::fs::canonicalize(right).unwrap()
    }

    fn workspace() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        std::fs::write(
            root.join("lazyhand.toml"),
            "[workspace]\nharnesses = [\".\", \"harnesses/*\"]\n",
        )
        .unwrap();
        write_harness(&root, "root", true);
        write_harness(&root.join("harnesses/demo"), "demo", false);
        std::fs::create_dir_all(root.join("prompts")).unwrap();
        (tmp, root)
    }

    #[test]
    fn positional_task_is_used_only_when_the_argument_is_not_a_harness() {
        let (_tmp, root) = workspace();
        let demo = root.join("harnesses/demo");

        let cwd_only = resolve_run_invocation(&root, None, None).unwrap();
        assert!(same_dir(&cwd_only.dir, &root));
        assert!(cwd_only.positional_task.is_none());

        let by_name = resolve_run_invocation(&root, Some("demo"), None).unwrap();
        assert!(same_dir(&by_name.dir, &demo));
        assert!(by_name.positional_task.is_none());

        let by_path = resolve_run_invocation(&root, Some("harnesses/demo"), None).unwrap();
        assert!(same_dir(&by_path.dir, &demo));
        assert!(by_path.positional_task.is_none());

        let dotted = resolve_run_invocation(&root, Some("."), Some("check git status")).unwrap();
        assert!(same_dir(&dotted.dir, &root));
        assert_eq!(dotted.positional_task.as_deref(), Some("check git status"));

        let task = resolve_run_invocation(&root, Some("check git status"), None).unwrap();
        assert!(same_dir(&task.dir, &root));
        assert_eq!(task.positional_task.as_deref(), Some("check git status"));

        let from_prompts =
            resolve_run_invocation(&root.join("prompts"), Some("check git status"), None).unwrap();
        assert!(same_dir(&from_prompts.dir, &root));
        assert_eq!(
            from_prompts.positional_task.as_deref(),
            Some("check git status")
        );

        let targeted =
            resolve_run_invocation(&root, Some("demo"), Some("check git status")).unwrap();
        assert!(same_dir(&targeted.dir, &demo));
        assert_eq!(
            targeted.positional_task.as_deref(),
            Some("check git status")
        );

        std::fs::write(root.join("notes"), "x").unwrap();
        let file = resolve_run_invocation(&root, Some("notes"), None).unwrap();
        assert!(same_dir(&file.dir, &root.join("notes")));
        assert!(file.positional_task.is_none());

        let missing_path = resolve_run_invocation(&root, Some("./missing"), None).unwrap_err();
        assert!(
            missing_path.to_string().contains("./missing"),
            "{missing_path}"
        );

        let not_a_task = resolve_run_invocation(&demo, Some("check git status"), None).unwrap_err();
        assert!(
            not_a_task.to_string().contains("check git status"),
            "{not_a_task}"
        );
        assert!(not_a_task.to_string().contains("demo"), "{not_a_task}");

        let two_unknown =
            resolve_run_invocation(&root, Some("check git status"), Some("extra")).unwrap_err();
        assert!(
            two_unknown.to_string().contains("check git status"),
            "{two_unknown}"
        );
    }
}
