use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

pub const DEFAULT_OLLAMA_URL: &str = "http://127.0.0.1:11434";
pub const DEFAULT_OLLAMA_MODEL: &str = "gpt-oss:20b";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    Mock,
    Systemone,
    Ollama,
    OpenaiCompat,
    GrokCli,
    GrokBuild,
    Bedrock,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiKeyConfig {
    pub secret: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderDef {
    pub kind: ProviderKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_arn: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub session_tags: BTreeMap<String, String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub api_key: Option<ApiKeyConfig>,
    /// Forwarded as-is to OpenAI-compatible models that support effort selection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    /// Model context window. Unset Ollama providers discover this from `/api/show`.
    #[serde(default)]
    pub max_context_tokens: Option<u64>,
    /// Per-turn completion cap for agent calls against this model.
    #[serde(default)]
    pub max_output_tokens: Option<u64>,
    /// Optional CLI binary. `bin` is accepted as an alias. Defaults to `grok` on `PATH`.
    #[serde(default, alias = "bin", skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

impl ProviderDef {
    pub fn validate(&self) -> Result<(), String> {
        if self.kind != ProviderKind::Bedrock
            && (self.profile.is_some()
                || self.region.is_some()
                || self.role_arn.is_some()
                || !self.session_tags.is_empty())
        {
            return Err(
                "region, profile, role_arn and session_tags are only valid for bedrock".into(),
            );
        }
        if !self.kind.user_global_only() {
            return Ok(());
        }
        if self.api_key.is_some() || self.command.is_some() || self.base_url.is_some() {
            return Err(format!(
                "{} uses host authentication; omit api_key, command and base_url",
                self.kind.as_str()
            ));
        }
        let model = self.model.as_deref().unwrap_or_default();
        if model.is_empty()
            || model.starts_with('-')
            || model.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return Err("set an explicit model ID".into());
        }
        match self.kind {
            ProviderKind::Bedrock => {
                crate::bedrock::session::validate(self.role_arn.as_deref(), &self.session_tags)?;
                if !self
                    .region
                    .as_deref()
                    .is_some_and(crate::bedrock::valid_region)
                {
                    return Err("set a valid AWS region for bedrock".into());
                }
                if self
                    .profile
                    .as_deref()
                    .is_some_and(|p| !crate::bedrock::valid_profile(p))
                {
                    return Err("invalid AWS profile name".into());
                }
            }
            ProviderKind::GrokBuild => {
                if !model.starts_with("grok-")
                    || model == "grok-"
                    || !model
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
                {
                    return Err("grok_build requires a Grok model ID such as grok-4.7".into());
                }
                if let Some(effort) = self.reasoning_effort.as_deref()
                    && !crate::grok_build::valid_effort(effort)
                {
                    return Err("invalid Grok Build reasoning effort".into());
                }
            }
            _ => unreachable!(),
        }
        Ok(())
    }

    pub fn usage_label(&self) -> String {
        match self.kind {
            ProviderKind::Bedrock => {
                let mut label = format!(
                    "AWS billing · {} · {}",
                    self.profile.as_deref().unwrap_or("AWS credential chain"),
                    self.region.as_deref().unwrap_or("no region")
                );
                if let Some(role) = &self.role_arn {
                    label.push_str(&format!(" · {role}"));
                }
                if !self.session_tags.is_empty() {
                    label.push_str(&format!(
                        " · session tags: {}",
                        self.session_tags
                            .keys()
                            .cloned()
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
                label
            }
            ProviderKind::GrokBuild => "Grok Build · subscription".into(),
            ProviderKind::GrokCli => "Grok CLI · unrestricted only".into(),
            ProviderKind::Mock => "Mock · offline".into(),
            ProviderKind::Ollama => "Ollama".into(),
            ProviderKind::OpenaiCompat | ProviderKind::Systemone => "API billing".into(),
        }
    }

    pub fn availability_issue(&self, restricted: bool) -> Option<String> {
        if let Err(err) = self.validate() {
            return Some(err);
        }
        match self.kind {
            ProviderKind::GrokBuild => crate::grok_build::preflight().err(),
            ProviderKind::GrokCli if restricted => {
                Some("CLI unavailable for restricted runs".into())
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserDefaults {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UserConfig {
    #[serde(default)]
    pub providers: IndexMap<String, ProviderDef>,
    #[serde(default)]
    pub defaults: UserDefaults,
}

impl UserConfig {
    pub fn default_config_path() -> Option<PathBuf> {
        lazyhand_secrets::user_config_path()
    }

    /// User-global config only. Missing file is an empty config.
    pub fn load_global() -> Result<Self, String> {
        let Some(path) = Self::default_config_path() else {
            return Ok(Self::default());
        };
        if !path.is_file() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        let config: Self = toml::from_str(&text)
            .map_err(|e| format!("invalid TOML in {}: {e}", path.display()))?;
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<(), String> {
        for (alias, def) in &self.providers {
            def.validate()
                .map_err(|err| format!("provider `{alias}`: {err}"))?;
        }
        Ok(())
    }

    pub(crate) fn from_effective(raw: toml::Value) -> Result<Self, String> {
        let mut cfg: Self = raw
            .try_into()
            .map_err(|e| format!("invalid merged provider config: {e}"))?;
        cfg.validate()?;
        let global = Self::load_global()?;
        for (alias, def) in cfg.providers.iter().chain(global.providers.iter()) {
            if def.kind.user_global_only()
                && global.providers.get(alias) != cfg.providers.get(alias)
            {
                return Err(format!(
                    "provider `{alias}` uses host credentials; define it only in the user config and remove any workspace override"
                ));
            }
        }
        if let Some(existing) = cfg.providers.get_mut("ollama")
            && existing.kind == ProviderKind::Ollama
        {
            if let Some(env_url) = resolve_ollama_env_url() {
                existing.base_url = Some(env_url);
            } else if existing.base_url.is_none() {
                existing.base_url = Some(DEFAULT_OLLAMA_URL.into());
            }
        }
        Ok(cfg)
    }

    pub fn load_with_defaults(project_root: Option<&Path>) -> Result<(Self, Vec<PathBuf>), String> {
        let workspace = project_root
            .and_then(discover_workspace_toml)
            .and_then(|path| path.parent().map(Path::to_path_buf));
        let loaded = lazyhand_format::load_effective_config(workspace.as_deref().or(project_root))?;
        let mut loaded_paths = Vec::new();
        if let Some(path) = loaded.user_path.filter(|path| path.is_file()) {
            loaded_paths.push(path);
        }
        if let Some(path) = loaded.workspace_path.filter(|path| path.is_file()) {
            loaded_paths.push(path);
        }
        Ok((Self::from_effective(loaded.raw)?, loaded_paths))
    }

    #[cfg(test)]
    fn merge_from(&mut self, parsed: UserConfig) {
        self.providers.extend(parsed.providers);
        if parsed.defaults.provider.is_some() {
            self.defaults.provider = parsed.defaults.provider;
        }
    }

    /// Insert `[providers.<alias>]` and `[defaults].provider` into a user config file.
    /// Other tables already in the file are kept.
    pub fn save_provider_file(
        path: &Path,
        alias: &str,
        def: &ProviderDef,
        default_provider: &str,
    ) -> Result<(), String> {
        write_provider_file(path, alias, def, Some(default_provider))
    }

    /// Replace one provider table and keep every other table, including `[defaults]`.
    pub fn update_provider_file(path: &Path, alias: &str, def: &ProviderDef) -> Result<(), String> {
        write_provider_file(path, alias, def, None)
    }

    pub fn save_global_provider(
        alias: &str,
        def: &ProviderDef,
        default_provider: &str,
    ) -> Result<PathBuf, String> {
        let path = Self::default_config_path()
            .ok_or_else(|| "no user config directory is available".to_string())?;
        Self::save_provider_file(&path, alias, def, default_provider)?;
        Ok(path)
    }
}

fn write_provider_file(
    path: &Path,
    alias: &str,
    def: &ProviderDef,
    default_provider: Option<&str>,
) -> Result<(), String> {
    let mut root: toml::Value = if path.is_file() {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        toml::from_str(&text).map_err(|e| format!("invalid TOML in {}: {e}", path.display()))?
    } else {
        toml::Value::Table(toml::Table::new())
    };
    let table = root
        .as_table_mut()
        .ok_or_else(|| format!("{} is not a TOML table", path.display()))?;
    if let Some(default_provider) = default_provider {
        let defaults = table
            .entry("defaults")
            .or_insert_with(|| toml::Value::Table(toml::Table::new()));
        let defaults = defaults
            .as_table_mut()
            .ok_or_else(|| "[defaults] is not a table".to_string())?;
        defaults.insert(
            "provider".into(),
            toml::Value::String(default_provider.to_string()),
        );
    }
    let providers = table
        .entry("providers")
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    let providers = providers
        .as_table_mut()
        .ok_or_else(|| "[providers] is not a table".to_string())?;
    let fragment = toml::to_string(def).map_err(|e| format!("failed to encode provider: {e}"))?;
    let value: toml::Value =
        toml::from_str(&fragment).map_err(|e| format!("failed to encode provider: {e}"))?;
    providers.insert(alias.to_string(), value);
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    let rendered = toml::to_string_pretty(&root)
        .map_err(|e| format!("failed to encode {}: {e}", path.display()))?;
    std::fs::write(path, rendered)
        .map_err(|e| format!("failed to write {}: {e}", path.display()))?;
    Ok(())
}

fn discover_workspace_toml(start: &Path) -> Option<PathBuf> {
    let start = if start.is_relative() {
        std::env::current_dir().ok()?.join(start)
    } else {
        start.to_path_buf()
    };
    lazyhand_format::Workspace::discover(&start).map(|workspace| workspace.toml_path())
}

/// Resolve Ollama URL override from `LAZYHAND_PROVIDER_OLLAMA_URL` or `OLLAMA_HOST`.
pub fn resolve_ollama_env_url() -> Option<String> {
    if let Ok(url) = std::env::var("LAZYHAND_PROVIDER_OLLAMA_URL")
        && !url.trim().is_empty()
    {
        return Some(url.trim().trim_end_matches('/').to_string());
    }
    if let Ok(host) = std::env::var("OLLAMA_HOST") {
        let h = host.trim();
        if !h.is_empty() {
            if h.starts_with("http://") || h.starts_with("https://") {
                return Some(h.trim_end_matches('/').to_string());
            }
            if h.contains(':') {
                return Some(format!("http://{h}"));
            }
            return Some(format!("http://{h}:11434"));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grok_cli_accepts_command_and_bin_alias() {
        let parsed: UserConfig = toml::from_str(
            r#"
[providers.grok]
kind = "grok_cli"
command = "/opt/grok"

[providers.other]
kind = "grok_cli"
bin = "grok-next"
"#,
        )
        .unwrap();
        assert_eq!(parsed.providers["grok"].kind, ProviderKind::GrokCli);
        assert_eq!(
            parsed.providers["grok"].command.as_deref(),
            Some("/opt/grok")
        );
        assert_eq!(
            parsed.providers["other"].command.as_deref(),
            Some("grok-next")
        );
    }

    #[test]
    fn defaults_parse_and_older_configs_stay_valid() {
        let older: UserConfig = toml::from_str(
            r#"
[providers.ollama]
kind = "ollama"
model = "gpt-oss:20b"
"#,
        )
        .unwrap();
        assert!(older.defaults.provider.is_none());
        assert!(older.providers.contains_key("ollama"));

        let with_defaults: UserConfig = toml::from_str(
            r#"
[defaults]
provider = "openai"

[providers.openai]
kind = "openai_compat"
model = "gpt-4o-mini"
"#,
        )
        .unwrap();
        assert_eq!(with_defaults.defaults.provider.as_deref(), Some("openai"));

        let mut merged = older;
        merged.merge_from(with_defaults);
        assert_eq!(merged.defaults.provider.as_deref(), Some("openai"));
        assert!(merged.providers.contains_key("ollama"));
        assert!(merged.providers.contains_key("openai"));
    }

    #[test]
    fn save_provider_file_sets_defaults_and_keeps_other_tables() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("lazyhand.toml");
        std::fs::write(&path, "[approvals]\nchannel = \"terminal\"\n").unwrap();
        let def = ProviderDef {
            kind: ProviderKind::OpenaiCompat,
            region: None,
            profile: None,
            role_arn: None,
            session_tags: Default::default(),
            base_url: Some("https://api.openai.com/v1".into()),
            model: Some("gpt-4o-mini".into()),
            api_key: Some(ApiKeyConfig {
                secret: "OPENAI_API_KEY".into(),
            }),
            reasoning_effort: None,
            max_context_tokens: Some(128_000),
            max_output_tokens: Some(16_384),
            command: None,
        };
        UserConfig::save_provider_file(&path, "openai", &def, "openai").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("[approvals]"), "{text}");
        assert!(text.contains("channel = \"terminal\""), "{text}");
        assert!(text.contains("[defaults]"), "{text}");
        assert!(text.contains("provider = \"openai\""), "{text}");
        assert!(!text.contains("sk-"), "{text}");

        let parsed: UserConfig = toml::from_str(&text).unwrap();
        assert_eq!(parsed.defaults.provider.as_deref(), Some("openai"));
        assert_eq!(parsed.providers["openai"].kind, ProviderKind::OpenaiCompat);
        assert_eq!(
            parsed.providers["openai"].api_key.as_ref().unwrap().secret,
            "OPENAI_API_KEY"
        );
    }
}
