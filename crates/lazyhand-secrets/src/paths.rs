use std::path::PathBuf;

/// Overrides `dirs::config_dir()/lazyhand` for the user config and credentials file.
pub const CONFIG_DIR_ENV: &str = "LAZYHAND_CONFIG_DIR";

/// Overrides `dirs::state_dir()/lazyhand` for mutable host state.
pub const STATE_DIR_ENV: &str = "LAZYHAND_STATE_DIR";

pub fn user_config_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var(CONFIG_DIR_ENV) {
        let dir = dir.trim();
        if !dir.is_empty() {
            return Some(PathBuf::from(dir));
        }
    }
    dirs::config_dir().map(|dir| dir.join("lazyhand"))
}

pub fn state_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var(STATE_DIR_ENV) {
        let dir = dir.trim();
        if !dir.is_empty() {
            return Some(PathBuf::from(dir));
        }
    }
    dirs::state_dir()
        .or_else(dirs::data_local_dir)
        .map(|dir| dir.join("lazyhand"))
}

pub fn user_config_path() -> Option<PathBuf> {
    user_config_dir().map(|dir| dir.join("lazyhand.toml"))
}

pub fn credentials_path() -> Option<PathBuf> {
    user_config_dir().map(|dir| dir.join("credentials.toml"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_dir_honors_env_override() {
        let tmp = tempfile::tempdir().unwrap();
        let prev = std::env::var_os(STATE_DIR_ENV);
        // SAFETY: test restores STATE_DIR_ENV before returning.
        unsafe {
            std::env::set_var(STATE_DIR_ENV, tmp.path());
        }
        assert_eq!(state_dir().as_deref(), Some(tmp.path()));
        unsafe {
            std::env::set_var(STATE_DIR_ENV, "   ");
        }
        assert_ne!(state_dir().as_deref(), Some(tmp.path()));
        unsafe {
            match prev {
                Some(val) => std::env::set_var(STATE_DIR_ENV, val),
                None => std::env::remove_var(STATE_DIR_ENV),
            }
        }
    }
}
