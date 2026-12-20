use std::path::{Path, PathBuf};

use lazyhand_format::{Workspace, is_harness_dir};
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
    Workspace::discover(&start).is_some() || is_harness_dir(&start)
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
    format!(
        "`{display}` has no Lazyhand workspace (`lazyhand.toml`) or harness (`manifest.yaml` and `harness.lua`).\n\
         \n\
         Next steps:\n\
         {help_line}\n\
         {init_line}\n\
         {new_line}\n\
         {open_line}\n\
         {tui_line}\n\
         {run_line}",
        help_line = "  lazyhand --help               Learn more about commands and options",
        new_line = "  lazyhand new <name>           Create a project (`--template`; see `lazyhand new --help`)",
        open_line = "  cd <workspace> && lazyhand    Open an existing workspace",
        tui_line = "  lazyhand tui <path>           Open a workspace or harness by path",
        run_line = "  lazyhand run <path>           Run a harness by path",
    )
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
            assert!(help.contains("harness.lua"), "{help}");
            assert!(help.contains("lazyhand --help"), "{help}");
            assert!(help.contains("lazyhand init"), "{help}");
            assert!(help.contains("lazyhand new <name>"), "{help}");
            assert!(help.contains("--template"), "{help}");
            assert!(help.contains("lazyhand new --help"), "{help}");
            assert!(help.contains("cd <workspace> && lazyhand"), "{help}");
            assert!(help.contains("lazyhand tui <path>"), "{help}");
            assert!(!help.contains("no lazyhand.toml workspace found"), "{help}");
            let help_at = help.find("lazyhand --help").expect("help step");
            let init_at = help.find("lazyhand init").expect("init step");
            assert!(help_at < init_at, "{help}");
            if configured {
                assert!(
                    help.contains("Review or change provider and API key setup"),
                    "{help}"
                );
            } else {
                assert!(
                    help.contains("First-time provider and API key setup"),
                    "{help}"
                );
            }
        }
    }
}
