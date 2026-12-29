use lazyhand_secrets::{Secret, SecretName, SecretProvider};
use serde::Serialize;

use crate::config::{
    DEFAULT_OLLAMA_MODEL, DEFAULT_OLLAMA_URL, ProviderDef, ProviderKind, UserConfig,
};
use crate::ollama::OllamaProvider;

#[derive(Debug, Clone, Serialize)]
pub struct DoctorEntry {
    pub alias: String,
    #[serde(skip)]
    definition: ProviderDef,
    pub kind: ProviderKind,
    pub base_url: Option<String>,
    pub model: Option<String>,
    pub api_key_secret: Option<String>,
    pub api_key_present: Option<bool>,
    /// The endpoint answered an HTTP request.
    pub reachable: bool,
    /// The configured check succeeded (auth included, and the Ollama model is installed).
    pub ok: bool,
    pub installed_models: Vec<String>,
    pub detail: String,
}

impl DoctorEntry {
    pub fn status_for(&self, alias: &str, definition: &ProviderDef) -> Option<&'static str> {
        if self.alias != alias || &self.definition != definition {
            return None;
        }
        Some(if self.ok && definition.role_arn.is_some() {
            "source credentials OK, role untested"
        } else if self.ok && self.kind.user_global_only() {
            "auth OK, inference untested"
        } else if self.ok {
            "OK"
        } else if self.api_key_present == Some(false) {
            "missing key"
        } else if self.detail.contains("authentication failed") {
            "auth failed"
        } else if self.kind.user_global_only() {
            "setup required"
        } else {
            "failed"
        })
    }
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
        let mut ok = false;
        let mut installed_models = Vec::new();
        let detail = match def.kind {
            ProviderKind::Mock => {
                reachable = true;
                ok = true;
                "mock provider (offline)".into()
            }
            ProviderKind::Ollama => {
                let url = def
                    .base_url
                    .clone()
                    .unwrap_or_else(|| DEFAULT_OLLAMA_URL.into());
                let wanted = def
                    .model
                    .clone()
                    .unwrap_or_else(|| DEFAULT_OLLAMA_MODEL.into());
                let ollama = OllamaProvider::new(alias.clone(), url, wanted.clone());
                match ollama.list_models().await {
                    Ok(models) => {
                        reachable = true;
                        let has_model = models
                            .iter()
                            .any(|m| m == &wanted || m.starts_with(&format!("{wanted}:")));
                        let count = models.len();
                        installed_models = models;
                        if has_model {
                            ok = true;
                            format!("reachable; configured model `{wanted}` is installed")
                        } else {
                            format!(
                                "reachable ({count} models installed), but configured model `{wanted}` is not pulled\nollama pull {wanted}"
                            )
                        }
                    }
                    Err(e) => e,
                }
            }
            ProviderKind::Systemone => {
                if let Some(url) = &def.base_url {
                    match client.head(url).send().await {
                        Ok(resp) => {
                            reachable = true;
                            let status = resp.status().as_u16();
                            ok = resp.status().is_success() || resp.status().is_redirection();
                            format!("endpoint reachable (HEAD -> HTTP {status})")
                        }
                        Err(e) => format!("endpoint check failed: {e}"),
                    }
                } else {
                    "no base_url configured".into()
                }
            }
            ProviderKind::OpenaiCompat => {
                let checked = check_openai_compat(
                    &client,
                    alias,
                    def.base_url.as_deref(),
                    key_name.as_deref(),
                    secrets,
                )
                .await;
                reachable = checked.reachable;
                ok = checked.ok;
                checked.detail
            }
            ProviderKind::Bedrock => {
                let result = match def.validate() {
                    Ok(()) => {
                        crate::bedrock::check_credentials(
                            def.region.as_deref().expect("validated region"),
                            def.profile.as_deref(),
                        )
                        .await
                    }
                    Err(err) => Err(err),
                };
                ok = result.is_ok();
                result.err().unwrap_or_else(|| {
                    let scope = if def.role_arn.is_some() {
                        "source credentials available; role, session tags and model access not tested"
                    } else {
                        "AWS credentials available; model access and billing not tested"
                    };
                    format!("{} · {scope}", def.usage_label())
                })
            }
            ProviderKind::GrokBuild => {
                let result = match def.validate() {
                    Ok(()) => crate::grok_build::check_login().await,
                    Err(err) => Err(err),
                };
                ok = result.is_ok();
                result.err().unwrap_or_else(|| "Grok Build sandbox and sign-in verified; model and subscription quota not tested".into())
            }
            ProviderKind::GrokCli => {
                let command = def
                    .command
                    .clone()
                    .unwrap_or_else(|| crate::grok_cli::DEFAULT_GROK_COMMAND.into());
                let checked = check_grok_cli(&command).await;
                reachable = checked.reachable;
                ok = checked.ok;
                checked.detail
            }
        };

        out.push(DoctorEntry {
            alias: alias.clone(),
            definition: def.clone(),
            kind: def.kind,
            base_url: def.base_url.clone(),
            model: def.model.clone(),
            api_key_secret: key_name,
            api_key_present: key_present,
            reachable,
            ok,
            installed_models,
            detail,
        });
    }

    out
}

