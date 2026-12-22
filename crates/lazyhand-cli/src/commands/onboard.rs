use std::path::{Path, PathBuf};

use lazyhand_format::{Workspace, is_workflow_dir};
use lazyhand_providers::UserConfig;

pub(crate) fn cwd_can_open_workspace() -> bool {
    std::env::current_dir()
        .ok()
        .is_some_and(|cwd| can_open_workspace(&cwd))
}

pub(crate) fn can_open_workspace(path: &Path) -> bool {
    let Ok(start) = path.canonicalize() else {
        return false;
    };
    Workspace::discover(&start).is_some() || is_workflow_dir(&start)
}

pub(crate) fn missing_workspace_help(path: &Path) -> String {
    missing_workspace_help_for_setup(path, machine_configured())
}

fn missing_workspace_help_for_setup(path: &Path, configured: bool) -> String {
    let display = path.display();
    let init_line = if configured {
        "  lazyhand init                 Review or change provider and API key setup"
    } else {
        "  lazyhand init                 First-time provider and API key setup"
    };
    let mut help = format!(
        "`{display}` has no Lazyhand workspace (`lazyhand.toml`) or workflow (`manifest.yaml` and `workflow.lua`).\n\
         \n\
         Next steps:\n\
         {help_line}\n",
        help_line = "  lazyhand --help               Learn more about commands and options",
    );
    if cfg!(feature = "setup") {
        help.push_str(init_line);
        help.push('\n');
    }
    help.push_str(
        "  lazyhand new <name>           Create a project (`--template`; see `lazyhand new --help`)\n",
    );
    help.push_str("  cd <workspace> && lazyhand    Open an existing workspace\n");
    if cfg!(feature = "tui") {
        help.push_str("  lazyhand tui <path>           Open a workspace or workflow by path\n");
    }
    help.push_str("  lazyhand run <path>           Run a workflow by path");
    help
}

pub(crate) fn missing_workspace_help_for(path: &Path) -> String {
    let resolved = path.canonicalize().unwrap_or_else(|_| absolutize(path));
    missing_workspace_help(&resolved)
}

fn absolutize(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

fn machine_configured() -> bool {
    UserConfig::default_config_path().is_some_and(|path| path.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_lists_init_new_and_open_commands() {
        for configured in [false, true] {
            let help = missing_workspace_help_for_setup(Path::new("/tmp/empty"), configured);
            assert!(help.contains("lazyhand.toml"), "{help}");
            assert!(help.contains("manifest.yaml"), "{help}");
            assert!(help.contains("workflow.lua"), "{help}");
            assert!(help.contains("lazyhand --help"), "{help}");
            assert_eq!(
                help.contains("lazyhand init"),
                cfg!(feature = "setup"),
                "{help}"
            );
            assert!(help.contains("lazyhand new <name>"), "{help}");
            assert!(help.contains("--template"), "{help}");
            assert!(help.contains("lazyhand new --help"), "{help}");
            assert!(help.contains("cd <workspace> && lazyhand"), "{help}");
            assert_eq!(
                help.contains("lazyhand tui <path>"),
                cfg!(feature = "tui"),
                "{help}"
            );
            assert!(!help.contains("no lazyhand.toml workspace found"), "{help}");
            let help_at = help.find("lazyhand --help").expect("help step");
            if cfg!(feature = "setup") {
                let init_at = help.find("lazyhand init").expect("init step");
                assert!(help_at < init_at, "{help}");
            }
            if configured {
                assert_eq!(
                    help.contains("Review or change provider and API key setup"),
                    cfg!(feature = "setup"),
                    "{help}"
                );
            } else {
                assert_eq!(
                    help.contains("First-time provider and API key setup"),
                    cfg!(feature = "setup"),
                    "{help}"
                );
            }
        }
    }
}
