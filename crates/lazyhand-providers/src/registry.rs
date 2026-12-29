use std::path::Path;
use std::sync::Arc;

use indexmap::IndexMap;
use lazyhand_secrets::{SecretName, SecretProvider};

use crate::config::{DEFAULT_OLLAMA_MODEL, DEFAULT_OLLAMA_URL, ProviderKind, UserConfig};
use crate::grok_build::GrokBuildProvider;
use crate::grok_cli::{DEFAULT_GROK_COMMAND, GrokCliProvider};
use crate::mock::{MockProvider, RecordingProvider};
use crate::ollama::OllamaProvider;
use crate::openai_compat::OpenAiCompatProvider;
use crate::systemone::SystemOneProvider;
use crate::types::{DecisionProvider, ProviderError, TokenLimits};

#[derive(Clone, Default)]
pub struct ProviderRegistry {
    providers: IndexMap<String, Arc<dyn DecisionProvider>>,
    invalid: IndexMap<String, String>,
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
        let alias = alias.into();
        self.invalid.shift_remove(&alias);
        self.providers.insert(alias, provider);
    }

    pub fn from_user_config(cfg: &UserConfig, secrets: Arc<dyn SecretProvider>) -> Self {
        let mut reg = Self::new();

        for (alias, def) in &cfg.providers {
            if let Err(error) = def.validate() {
                reg.invalid.insert(alias.clone(), error);
                continue;
            }
            let key_name = def.api_key.as_ref().map(|k| SecretName::new(&k.secret));
            let limits = TokenLimits {
                max_context_tokens: def.max_context_tokens,
                max_output_tokens: def.max_output_tokens,
            };
            let provider: Arc<dyn DecisionProvider> = match def.kind {
                ProviderKind::Mock => Arc::new(MockProvider::new(alias.clone())),
                ProviderKind::Systemone => Arc::new(
                    SystemOneProvider::new(
                        alias.clone(),
                        def.base_url.clone().unwrap_or_else(|| {
                            "https://opencode.ai/inference/systemone/v1/systemone".into()
                        }),
                        def.model.clone().unwrap_or_else(|| "jev-1.14".into()),
                        key_name,
                        Arc::clone(&secrets),
                    )
                    .with_token_limits(limits),
                ),
                ProviderKind::Ollama => Arc::new(
                    OllamaProvider::new(
                        alias.clone(),
                        def.base_url
                            .clone()
                            .unwrap_or_else(|| DEFAULT_OLLAMA_URL.into()),
                        def.model
                            .clone()
                            .unwrap_or_else(|| DEFAULT_OLLAMA_MODEL.into()),
                    )
                    .with_token_limits(limits),
                ),
                ProviderKind::Bedrock => {
                    let region = def.region.as_deref().expect("validated Bedrock region");
                    Arc::new(
                        OpenAiCompatProvider::new(
                            alias.clone(),
                            crate::bedrock::base_url(region),
                            def.model.clone().expect("validated Bedrock model"),
                            None,
                            Arc::clone(&secrets),
                        )
                        .with_bedrock(
                            crate::bedrock::BedrockAuth::new(
                                region.to_owned(),
                                def.profile.clone(),
                            )
                            .with_role(def),
                        )
                        .with_reasoning_effort(def.reasoning_effort.clone())
                        .with_token_limits(limits),
                    )
                }
                ProviderKind::GrokBuild => Arc::new(GrokBuildProvider::new(
                    alias.clone(),
                    def.model.clone().expect("validated Grok Build model"),
                    def.reasoning_effort.clone(),
                    limits,
                )),
                ProviderKind::OpenaiCompat => Arc::new(
                    OpenAiCompatProvider::new(
                        alias.clone(),
                        def.base_url
                            .clone()
                            .unwrap_or_else(|| "https://api.openai.com/v1".into()),
                        def.model.clone().unwrap_or_else(|| "gpt-4o-mini".into()),
                        key_name,
                        Arc::clone(&secrets),
                    )
                    .with_reasoning_effort(def.reasoning_effort.clone())
                    .with_token_limits(limits),
                ),
                ProviderKind::GrokCli => Arc::new(
                    GrokCliProvider::new(
                        alias.clone(),
                        def.command
                            .clone()
                            .unwrap_or_else(|| DEFAULT_GROK_COMMAND.into()),
                        def.model.clone().unwrap_or_else(|| "grok".into()),
                    )
                    .with_token_limits(limits),
                ),
            };
            reg.register(alias.clone(), provider);
        }

        reg
    }

    pub fn wrap_with_recorder(&mut self, dir: &Path) {
        for provider in self.providers.values_mut() {
            *provider = Arc::new(RecordingProvider::new(Arc::clone(provider), dir));
        }
    }

    pub fn override_with_fixtures(&mut self, dir: &Path, aliases: &[String]) {
        let mock = Arc::new(MockProvider::from_fixture_dir("fixtures", dir));
        for provider in self.providers.values_mut() {
            *provider = Arc::clone(&mock) as Arc<dyn DecisionProvider>;
        }
        for alias in aliases {
            self.providers.insert(
                alias.clone(),
                Arc::clone(&mock) as Arc<dyn DecisionProvider>,
            );
        }
        self.providers
            .insert("fixtures".into(), mock as Arc<dyn DecisionProvider>);
    }

    pub fn get(&self, alias: &str) -> Result<Arc<dyn DecisionProvider>, ProviderError> {
        if let Some(message) = self.invalid.get(alias) {
            return Err(ProviderError::Unsupported {
                provider: alias.to_owned(),
                message: message.clone(),
            });
        }
        self.providers
            .get(alias)
            .cloned()
            .ok_or_else(|| ProviderError::UnknownProvider(alias.to_string()))
    }
}

pub fn extract_host_from_url(raw_url: &str) -> Option<String> {
    url::Url::parse(raw_url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_string()))
}