struct Probe {
    reachable: bool,
    ok: bool,
    detail: String,
}

async fn check_grok_cli(command: &str) -> Probe {
    let path = match crate::grok_cli::resolve_command(command) {
        Ok(path) => path,
        Err(err) => {
            return Probe {
                reachable: false,
                ok: false,
                detail: err,
            };
        }
    };
    let found = format!("grok CLI found at {}", path.display());
    match crate::grok_cli::probe_auth(&path).await {
        crate::grok_cli::GrokAuth::Authenticated => Probe {
            reachable: true,
            ok: true,
            detail: format!(
                "{found}; authenticated. {}",
                crate::grok_cli::SCHEMA_FALLBACK_NOTE
            ),
        },
        crate::grok_cli::GrokAuth::Unauthenticated => Probe {
            reachable: true,
            ok: false,
            detail: format!("{found}; not authenticated (run `grok login` or set XAI_API_KEY)"),
        },
        crate::grok_cli::GrokAuth::Timeout => Probe {
            reachable: true,
            ok: false,
            detail: format!("{found}; auth check timed out"),
        },
        crate::grok_cli::GrokAuth::Failed(err) => Probe {
            reachable: true,
            ok: false,
            detail: format!("{found}; auth check failed: {err}"),
        },
    }
}

async fn check_openai_compat(
    client: &reqwest::Client,
    alias: &str,
    base_url: Option<&str>,
    key_name: Option<&str>,
    secrets: &dyn SecretProvider,
) -> Probe {
    let Some(base_url) = base_url else {
        return Probe {
            reachable: false,
            ok: false,
            detail: "no base_url configured".into(),
        };
    };
    let secret = match key_name {
        Some(name) => match secrets.resolve(&SecretName::new(name)).await {
            Ok(secret) => Some(secret),
            Err(_) => {
                return Probe {
                    reachable: false,
                    ok: false,
                    detail: format!("api key secret `{name}` is missing"),
                };
            }
        },
        None => None,
    };

    if is_openrouter(alias, base_url) {
        return check_openrouter_key(client, base_url, secret.as_ref()).await;
    }

    let models_url = models_url(base_url);
    match send_bearer(client.get(&models_url), secret.as_ref()).await {
        Ok(resp) => {
            let status = resp.status().as_u16();
            let _ = resp.text().await;
            if status == 401 || status == 403 {
                return Probe {
                    reachable: true,
                    ok: false,
                    detail: format!("authentication failed (HTTP {status})"),
                };
            }
            if status == 404 || status == 405 {
                return fallback_head(client, base_url, secret.as_ref(), status).await;
            }
            if (200..300).contains(&status) {
                let detail = if secret.is_some() {
                    format!("authenticated (GET /models -> HTTP {status})")
                } else {
                    format!("GET /models -> HTTP {status}")
                };
                return Probe {
                    reachable: true,
                    ok: true,
                    detail,
                };
            }
            Probe {
                reachable: true,
                ok: false,
                detail: format!("GET /models -> HTTP {status}"),
            }
        }
        Err(err) => Probe {
            reachable: false,
            ok: false,
            detail: format!("endpoint check failed: {err}"),
        },
    }
}

