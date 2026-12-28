pub(crate) mod approvals;
pub(crate) mod check;
pub(crate) mod completions;
pub(crate) mod config;
#[cfg(feature = "daemon")]
pub(crate) mod daemon;
pub(crate) mod drafts;
pub(crate) mod evolve;
pub(crate) mod grants;
pub(crate) mod graph;
#[cfg(feature = "setup")]
pub(crate) mod init;
pub(crate) mod init_lsp;
pub(crate) mod mcp;
pub(crate) mod new;
pub(crate) mod onboard;
#[cfg(feature = "setup")]
pub(crate) mod presets;
pub(crate) mod providers;
#[cfg(feature = "remote")]
pub(crate) mod remote;
#[cfg(feature = "repl")]
pub(crate) mod repl;
pub(crate) mod run;
#[cfg(feature = "setup")]
pub(crate) mod setup;
pub(crate) mod spec;
pub(crate) mod telegram;
pub(crate) mod test;
pub(crate) mod trace;
#[cfg(feature = "tui")]
pub(crate) mod tui;
pub(crate) mod workflow;
pub(crate) mod workspace;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Result, bail};
use lazyhand_format::{
    WorkflowPackage, Workspace, WorkspaceSet, generate_manifest_schema, is_workflow_dir,
};

use crate::cli::Commands;

#[derive(Debug)]
pub(crate) struct RunInvocation {
    pub(crate) dir: PathBuf,
    pub(crate) positional_value: Option<String>,
}

pub(crate) fn resolve_workflow_dir(target: Option<PathBuf>) -> Result<PathBuf> {
    resolve_workflow_dir_from(&std::env::current_dir()?, target)
}

pub(crate) fn resolve_workflow_dir_from(cwd: &Path, target: Option<PathBuf>) -> Result<PathBuf> {
    match target {
        None => {
            if let Some(dir) = find_enclosing_workflow(cwd) {
                return Ok(dir);
            }
            if let Some(workspace) = Workspace::discover(cwd) {
                return default_workspace_workflow(&workspace);
            }
            bail!(
                "no workflow found in `{}` (expected `manifest.yaml` and `workflow.lua`); pass a workflow path or run `lazyhand new`\n\n{}",
                cwd.display(),
                onboard::missing_workspace_help_for(cwd)
            )
        }
        Some(raw) => resolve_named_workflow(cwd, &raw),
    }
}

fn default_workspace_workflow(workspace: &Workspace) -> Result<PathBuf> {
    let members = workspace.members().map_err(anyhow::Error::msg)?;
    let default = workspace.config().map_err(anyhow::Error::msg)?.default;
    if let Some(name) = default
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
    {
        lazyhand_format::validate_workflow_name(name).map_err(anyhow::Error::msg)?;
        if let Some(member) = members.iter().find(|member| member.name == name) {
            return Ok(member.dir.clone());
        }
        let known: Vec<&str> = members.iter().map(|member| member.name.as_str()).collect();
        bail!(
            "workspace default workflow `{name}` was not found (known workspace workflows: {})",
            if known.is_empty() {
                "none".to_string()
            } else {
                known.join(", ")
            }
        );
    }
    match members.as_slice() {
        [member] => Ok(member.dir.clone()),
        [] => bail!(
            "no workflows registered in workspace `{}`; pass a workflow path or run `lazyhand new`",
            workspace.root
        ),
        _ => {
            let known: Vec<&str> = members.iter().map(|member| member.name.as_str()).collect();
            bail!(
                "several workflows in workspace `{}`: {}. Pass a workflow name, for example `lazyhand check {}`, or set `[workspace].default`",
                workspace.root,
                known.join(", "),
                known[0]
            )
        }
    }
}

fn is_workspace_root(path: &Path) -> bool {
    let Ok(path) = path.canonicalize() else {
        return false;
    };
    Workspace::discover(&path).is_some_and(|workspace| {
        workspace.root.as_std_path().canonicalize().ok().as_ref() == Some(&path)
    })
}

