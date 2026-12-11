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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiKeyConfig {
    pub secret: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderDef {
    pub kind: ProviderKind,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub api_key: Option<ApiKeyConfig>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UserConfig {
    #[serde(default)]
    pub providers: IndexMap<String, ProviderDef>,
}

impl UserConfig {
    pub fn default_config_path() -> Option<PathBuf> {
        dirs::config_dir().map(|d| d.join("lazyhand").join("lazyhand.toml"))
    }

    pub fn load_with_defaults(project_root: Option<&Path>) -> Result<(Self, Vec<PathBuf>), String> {
        let mut cfg = Self::default();
        let mut loaded_paths = Vec::new();

        // 1. User-level config (~/.config/lazyhand/lazyhand.toml)
        if let Some(user_path) = Self::default_config_path() {
            if user_path.exists() {
                let text = std::fs::read_to_string(&user_path)
                    .map_err(|e| format!("failed to read {}: {e}", user_path.display()))?;
                let parsed: UserConfig = toml::from_str(&text)
                    .map_err(|e| format!("invalid TOML in {}: {e}", user_path.display()))?;
                for (k, v) in parsed.providers {
                    cfg.providers.insert(k, v);
                }
                loaded_paths.push(user_path);
            }
        }

        // 2. Optional project-level config (./lazyhand.toml)
        if let Some(root) = project_root {
            let proj_path = root.join("lazyhand.toml");
            if proj_path.exists() {
                let text = std::fs::read_to_string(&proj_path)
                    .map_err(|e| format!("failed to read {}: {e}", proj_path.display()))?;
                let parsed: UserConfig = toml::from_str(&text)
                    .map_err(|e| format!("invalid TOML in {}: {e}", proj_path.display()))?;
                for (k, v) in parsed.providers {
                    cfg.providers.insert(k, v);
                }
                loaded_paths.push(proj_path);
            }
        }

        // 3. Ensure default Ollama entry exists for WSL (http://127.0.0.1:11434)
        let ollama_env_url = resolve_ollama_env_url();
        if let Some(existing) = cfg.providers.get_mut("ollama") {
            if let Some(env_url) = &ollama_env_url {
                existing.base_url = Some(env_url.clone());
            } else if existing.base_url.is_none() {
                existing.base_url = Some(DEFAULT_OLLAMA_URL.into());
            }
        } else {
            cfg.providers.insert(
                "ollama".into(),
                ProviderDef {
                    kind: ProviderKind::Ollama,
                    base_url: Some(
                        ollama_env_url.unwrap_or_else(|| DEFAULT_OLLAMA_URL.to_string()),
                    ),
                    model: Some(DEFAULT_OLLAMA_MODEL.into()),
                    api_key: None,
                },
            );
        }

        Ok((cfg, loaded_paths))
    }
}

/// Resolve Ollama URL override from `LAZYHAND_PROVIDER_OLLAMA_URL` or `OLLAMA_HOST`.
pub fn resolve_ollama_env_url() -> Option<String> {
    if let Ok(url) = std::env::var("LAZYHAND_PROVIDER_OLLAMA_URL") {
        if !url.trim().is_empty() {
            return Some(url.trim().trim_end_matches('/').to_string());
        }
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