async fn fallback_head(
    client: &reqwest::Client,
    base_url: &str,
    secret: Option<&Secret>,
    models_status: u16,
) -> Probe {
    match send_bearer(client.head(base_url), secret).await {
        Ok(resp) => {
            let status = resp.status().as_u16();
            let _ = resp.text().await;
            if status == 401 || status == 403 {
                return Probe {
                    reachable: true,
                    ok: false,
                    detail: format!(
                        "GET /models returned HTTP {models_status}; authentication failed (HTTP {status})"
                    ),
                };
            }
            Probe {
                reachable: true,
                ok: true,
                detail: format!(
                    "GET /models returned HTTP {models_status}; HEAD {base_url} -> HTTP {status}"
                ),
            }
        }
        Err(err) => Probe {
            reachable: false,
            ok: false,
            detail: format!(
                "GET /models returned HTTP {models_status}; endpoint check failed: {err}"
            ),
        },
    }
}

async fn send_bearer(
    mut request: reqwest::RequestBuilder,
    secret: Option<&Secret>,
) -> Result<reqwest::Response, reqwest::Error> {
    if let Some(secret) = secret {
        request = request.bearer_auth(secret.expose());
    }
    request.send().await
}

fn is_openrouter(alias: &str, base_url: &str) -> bool {
    alias.eq_ignore_ascii_case("openrouter")
        || base_url.to_ascii_lowercase().contains("openrouter.ai")
}

fn openrouter_auth_url(base_url: &str) -> String {
    let trimmed = base_url.trim_end_matches('/');
    let root = trimmed
        .strip_suffix("/chat/completions")
        .unwrap_or(trimmed)
        .trim_end_matches('/');
    if root.ends_with("/auth/key") {
        root.to_string()
    } else {
        format!("{root}/auth/key")
    }
}

async fn check_openrouter_key(
    client: &reqwest::Client,
    base_url: &str,
    secret: Option<&Secret>,
) -> Probe {
    let url = openrouter_auth_url(base_url);
    match send_bearer(client.get(&url), secret).await {
        Ok(resp) => {
            let status = resp.status().as_u16();
            let _ = resp.text().await;
            if status == 401 || status == 403 {
                return Probe {
                    reachable: true,
                    ok: false,
                    detail: format!(
                        "authentication failed (GET /api/v1/auth/key -> HTTP {status})"
                    ),
                };
            }
            if (200..300).contains(&status) {
                return Probe {
                    reachable: true,
                    ok: true,
                    detail: format!("authenticated (GET /api/v1/auth/key -> HTTP {status})"),
                };
            }
            Probe {
                reachable: true,
                ok: false,
                detail: format!("GET /api/v1/auth/key -> HTTP {status}"),
            }
        }
        Err(err) => Probe {
            reachable: false,
            ok: false,
            detail: format!("endpoint check failed: {err}"),
        },
    }
}

