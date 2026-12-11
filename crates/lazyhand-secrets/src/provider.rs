use std::collections::HashMap;

use async_trait::async_trait;

use crate::secret::{Secret, SecretError, SecretName};

#[async_trait]
pub trait SecretProvider: Send + Sync {
    fn id(&self) -> &str;
    async fn resolve(&self, name: &SecretName) -> Result<Secret, SecretError>;

    async fn is_present(&self, name: &SecretName) -> bool {
        self.resolve(name).await.is_ok()
    }
}

#[derive(Debug, Default)]
pub struct EnvSecretProvider;

#[async_trait]
impl SecretProvider for EnvSecretProvider {
    fn id(&self) -> &str {
        "env"
    }

    async fn resolve(&self, name: &SecretName) -> Result<Secret, SecretError> {
        std::env::var(name.as_str())
            .map(Secret::new)
            .map_err(|_| SecretError::NotFound {
                name: name.0.clone(),
                provider: self.id().to_string(),
            })
    }
}

#[derive(Debug, Default)]
pub struct MapSecretProvider {
    secrets: HashMap<String, Secret>,
}

impl MapSecretProvider {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, name: impl Into<String>, value: impl Into<String>) -> &mut Self {
        self.secrets.insert(name.into(), Secret::new(value));
        self
    }

    pub fn with(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.insert(name, value);
        self
    }
}

#[async_trait]
impl SecretProvider for MapSecretProvider {
    fn id(&self) -> &str {
        "map"
    }

    async fn resolve(&self, name: &SecretName) -> Result<Secret, SecretError> {
        self.secrets
            .get(name.as_str())
            .cloned()
            .ok_or_else(|| SecretError::NotFound {
                name: name.0.clone(),
                provider: self.id().to_string(),
            })
    }
}
