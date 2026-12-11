use lazyhand_secrets::{SecretName, SecretProvider};
use serde::Serialize;

use crate::config::{DEFAULT_OLLAMA_MODEL, DEFAULT_OLLAMA_URL, ProviderKind, UserConfig};
use crate::ollama::OllamaProvider;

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
                    url,
                    def.model
                        .clone()
                        .unwrap_or_else(|| DEFAULT_OLLAMA_MODEL.into()),
                );
                match ollama.list_models().await {
                    Ok(models) => {
                        reachable = true;
                        let wanted = def.model.as_deref().unwrap_or(DEFAULT_OLLAMA_MODEL);
                        let has_model = models
                            .iter()
                            .any(|m| m == wanted || m.starts_with(&format!("{wanted}:")));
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
                            format!(
                                "endpoint reachable (HEAD -> HTTP {})",
                                resp.status().as_u16()
                            )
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
