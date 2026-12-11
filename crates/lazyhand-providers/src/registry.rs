use std::path::Path;
use std::sync::Arc;

use indexmap::IndexMap;
use lazyhand_secrets::{SecretName, SecretProvider};
use serde::Serialize;

use crate::config::{ProviderDef, ProviderKind, UserConfig, DEFAULT_OLLAMA_MODEL, DEFAULT_OLLAMA_URL};
use crate::mock::{MockProvider, RecordingProvider};
use crate::ollama::OllamaProvider;
use crate::openai_compat::OpenAiCompatProvider;
use crate::systemone::SystemOneProvider;
use crate::types::{DecisionProvider, ProviderError};

#[derive(Clone, Default)]
pub struct ProviderRegistry {
    providers: IndexMap<String, Arc<dyn DecisionProvider>>,
    defs: IndexMap<String, ProviderDef>,
}

impl std::fmt::Debug for ProviderRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderRegistry")
            .field("aliases", &self.providers.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl ProviderRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, alias: impl Into<String>, provider: Arc<dyn DecisionProvider>) {
        self.providers.insert(alias.into(), provider);
    }

    pub fn from_user_config(
        cfg: &UserConfig,
        secrets: Arc<dyn SecretProvider>,
    ) -> Self {
        let mut reg = Self::new();
        reg.defs = cfg.providers.clone();

        for (alias, def) in &cfg.providers {
            let key_name = def.api_key.as_ref().map(|k| SecretName::new(&k.secret));
            let provider: Arc<dyn DecisionProvider> = match def.kind {
                ProviderKind::Mock => Arc::new(MockProvider::new(alias.clone())),
                ProviderKind::Systemone => Arc::new(SystemOneProvider::new(
                    alias.clone(),
                    def.base_url
                        .clone()
                        .unwrap_or_else(|| "https://opencode.ai/inference/systemone/v1/systemone".into()),
                    def.model.clone().unwrap_or_else(|| "jev-1.14".into()),
                    key_name,
                    Arc::clone(&secrets),
                )),
                ProviderKind::Ollama => Arc::new(OllamaProvider::new(
                    alias.clone(),
                    def.base_url
                        .clone()
                        .unwrap_or_else(|| DEFAULT_OLLAMA_URL.into()),
                    def.model
                        .clone()
                        .unwrap_or_else(|| DEFAULT_OLLAMA_MODEL.into()),
                )),
                ProviderKind::OpenaiCompat => Arc::new(OpenAiCompatProvider::new(
                    alias.clone(),
                    def.base_url
                        .clone()
                        .unwrap_or_else(|| "https://api.openai.com/v1".into()),
                    def.model.clone().unwrap_or_else(|| "gpt-4o-mini".into()),
                    key_name,
                    Arc::clone(&secrets),
                )),
            };
            reg.register(alias.clone(), provider);
        }

        reg
    }

    /// Wrap every registered provider in `RecordingProvider` to record fixtures to `dir`.
    pub fn wrap_with_recorder(&mut self, dir: &Path) {
        for provider in self.providers.values_mut() {
            *provider = Arc::new(RecordingProvider::new(Arc::clone(provider), dir));
        }
    }

    /// Replace all provider lookups with a fixture-backed `MockProvider` (no network).
    pub fn override_with_fixtures(&mut self, dir: &Path, aliases: &[String]) {
        let mock = Arc::new(MockProvider::from_fixture_dir("fixtures", dir));
        for provider in self.providers.values_mut() {
            *provider = Arc::clone(&mock) as Arc<dyn DecisionProvider>;
        }
        for alias in aliases {
            self.providers
                .insert(alias.clone(), Arc::clone(&mock) as Arc<dyn DecisionProvider>);
        }
        self.providers
            .insert("fixtures".into(), mock as Arc<dyn DecisionProvider>);
    }

    pub fn get(&self, alias: &str) -> Result<Arc<dyn DecisionProvider>, ProviderError> {
        self.providers
            .get(alias)
            .cloned()
            .ok_or_else(|| ProviderError::UnknownProvider(alias.to_string()))
    }

    pub fn aliases(&self) -> Vec<String> {
        self.providers.keys().cloned().collect()
    }

    pub fn defs(&self) -> &IndexMap<String, ProviderDef> {
        &self.defs
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DoctorEntry {
    pub alias: String,
    pub kind: ProviderKind,
    pub base_url: Option<String>,
    pub model: Option<String>,
    pub api_key_secret: Option<String>,
    pub api_key_present: Option<bool>,
    pub reachable: bool,
    pub installed_models: Vec<String>,
    pub detail: String,
}

/// Inspect every configured provider: secret name presence, endpoint reachability,
/// and for Ollama, installed models + WSL hints on failure.
pub async fn run_providers_doctor(
    cfg: &UserConfig,
    secrets: &dyn SecretProvider,
) -> Vec<DoctorEntry> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .unwrap_or_default();

    let mut out = Vec::new();
    for (alias, def) in &cfg.providers {
        let key_name = def.api_key.as_ref().map(|k| k.secret.clone());
        let key_present = match &key_name {
            Some(name) => Some(secrets.is_present(&SecretName::new(name)).await),
            None => None,
        };

        let mut reachable = false;
        let mut installed_models = Vec::new();
        let detail = match def.kind {
            ProviderKind::Mock => {
                reachable = true;
                "mock provider (offline)".into()
            }
            ProviderKind::Ollama => {
                let url = def
                    .base_url
                    .clone()
                    .unwrap_or_else(|| DEFAULT_OLLAMA_URL.into());
                let ollama = OllamaProvider::new(
                    alias.clone(),
                    url.clone(),
                    def.model
                        .clone()
                        .unwrap_or_else(|| DEFAULT_OLLAMA_MODEL.into()),
                );
                match ollama.list_models().await {
                    Ok(models) => {
                        reachable = true;
                        let wanted = def.model.as_deref().unwrap_or(DEFAULT_OLLAMA_MODEL);
                        let has_model = models.iter().any(|m| m == wanted || m.starts_with(&format!("{wanted}:")));
                        installed_models = models;
                        if has_model {
                            format!("reachable; configured model `{wanted}` is installed")
                        } else {
                            format!(
                                "reachable ({} models installed), but configured model `{wanted}` not found (run `ollama pull {wanted}`)",
                                installed_models.len()
                            )
                        }
                    }
                    Err(e) => e,
                }
            }
            ProviderKind::Systemone | ProviderKind::OpenaiCompat => {
                if let Some(url) = &def.base_url {
                    match client.head(url).send().await {
                        Ok(resp) => {
                            reachable = true;
                            format!("endpoint reachable (HEAD -> HTTP {})", resp.status().as_u16())
                        }
                        Err(e) => format!("endpoint check failed: {e}"),
                    }
                } else {
                    "no base_url configured".into()
                }
            }
        };

        out.push(DoctorEntry {
            alias: alias.clone(),
            kind: def.kind,
            base_url: def.base_url.clone(),
            model: def.model.clone(),
            api_key_secret: key_name,
            api_key_present: key_present,
            reachable,
            installed_models,
            detail,
        });
    }

    out
}

/// Extract host string from a URL for `limits.limitRuntimeHosts` enforcement.
pub fn extract_host_from_url(raw_url: &str) -> Option<String> {
    url::Url::parse(raw_url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_string()))
}