/// `lazyhand run [target] [value]`.
///
/// The first positional is a workflow when it is an existing path or a workspace member name.
/// Otherwise it is a value for the workflow in `cwd` when that directory is itself a workflow.
/// A second positional is a value for the target workflow. The workflow must declare exactly one
/// input; that check happens when the value is applied.
pub(crate) fn resolve_run_invocation(
    cwd: &Path,
    target: Option<&str>,
    value: Option<&str>,
) -> Result<RunInvocation> {
    match (target, value) {
        (None, None) => Ok(RunInvocation {
            dir: resolve_workflow_dir_from(cwd, None)?,
            positional_value: None,
        }),
        (None, Some(_)) => bail!("pass a workflow target before a positional value"),
        (Some(first), Some(second)) => Ok(RunInvocation {
            dir: resolve_named_workflow(cwd, Path::new(first))?,
            positional_value: Some(second.to_string()),
        }),
        (Some(first), None) => {
            if let Some(found) = try_resolve_workflow_target(cwd, first)? {
                if !first.contains(['/', '\\'])
                    && !cwd.join(first).exists()
                    && (is_workflow_dir(cwd) || is_workspace_root(cwd))
                    && !found.starts_with(cwd)
                    && Workspace::discover(cwd)
                        .is_none_or(|ws| !found.starts_with(ws.root.as_std_path()))
                    && let Ok(local) = resolve_workflow_dir_from(cwd, None)
                    && let Some(path) = camino::Utf8Path::from_path(&local)
                    && let Ok(pkg) = WorkflowPackage::load(path)
                    && let Ok(input) = require_sole_input(&pkg)
                {
                    bail!(
                        "`{first}` also names a saved workflow. Use its qualified alias/name, or --input {input}={first} for the current workflow."
                    );
                }
                return Ok(RunInvocation {
                    dir: resolve_existing_target(found)?,
                    positional_value: None,
                });
            }
            let dir = if is_workflow_dir(cwd) {
                cwd.to_path_buf()
            } else if let Some(workspace) =
                Workspace::discover(cwd).filter(|_| is_workspace_root(cwd))
            {
                default_workspace_workflow(&workspace)?
            } else {
                bail!(
                    "`{}` is not a workflow, so `{first}` is not an input (declared inputs: none). Pass a workflow path or member, or `--input name=value` inside a workflow that declares one input.",
                    cwd.display()
                );
            };
            Ok(RunInvocation {
                dir,
                positional_value: Some(first.to_string()),
            })
        }
    }
}

pub(crate) fn require_sole_input(pkg: &WorkflowPackage) -> Result<String> {
    let names: Vec<&str> = pkg.manifest.inputs.keys().map(String::as_str).collect();
    if names.len() == 1 {
        return Ok(names[0].to_string());
    }
    let declared = if names.is_empty() {
        "no inputs".to_string()
    } else {
        format!("inputs {}", names.join(", "))
    };
    bail!(
        "workflow `{}` declares {declared}; a positional value requires exactly one input. Pass values with `--input name=value`",
        pkg.manifest.name
    )
}

fn try_resolve_workflow_target(cwd: &Path, raw: &str) -> Result<Option<PathBuf>> {
    let candidate = candidate_path(cwd, Path::new(raw));
    if candidate.exists() {
        return Ok(Some(candidate));
    }
    let set = WorkspaceSet::load(cwd).map_err(anyhow::Error::msg)?;
    if let Some(resolved) = set.try_resolve(raw, false).map_err(anyhow::Error::msg)? {
        return Ok(Some(resolved.dir));
    }
    Ok(None)
}

fn resolve_existing_target(found: PathBuf) -> Result<PathBuf> {
    if is_workflow_dir(&found) {
        return Ok(found);
    }
    if let Some(workspace) = Workspace::discover(&found).filter(|_| is_workspace_root(&found)) {
        return default_workspace_workflow(&workspace);
    }
    Ok(found)
}

pub(crate) fn resolve_check_target(target: Option<PathBuf>) -> Result<PathBuf> {
    resolve_check_target_from(&std::env::current_dir()?, target)
}

pub(crate) fn resolve_check_target_from(cwd: &Path, target: Option<PathBuf>) -> Result<PathBuf> {
    let Some(raw) = target else {
        return resolve_workflow_dir_from(cwd, None);
    };
    let candidate = candidate_path(cwd, &raw);
    if candidate.exists() {
        return resolve_existing_target(candidate);
    }
    if let Some(workspace) = Workspace::discover(cwd) {
        workspace.members().map_err(anyhow::Error::msg)?;
        if let Some(utf8) = camino::Utf8Path::from_path(&raw) {
            let joined = workspace.root.join(utf8);
            if joined.exists() {
                return resolve_existing_target(joined.into_std_path_buf());
            }
        }
    }
    let raw_str = raw.to_string_lossy();
    let set = WorkspaceSet::load(cwd).map_err(anyhow::Error::msg)?;
    if let Some(resolved) = set
        .try_resolve(&raw_str, true)
        .map_err(anyhow::Error::msg)?
    {
        return Ok(resolved.dir);
    }
    if let Some(workspace) = Workspace::discover(cwd) {
        let draft_name = raw_str
            .trim()
            .trim_start_matches("./")
            .trim_start_matches("_drafts/");
        let draft = workspace.draft_dir(draft_name);
        if draft.is_dir() {
            return Ok(draft);
        }
    }
    if raw_str.trim().contains('/') {
        let resolved = set.resolve(&raw_str, true).map_err(anyhow::Error::msg)?;
        return Ok(resolved.dir);
    }
    resolve_workflow_dir_from(cwd, Some(raw))
}

