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
    /// Forwarded as-is to OpenAI-compatible models that support effort selection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    /// Model context window. Unset Ollama providers discover this from `/api/show`.
    #[serde(default)]
    pub max_context_tokens: Option<u64>,
    /// Per-turn completion cap for agent calls against this model.
    #[serde(default)]
    pub max_output_tokens: Option<u64>,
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

        let mut candidates = Vec::new();
        if let Some(default_path) = Self::default_config_path() {
            candidates.push(default_path);
        }
        if let Some(project_toml) = project_root.and_then(discover_project_toml)
            && !candidates.iter().any(|existing| existing == &project_toml)
        {
            candidates.push(project_toml);
        }
        for path in candidates {
            if !path.exists() {
                continue;
            }
            let text = std::fs::read_to_string(&path)
                .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
            let parsed: UserConfig = toml::from_str(&text)
                .map_err(|e| format!("invalid TOML in {}: {e}", path.display()))?;
            cfg.providers.extend(parsed.providers);
            loaded_paths.push(path);
        }

        let ollama_env_url = resolve_ollama_env_url();
        if let Some(existing) = cfg.providers.get_mut("ollama") {
            if let Some(env_url) = ollama_env_url {
                existing.base_url = Some(env_url);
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
                    reasoning_effort: None,
                    max_context_tokens: None,
                    max_output_tokens: None,
                },
            );
        }

        Ok((cfg, loaded_paths))
    }
}

fn discover_project_toml(start: &Path) -> Option<PathBuf> {
    let start = if start.is_relative() {
        std::env::current_dir().ok()?.join(start)
    } else {
        start.to_path_buf()
    };
    let mut cur = if start.is_file() {
        start.parent()?.to_path_buf()
    } else {
        start
    };
    loop {
        let candidate = cur.join("lazyhand.toml");
        if candidate.is_file() {
            return Some(candidate);
        }
        if !cur.pop() {
            return None;
        }
    }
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
