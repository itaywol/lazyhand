use std::collections::BTreeMap;
use std::time::Duration;

use serde::Deserialize;

use crate::manifest::DurationSpec;

/// `[secrets]` in `lazyhand.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct SecretsConfig {
    /// Explicit backend order. When omitted, 1Password is inserted between `env` and
    /// `keychain` only if `[secrets.onepassword] enabled = true`.
    #[serde(default)]
    pub order: Option<Vec<String>>,
    #[serde(default)]
    pub onepassword: OnePasswordSecretsConfig,
}

/// `[secrets.onepassword]` in `lazyhand.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct OnePasswordSecretsConfig {
    /// Off unless set. Does not by itself override an explicit `[secrets].order`.
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub vault: Option<String>,
    /// Forwarded as `op --account` for a desktop CLI session.
    #[serde(default)]
    pub account: Option<String>,
    /// Item field used by the vault template. Defaults to `credential`.
    #[serde(default)]
    pub field: Option<String>,
    /// `op` binary name or path. Defaults to `op` on `PATH`.
    #[serde(default)]
    pub op_bin: Option<String>,
    /// Kills a hung `op` process. Defaults to 10 seconds.
    #[serde(default)]
    pub timeout: Option<DurationSpec>,
    /// Process-memory cache lifetime. Defaults to 5 minutes.
    #[serde(default)]
    pub cache_ttl: Option<DurationSpec>,
    /// Secret name to `op://` reference. Entries replace the vault template.
    #[serde(default)]
    pub refs: BTreeMap<String, String>,
}

impl SecretsConfig {
    pub fn resolution_order(&self) -> Vec<String> {
        if let Some(order) = &self.order {
            return order.clone();
        }
        let mut order = vec![
            "env".to_string(),
            "keychain".to_string(),
            "file".to_string(),
        ];
        if self.onepassword.enabled {
            let at = order.iter().position(|id| id == "keychain").unwrap_or(1);
            order.insert(at, "1password".to_string());
        }
        order
    }

    pub fn uses_onepassword(&self) -> bool {
        self.resolution_order().iter().any(|id| id == "1password")
    }
}

impl OnePasswordSecretsConfig {
    pub fn timeout_or_default(&self) -> Duration {
        self.timeout
            .map(|timeout| timeout.as_duration())
            .unwrap_or(Duration::from_secs(10))
    }

    pub fn cache_ttl_or_default(&self) -> Duration {
        self.cache_ttl
            .map(|ttl| ttl.as_duration())
            .unwrap_or(Duration::from_secs(5 * 60))
    }
}

#[derive(Debug, Deserialize)]
struct SecretsFile {
    #[serde(default)]
    secrets: Option<SecretsConfig>,
}

/// `Some` when the file contains a `[secrets]` table.
pub fn secrets_from_toml(text: &str) -> Result<Option<SecretsConfig>, String> {
    let parsed: SecretsFile = toml::from_str(text).map_err(|err| err.to_string())?;
    Ok(parsed.secrets)
}

/// Load `[secrets]` from the user config, then overlay `project_toml` when it is a different file.
pub fn load_secrets_config(
    project_toml: Option<&std::path::Path>,
) -> Result<SecretsConfig, String> {
    let user_path = lazyhand_secrets::user_config_path();
    let mut selected = match user_path.as_ref() {
        Some(path) => read_secrets_file(path)?,
        None => None,
    };
    if let Some(path) = project_toml {
        let same_file = user_path.as_ref().is_some_and(|user| user == path);
        if !same_file && let Some(project) = read_secrets_file(path)? {
            selected = Some(project);
        }
    }
    Ok(selected.unwrap_or_default())
}

fn read_secrets_file(path: &std::path::Path) -> Result<Option<SecretsConfig>, String> {
    if !path.is_file() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(path)
        .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
    secrets_from_toml(&text).map_err(|err| format!("invalid TOML in {}: {err}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_by_default_and_enabled_inserts_before_keychain() {
        assert!(
            secrets_from_toml("[workspace]\nworkflows = [\".\"]\n")
                .unwrap()
                .is_none()
        );

        let disabled = secrets_from_toml("[secrets.onepassword]\nvault = \"Example\"\n")
            .unwrap()
            .unwrap();
        assert!(!disabled.onepassword.enabled);
        assert_eq!(disabled.resolution_order(), vec!["env", "keychain", "file"]);
        assert!(!disabled.uses_onepassword());

        let enabled = secrets_from_toml("[secrets.onepassword]\nenabled = true\n")
            .unwrap()
            .unwrap();
        assert_eq!(
            enabled.resolution_order(),
            vec!["env", "1password", "keychain", "file"]
        );
        assert!(enabled.uses_onepassword());
        assert_eq!(
            enabled.onepassword.timeout_or_default(),
            Duration::from_secs(10)
        );
        assert_eq!(
            enabled.onepassword.cache_ttl_or_default(),
            Duration::from_secs(300)
        );
    }

    #[test]
    fn explicit_order_and_refs_parse() {
        let text = r#"
[secrets]
order = ["file", "1password", "env"]

[secrets.onepassword]
enabled = false
vault = "Example"
account = "example.1password.com"
field = "password"
op_bin = "op"
timeout = "10s"
cache_ttl = "5m"

[secrets.onepassword.refs]
OPENAI_API_KEY = "op://Example/OpenAI/credential"
"#;
        let cfg = secrets_from_toml(text).unwrap().unwrap();
        assert_eq!(cfg.resolution_order(), vec!["file", "1password", "env"]);
        assert!(cfg.uses_onepassword());
        assert!(!cfg.onepassword.enabled);
        assert_eq!(cfg.onepassword.vault.as_deref(), Some("Example"));
        assert_eq!(
            cfg.onepassword.account.as_deref(),
            Some("example.1password.com")
        );
        assert_eq!(cfg.onepassword.field.as_deref(), Some("password"));
        assert_eq!(
            cfg.onepassword.timeout_or_default(),
            Duration::from_secs(10)
        );
        assert_eq!(
            cfg.onepassword.cache_ttl_or_default(),
            Duration::from_secs(300)
        );
        assert_eq!(
            cfg.onepassword
                .refs
                .get("OPENAI_API_KEY")
                .map(String::as_str),
            Some("op://Example/OpenAI/credential")
        );
    }

    #[test]
    fn unknown_fields_and_bad_durations_fail() {
        assert!(secrets_from_toml("[secrets]\nnope = true\n").is_err());
        assert!(secrets_from_toml("[secrets.onepassword]\ntimeout = \"soon\"\n").is_err());
    }

    #[test]
    fn workspace_reads_secrets_table() {
        let tmp = tempfile::tempdir().unwrap();
        let root = camino::Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap();
        std::fs::write(
            root.join("lazyhand.toml"),
            "[workspace]\nworkflows = [\".\"]\n\n[secrets.onepassword]\nenabled = true\nvault = \"Example\"\n",
        )
        .unwrap();
        let secrets = crate::Workspace::at(&root).secrets().unwrap().unwrap();
        assert!(secrets.uses_onepassword());
        assert_eq!(secrets.onepassword.vault.as_deref(), Some("Example"));
    }
}