fn resolve_named_workflow(cwd: &Path, raw: &Path) -> Result<PathBuf> {
    let name = raw.to_string_lossy();
    if let Some(found) = try_resolve_workflow_target(cwd, &name)? {
        return resolve_existing_target(found);
    }
    let trimmed = name.trim();
    if trimmed.contains('/') {
        let set = WorkspaceSet::load(cwd).map_err(anyhow::Error::msg)?;
        let resolved = set.resolve(trimmed, false).map_err(anyhow::Error::msg)?;
        return resolve_existing_target(resolved.dir);
    }
    if let Some(workspace) = Workspace::discover(cwd) {
        let members = workspace.members().map_err(anyhow::Error::msg)?;
        if members.is_empty() {
            bail!(
                "workflow `{trimmed}` not found (no workflows registered in workspace `{}`)",
                workspace.root
            );
        }
        let known: Vec<&str> = members.iter().map(|m| m.name.as_str()).collect();
        bail!(
            "workflow `{trimmed}` not found (known workspace workflows: {})",
            known.join(", ")
        );
    }
    bail!("workflow `{trimmed}` does not exist (and no workspace `lazyhand.toml` found)")
}

fn candidate_path(cwd: &Path, raw: &Path) -> PathBuf {
    if raw.as_os_str().is_empty() || raw.is_absolute() {
        raw.to_path_buf()
    } else {
        cwd.join(raw)
    }
}