fn models_url(base_url: &str) -> String {
    let trimmed = base_url.trim_end_matches('/');
    let root = trimmed
        .strip_suffix("/chat/completions")
        .unwrap_or(trimmed)
        .trim_end_matches('/');
    if root.ends_with("/models") {
        root.to_string()
    } else {
        format!("{root}/models")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::write_stub;
    use lazyhand_secrets::MapSecretProvider;
    use serde_json::json;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn compat_config(base_url: &str) -> UserConfig {
        compat_alias_config("compat", base_url)
    }

    fn compat_alias_config(alias: &str, base_url: &str) -> UserConfig {
        let mut cfg = UserConfig::default();
        cfg.providers.insert(
            alias.into(),
            crate::config::ProviderDef {
                kind: ProviderKind::OpenaiCompat,
                region: None,
                profile: None,
                role_arn: None,
                session_tags: Default::default(),
                base_url: Some(base_url.into()),
                model: Some("gpt-4o-mini".into()),
                api_key: Some(crate::config::ApiKeyConfig {
                    secret: "OPENAI_KEY".into(),
                }),
                reasoning_effort: None,
                max_context_tokens: None,
                max_output_tokens: None,
                command: None,
            },
        );
        cfg
    }

    fn grok_config(command: &str) -> UserConfig {
        let mut cfg = UserConfig::default();
        cfg.providers.insert(
            "grok".into(),
            crate::config::ProviderDef {
                kind: ProviderKind::GrokCli,
                region: None,
                profile: None,
                role_arn: None,
                session_tags: Default::default(),
                base_url: None,
                model: Some("grok".into()),
                api_key: None,
                reasoning_effort: None,
                max_context_tokens: None,
                max_output_tokens: None,
                command: Some(command.into()),
            },
        );
        cfg
    }

    #[test]
    fn models_url_strips_chat_completions() {
        assert_eq!(
            models_url("https://api.openai.com/v1"),
            "https://api.openai.com/v1/models"
        );
        assert_eq!(
            models_url("https://example.test/v1/chat/completions"),
            "https://example.test/v1/models"
        );
    }

    #[tokio::test]
    async fn openai_compat_doctor_authenticates_and_reports_auth_failures() {
        let secrets = MapSecretProvider::new().with("OPENAI_KEY", "sk-test");

        let ok = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .and(header("authorization", "Bearer sk-test"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "data": [] })))
            .mount(&ok)
            .await;
        let report =
            run_providers_doctor(&compat_config(&format!("{}/v1", ok.uri())), &secrets).await;
        assert!(report[0].ok, "{:?}", report[0].detail);
        assert!(
            report[0].detail.contains("authenticated"),
            "{:?}",
            report[0].detail
        );
        assert!(!report[0].detail.contains("sk-test"));

        let denied = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(401))
            .mount(&denied)
            .await;
        let report =
            run_providers_doctor(&compat_config(&format!("{}/v1", denied.uri())), &secrets).await;
        assert!(report[0].reachable);
        assert!(!report[0].ok);
        assert!(report[0].detail.contains("401"), "{:?}", report[0].detail);

        let missing = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&missing)
            .await;
        Mock::given(method("HEAD"))
            .and(path("/v1"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&missing)
            .await;
        let report =
            run_providers_doctor(&compat_config(&format!("{}/v1", missing.uri())), &secrets).await;
        assert!(report[0].ok, "{:?}", report[0].detail);
        assert!(report[0].detail.contains("404"), "{:?}", report[0].detail);
    }

    #[tokio::test]
    async fn ollama_doctor_prints_the_pull_command_when_the_model_is_missing() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/tags"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "models": [] })))
            .mount(&server)
            .await;
        let mut cfg = UserConfig::default();
        cfg.providers.insert(
            "ollama".into(),
            crate::config::ProviderDef {
                kind: ProviderKind::Ollama,
                region: None,
                profile: None,
                role_arn: None,
                session_tags: Default::default(),
                base_url: Some(server.uri()),
                model: Some("gpt-oss:20b".into()),
                api_key: None,
                reasoning_effort: None,
                max_context_tokens: None,
                max_output_tokens: None,
                command: None,
            },
        );
        let report = run_providers_doctor(&cfg, &MapSecretProvider::new()).await;
        assert!(report[0].reachable);
        assert!(!report[0].ok);
        assert!(
            report[0].detail.contains("ollama pull gpt-oss:20b"),
            "{:?}",
            report[0].detail
        );
    }

    #[tokio::test]
    async fn openrouter_doctor_uses_auth_key_even_when_models_is_public() {
        let secrets = MapSecretProvider::new().with("OPENAI_KEY", "sk-or-test");

        let expired = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/models"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "data": [] })))
            .mount(&expired)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/auth/key"))
            .and(header("authorization", "Bearer sk-or-test"))
            .respond_with(ResponseTemplate::new(401).set_body_json(json!({
                "error": { "message": "API key expired", "code": 401 }
            })))
            .mount(&expired)
            .await;
        let report = run_providers_doctor(
            &compat_alias_config("openrouter", &format!("{}/api/v1", expired.uri())),
            &secrets,
        )
        .await;
        assert!(report[0].reachable);
        assert!(!report[0].ok);
        assert!(report[0].detail.contains("401"), "{:?}", report[0].detail);
        assert!(
            report[0].detail.contains("/api/v1/auth/key"),
            "{:?}",
            report[0].detail
        );
        assert!(!report[0].detail.contains("sk-or-test"));
        let mut definition = report[0].definition.clone();
        assert_eq!(
            report[0].status_for("openrouter", &definition),
            Some("auth failed")
        );
        definition.model = Some("different-model".into());
        assert_eq!(report[0].status_for("openrouter", &definition), None);

        let live = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/auth/key"))
            .and(header("authorization", "Bearer sk-or-test"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({ "data": { "label": "k" } })),
            )
            .mount(&live)
            .await;
        let report = run_providers_doctor(
            &compat_alias_config("openrouter", &format!("{}/api/v1", live.uri())),
            &secrets,
        )
        .await;
        assert!(report[0].ok, "{:?}", report[0].detail);
        assert!(
            report[0].detail.contains("authenticated"),
            "{:?}",
            report[0].detail
        );
    }

    #[tokio::test]
    async fn grok_cli_doctor_reports_binary_and_auth_status() {
        let secrets = MapSecretProvider::new();
        let missing = run_providers_doctor(&grok_config("lazyhand-missing-grok"), &secrets).await;
        assert!(!missing[0].ok);
        assert!(
            missing[0].detail.contains("was not found"),
            "{:?}",
            missing[0].detail
        );

        let ok_dir = tempfile::tempdir().unwrap();
        let ok = write_stub(
            ok_dir.path(),
            "#!/bin/sh\nif [ \"$1\" = whoami ]; then echo 'user@example.test'; exit 0; fi\nexit 1\n",
        );
        let report = run_providers_doctor(&grok_config(&ok.to_string_lossy()), &secrets).await;
        assert!(report[0].ok, "{:?}", report[0].detail);
        assert!(
            report[0].detail.contains("authenticated"),
            "{:?}",
            report[0].detail
        );
        assert!(
            report[0].detail.contains("--json-schema"),
            "{:?}",
            report[0].detail
        );

        let denied_dir = tempfile::tempdir().unwrap();
        let denied = write_stub(
            denied_dir.path(),
            "#!/bin/sh\nif [ \"$1\" = whoami ]; then echo 'You are not authenticated.'; exit 0; fi\necho 'You are not authenticated.'; exit 0\n",
        );
        let report = run_providers_doctor(&grok_config(&denied.to_string_lossy()), &secrets).await;
        assert!(report[0].reachable);
        assert!(!report[0].ok);
        assert!(
            report[0].detail.contains("not authenticated"),
            "{:?}",
            report[0].detail
        );

        let hang_dir = tempfile::tempdir().unwrap();
        let hang = write_stub(hang_dir.path(), "#!/bin/sh\nsleep 30\n");
        let report = run_providers_doctor(&grok_config(&hang.to_string_lossy()), &secrets).await;
        assert!(report[0].reachable);
        assert!(!report[0].ok);
        assert!(
            report[0].detail.contains("timed out"),
            "{:?}",
            report[0].detail
        );
    }
}
