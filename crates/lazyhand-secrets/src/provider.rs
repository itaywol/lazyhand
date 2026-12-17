use std::collections::HashMap;

use async_trait::async_trait;

use crate::file::{self, FileSecretProvider};
use crate::keychain::KeychainSecretProvider;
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

#[async_trait]
impl SecretProvider for KeychainSecretProvider {
    fn id(&self) -> &str {
        "keychain"
    }

    async fn resolve(&self, name: &SecretName) -> Result<Secret, SecretError> {
        let owned = name.clone();
        let found = tokio::task::spawn_blocking(move || KeychainSecretProvider::read(&owned))
            .await
            .ok()
            .and_then(|result| result.ok())
            .flatten();
        found.ok_or_else(|| SecretError::NotFound {
            name: name.0.clone(),
            provider: self.id().to_string(),
        })
    }
}

#[async_trait]
impl SecretProvider for FileSecretProvider {
    fn id(&self) -> &str {
        "file"
    }

    async fn resolve(&self, name: &SecretName) -> Result<Secret, SecretError> {
        match file::read_secret(self.path(), name)? {
            Some(secret) => Ok(secret),
            None => Err(SecretError::NotFound {
                name: name.0.clone(),
                provider: self.id().to_string(),
            }),
        }
    }
}

/// Resolves the first provider that has the secret.
///
/// The process-wide chain is environment, then the OS keychain, then the credentials file.
pub struct ChainSecretProvider {
    layers: Vec<Box<dyn SecretProvider>>,
}

impl ChainSecretProvider {
    pub fn new() -> Self {
        Self::from_layers(vec![
            Box::new(EnvSecretProvider),
            Box::new(KeychainSecretProvider),
            Box::new(FileSecretProvider::from_user_config()),
        ])
    }

    pub fn from_layers(layers: Vec<Box<dyn SecretProvider>>) -> Self {
        Self { layers }
    }

    /// Backend id of the first layer that currently holds `name` (`env`, `keychain`, or `file`).
    pub async fn locate(&self, name: &SecretName) -> Option<String> {
        for layer in &self.layers {
            if layer.is_present(name).await {
                return Some(layer.id().to_string());
            }
        }
        None
    }
}

impl Default for ChainSecretProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl SecretProvider for ChainSecretProvider {
    fn id(&self) -> &str {
        "chain"
    }

    async fn resolve(&self, name: &SecretName) -> Result<Secret, SecretError> {
        let mut missing = SecretError::NotFound {
            name: name.0.clone(),
            provider: self.id().to_string(),
        };
        for layer in &self.layers {
            match layer.resolve(name).await {
                Ok(secret) => return Ok(secret),
                Err(err @ SecretError::NotFound { .. }) => missing = err,
                Err(err) => return Err(err),
            }
        }
        Err(missing)
    }
}