fn find_enclosing_workflow(start: &Path) -> Option<PathBuf> {
    let stop_at = Workspace::discover(start).map(|w| w.root.into_std_path_buf());
    let mut cur = start.to_path_buf();
    loop {
        if is_workflow_dir(&cur) {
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

#[cfg_attr(
    all(
        feature = "setup",
        feature = "tui",
        feature = "repl",
        feature = "daemon",
        feature = "remote"
    ),
    allow(dead_code)
)]
pub(crate) fn feature_excluded(command: &str, feature: &str) -> anyhow::Error {
    anyhow::anyhow!("{command} is not included in this build (rebuild with --features {feature})")
}

pub(crate) async fn dispatch(command: Commands) -> Result<ExitCode> {
    match command {
        #[cfg(feature = "setup")]
        Commands::Init(args) => init::execute(args).await,
        #[cfg(feature = "daemon")]
        Commands::Daemon(args) => daemon::execute(args).await,
        Commands::New(args) => new::execute(args).await,
        Commands::Evolve(args) => evolve::execute(args).await,
        Commands::Config(args) => config::execute(args),
        Commands::Completions(args) => completions::execute(args),
        #[cfg(feature = "setup")]
        Commands::Setup(args) => setup::execute(args),
        Commands::Check(args) => check::execute(args).await,
        Commands::Graph(args) => graph::execute(args),
        #[cfg(feature = "tui")]
        Commands::Tui(args) => tui::execute(args).await,
        Commands::Run(args) => run::execute(*args).await,
        #[cfg(feature = "remote")]
        Commands::Remote(args) => remote::execute(args).await,
        Commands::Test(args) => test::execute(args).await,
        Commands::Trace(args) => trace::execute(args),
        #[cfg(feature = "repl")]
        Commands::Repl(args) => repl::execute(args).await,
        Commands::Providers(args) => providers::execute(args).await,
        Commands::InitLsp(args) => init_lsp::execute(args),
        Commands::Schema => {
            let schema = generate_manifest_schema();
            println!("{}", serde_json::to_string_pretty(&schema)?);
            Ok(ExitCode::SUCCESS)
        }
        Commands::Grants(args) => grants::execute(args),
        Commands::Approvals(args) => approvals::execute(args),
        Commands::Spec(args) => spec::execute(args),
        Commands::Workflow(args) => workflow::execute(args).await,
        Commands::Workspace(args) => workspace::execute(args),
        Commands::Mcp(args) => mcp::execute(args).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_workflow(dir: &Path, name: &str, inputs: &[&str]) {
        std::fs::create_dir_all(dir).unwrap();
        let inputs_yaml = if inputs.is_empty() {
            String::new()
        } else {
            let body: String = inputs
                .iter()
                .map(|name| format!("  {name}: {{ type: string }}\n"))
                .collect();
            format!("inputs:\n{body}")
        };
        std::fs::write(
            dir.join("manifest.yaml"),
            format!("schema: lazyhand/1\nname: {name}\nversion: 0.1.0\n{inputs_yaml}"),
        )
        .unwrap();
        std::fs::write(
            dir.join("workflow.lua"),
            "function workflow.main() return {} end\n",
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
            "[workspace]\nworkflows = [\".\", \"workflows/*\"]\n",
        )
        .unwrap();
        write_workflow(&root, "root", &["note"]);
        write_workflow(&root.join("workflows/demo"), "demo", &[]);
        std::fs::create_dir_all(root.join("prompts")).unwrap();
        (tmp, root)
    }

    #[test]
    fn positional_value_fills_the_current_workflow_only_when_it_is_not_a_target() {
        let (_tmp, root) = workspace();
        let demo = root.join("workflows/demo");

        let cwd_only = resolve_run_invocation(&root, None, None).unwrap();
        assert!(same_dir(&cwd_only.dir, &root));
        assert!(cwd_only.positional_value.is_none());

        let nested_only = tempfile::tempdir().unwrap();
        std::fs::write(
            nested_only.path().join("lazyhand.toml"),
            "[workspace]\nworkflows = [\"workflows/*\"]\n",
        )
        .unwrap();
        write_workflow(
            &nested_only.path().join("workflows/demo"),
            "demo",
            &["note"],
        );
        let sole = resolve_workflow_dir_from(nested_only.path(), None).unwrap();
        assert!(same_dir(&sole, &nested_only.path().join("workflows/demo")));
        let sole_run = resolve_run_invocation(nested_only.path(), None, None).unwrap();
        assert!(same_dir(
            &sole_run.dir,
            &nested_only.path().join("workflows/demo")
        ));
        let sole_value =
            resolve_run_invocation(nested_only.path(), Some("check git status"), None).unwrap();
        assert!(same_dir(
            &sole_value.dir,
            &nested_only.path().join("workflows/demo")
        ));
        assert_eq!(
            sole_value.positional_value.as_deref(),
            Some("check git status")
        );
        let by_project =
            resolve_workflow_dir_from(nested_only.path(), Some(nested_only.path().to_path_buf()))
                .unwrap();
        assert!(same_dir(
            &by_project,
            &nested_only.path().join("workflows/demo")
        ));
        std::fs::write(nested_only.path().join("notes"), "x").unwrap();
        let explicit =
            resolve_workflow_dir_from(nested_only.path(), Some(nested_only.path().join("notes")))
                .unwrap();
        assert!(same_dir(&explicit, &nested_only.path().join("notes")));
        let dotted =
            resolve_run_invocation(nested_only.path(), Some("."), Some("check git status"))
                .unwrap();
        assert!(same_dir(
            &dotted.dir,
            &nested_only.path().join("workflows/demo")
        ));

        write_workflow(&nested_only.path().join("workflows/other"), "other", &[]);
        let several = resolve_workflow_dir_from(nested_only.path(), None).unwrap_err();
        assert!(
            several.to_string().contains("several workflows"),
            "{several}"
        );
        assert!(several.to_string().contains("demo"), "{several}");
        assert!(several.to_string().contains("other"), "{several}");
        assert!(
            !several.to_string().contains("no Lazyhand workspace"),
            "{several}"
        );
        std::fs::write(
            nested_only.path().join("lazyhand.toml"),
            "[workspace]\nworkflows = [\"workflows/*\"]\ndefault = \"demo\"\n",
        )
        .unwrap();
        let chosen = resolve_workflow_dir_from(nested_only.path(), None).unwrap();
        assert!(same_dir(
            &chosen,
            &nested_only.path().join("workflows/demo")
        ));
        std::fs::write(
            nested_only.path().join("lazyhand.toml"),
            "[workspace]\nworkflows = [\"workflows/*\"]\ndefault = \"missing\"\n",
        )
        .unwrap();
        let unknown = resolve_workflow_dir_from(nested_only.path(), None).unwrap_err();
        assert!(
            unknown
                .to_string()
                .contains("workspace default workflow `missing` was not found"),
            "{unknown}"
        );

        let by_name = resolve_run_invocation(&root, Some("demo"), None).unwrap();
        assert!(same_dir(&by_name.dir, &demo));
        assert!(by_name.positional_value.is_none());

        let by_path = resolve_run_invocation(&root, Some("workflows/demo"), None).unwrap();
        assert!(same_dir(&by_path.dir, &demo));
        assert!(by_path.positional_value.is_none());

        let dotted = resolve_run_invocation(&root, Some("."), Some("check git status")).unwrap();
        assert!(same_dir(&dotted.dir, &root));
        assert_eq!(dotted.positional_value.as_deref(), Some("check git status"));

        let value = resolve_run_invocation(&root, Some("check git status"), None).unwrap();
        assert!(same_dir(&value.dir, &root));
        assert_eq!(value.positional_value.as_deref(), Some("check git status"));

        let missing_path = resolve_run_invocation(&root, Some("./missing"), None).unwrap();
        assert!(same_dir(&missing_path.dir, &root));
        assert_eq!(missing_path.positional_value.as_deref(), Some("./missing"));

        let from_prompts =
            resolve_run_invocation(&root.join("prompts"), Some("check git status"), None)
                .unwrap_err();
        assert!(
            from_prompts.to_string().contains("not a workflow"),
            "{from_prompts}"
        );
        assert!(
            from_prompts.to_string().contains("--input"),
            "{from_prompts}"
        );

        let on_demo = resolve_run_invocation(&demo, Some("check git status"), None).unwrap();
        assert!(same_dir(&on_demo.dir, &demo));
        assert_eq!(
            on_demo.positional_value.as_deref(),
            Some("check git status")
        );

        let targeted =
            resolve_run_invocation(&root, Some("demo"), Some("check git status")).unwrap();
        assert!(same_dir(&targeted.dir, &demo));
        assert_eq!(
            targeted.positional_value.as_deref(),
            Some("check git status")
        );

        std::fs::write(root.join("notes"), "x").unwrap();
        let file = resolve_run_invocation(&root, Some("notes"), None).unwrap();
        assert!(same_dir(&file.dir, &root.join("notes")));
        assert!(file.positional_value.is_none());

        let two_unknown =
            resolve_run_invocation(&root, Some("check git status"), Some("extra")).unwrap_err();
        assert!(
            two_unknown.to_string().contains("check git status"),
            "{two_unknown}"
        );
    }

    #[test]
    fn resolves_qualified_workflows_drafts_ambiguity_and_preserves_shorthand() {
        let tmp = tempfile::tempdir().unwrap();
        let config_dir = tmp.path().join("config");
        let state_dir = tmp.path().join("state");
        let personal_dir = tmp.path().join("personal");
        let team_dir = tmp.path().join("team");
        let project_dir = tmp.path().join("project");

        std::fs::create_dir_all(&config_dir).unwrap();
        std::fs::create_dir_all(&personal_dir).unwrap();
        std::fs::create_dir_all(&team_dir).unwrap();
        std::fs::create_dir_all(&project_dir).unwrap();

        std::fs::write(
            personal_dir.join("lazyhand.toml"),
            "[workspace]\nworkflows = [\"workflows/*\"]\n",
        )
        .unwrap();
        write_workflow(&personal_dir.join("workflows/shared"), "shared", &[]);
        write_workflow(
            &personal_dir.join("workflows/personal-only"),
            "personal-only",
            &[],
        );

        std::fs::write(
            team_dir.join("lazyhand.toml"),
            "[workspace]\nworkflows = [\"workflows/*\"]\n",
        )
        .unwrap();
        write_workflow(&team_dir.join("workflows/shared"), "shared", &[]);
        write_workflow(&team_dir.join("_drafts/wip"), "wip", &[]);

        std::fs::write(
            project_dir.join("lazyhand.toml"),
            "[workspace]\nworkflows = [\".\"]\n",
        )
        .unwrap();
        write_workflow(&project_dir, "triage", &["repo"]);

        std::fs::write(
            config_dir.join("lazyhand.toml"),
            format!("[workspaces.team]\npath = \"{}\"\n", team_dir.display()),
        )
        .unwrap();

        struct RestoreEnv {
            cfg: Option<std::ffi::OsString>,
            state: Option<std::ffi::OsString>,
            data: Option<std::ffi::OsString>,
        }
        impl Drop for RestoreEnv {
            fn drop(&mut self) {
                // SAFETY: test restores environment variables before returning.
                unsafe {
                    match &self.cfg {
                        Some(v) => std::env::set_var(lazyhand_secrets::CONFIG_DIR_ENV, v),
                        None => std::env::remove_var(lazyhand_secrets::CONFIG_DIR_ENV),
                    }
                    match &self.state {
                        Some(v) => std::env::set_var(lazyhand_secrets::STATE_DIR_ENV, v),
                        None => std::env::remove_var(lazyhand_secrets::STATE_DIR_ENV),
                    }
                    match &self.data {
                        Some(v) => std::env::set_var(lazyhand_format::DATA_DIR_ENV, v),
                        None => std::env::remove_var(lazyhand_format::DATA_DIR_ENV),
                    }
                }
            }
        }
        let _restore = RestoreEnv {
            cfg: std::env::var_os(lazyhand_secrets::CONFIG_DIR_ENV),
            state: std::env::var_os(lazyhand_secrets::STATE_DIR_ENV),
            data: std::env::var_os(lazyhand_format::DATA_DIR_ENV),
        };
        // SAFETY: test restores environment variables via Drop guard.
        unsafe {
            std::env::set_var(lazyhand_secrets::CONFIG_DIR_ENV, &config_dir);
            std::env::set_var(lazyhand_secrets::STATE_DIR_ENV, &state_dir);
            std::env::set_var(lazyhand_format::DATA_DIR_ENV, &personal_dir);
        }

        // Single-input shorthand with unknown `owner/repo` stays positional value.
        let shorthand = resolve_run_invocation(&project_dir, Some("owner/repo"), None).unwrap();
        assert!(same_dir(&shorthand.dir, &project_dir));
        assert_eq!(shorthand.positional_value.as_deref(), Some("owner/repo"));

        // Qualified workflow resolves across catalog.
        let qual = resolve_run_invocation(&project_dir, Some("team/shared"), None).unwrap();
        assert!(same_dir(&qual.dir, &team_dir.join("workflows/shared")));
        assert!(qual.positional_value.is_none());

        let collision =
            resolve_run_invocation(&project_dir, Some("personal-only"), None).unwrap_err();
        assert!(collision.to_string().contains("--input repo=personal-only"));
        let bare = resolve_run_invocation(tmp.path(), Some("personal-only"), None).unwrap();
        assert!(same_dir(
            &bare.dir,
            &personal_dir.join("workflows/personal-only")
        ));

        // Ambiguous bare name errors.
        let amb = resolve_run_invocation(&project_dir, Some("shared"), None).unwrap_err();
        assert!(amb.to_string().contains("ambiguous"), "{amb}");

        // Qualified draft works for check, rejected for run.
        let draft =
            resolve_check_target_from(&project_dir, Some(PathBuf::from("team/_drafts/wip")))
                .unwrap();
        assert!(same_dir(&draft, &team_dir.join("_drafts/wip")));
        let run_draft =
            resolve_run_invocation(&project_dir, Some("team/_drafts/wip"), None).unwrap_err();
        assert!(run_draft.to_string().contains("check"), "{run_draft}");
    }

    #[test]
    fn compiled_out_commands_name_the_feature_to_rebuild_with() {
        assert_eq!(
            feature_excluded("init", "setup").to_string(),
            "init is not included in this build (rebuild with --features setup)"
        );
        assert_eq!(
            crate::cli::excluded_command_message("init").as_deref(),
            (!cfg!(feature = "setup"))
                .then_some("init is not included in this build (rebuild with --features setup)")
        );
        assert_eq!(
            crate::cli::excluded_command_message("tui").as_deref(),
            (!cfg!(feature = "tui"))
                .then_some("tui is not included in this build (rebuild with --features tui)")
        );
        assert_eq!(
            crate::cli::excluded_command_message("daemon").as_deref(),
            (!cfg!(feature = "daemon"))
                .then_some("daemon is not included in this build (rebuild with --features daemon)")
        );
        assert_eq!(
            crate::cli::excluded_command_message("remote").as_deref(),
            (!cfg!(feature = "remote"))
                .then_some("remote is not included in this build (rebuild with --features remote)")
        );
        assert_eq!(crate::cli::excluded_command_message("check"), None);
    }
}
