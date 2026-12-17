use std::path::PathBuf;

/// Overrides `dirs::config_dir()/lazyhand` for the user config and credentials file.
pub const CONFIG_DIR_ENV: &str = "LAZYHAND_CONFIG_DIR";

pub fn user_config_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var(CONFIG_DIR_ENV) {
        let dir = dir.trim();
        if !dir.is_empty() {
            return Some(PathBuf::from(dir));
        }
    }
    dirs::config_dir().map(|dir| dir.join("lazyhand"))
}

pub fn user_config_path() -> Option<PathBuf> {
    user_config_dir().map(|dir| dir.join("lazyhand.toml"))
}

pub fn credentials_path() -> Option<PathBuf> {
    user_config_dir().map(|dir| dir.join("credentials.toml"))
}
