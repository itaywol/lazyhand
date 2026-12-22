use std::collections::{HashMap, HashSet};

use async_trait::async_trait;

use crate::file::{self, FileSecretProvider};
use crate::keychain::KeychainSecretProvider;
use crate::onepassword::OnePasswordProviderConfig;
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

/// Backend order and 1Password settings used to build a [`ChainSecretProvider`].
pub struct SecretChainPlan {
    pub order: Vec<String>,
    pub onepassword: OnePasswordProviderConfig,
}

/// Resolves the first provider that has the secret.
///
/// The default chain is environment, then the OS keychain, then the credentials file.
/// A configured plan can insert `1password` (see [`SecretChainPlan`]).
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

    /// Builds the chain described by `plan`.
    ///
    /// Unknown backend names are skipped. `1password` is skipped when that feature is
    /// not compiled. An empty result falls back to [`ChainSecretProvider::new`].
    pub fn from_plan(plan: SecretChainPlan) -> Self {
        let mut layers: Vec<Box<dyn SecretProvider>> = Vec::new();
        let mut seen = HashSet::new();
        for id in plan.order {
            if !seen.insert(id.clone()) {
                continue;
            }
            match id.as_str() {
                "env" => layers.push(Box::new(EnvSecretProvider)),
                "keychain" => layers.push(Box::new(KeychainSecretProvider)),
                "file" => layers.push(Box::new(FileSecretProvider::from_user_config())),
                "1password" => push_onepassword(&mut layers, &plan.onepassword),
                _ => {}
            }
        }
        if layers.is_empty() {
            return Self::new();
        }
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
        let mut fallback: Option<SecretError> = None;
        for layer in &self.layers {
            match layer.resolve(name).await {
                Ok(secret) => return Ok(secret),
                Err(err @ (SecretError::NotFound { .. } | SecretError::Unavailable { .. })) => {
                    fallback = Some(keep_unavailable(fallback, err));
                }
                Err(err) => return Err(err),
            }
        }
        Err(fallback.unwrap_or_else(|| SecretError::NotFound {
            name: name.0.clone(),
            provider: self.id().to_string(),
        }))
    }
}

fn keep_unavailable(current: Option<SecretError>, next: SecretError) -> SecretError {
    match current {
        Some(prev @ SecretError::Unavailable { .. })
            if matches!(next, SecretError::NotFound { .. }) =>
        {
            prev
        }
        _ => next,
    }
}

#[cfg(feature = "onepassword")]
fn push_onepassword(layers: &mut Vec<Box<dyn SecretProvider>>, cfg: &OnePasswordProviderConfig) {
    layers.push(Box::new(
        crate::onepassword::OnePasswordSecretProvider::new(cfg.clone()),
    ));
}

#[cfg(not(feature = "onepassword"))]
fn push_onepassword(layers: &mut Vec<Box<dyn SecretProvider>>, cfg: &OnePasswordProviderConfig) {
    let _ = cfg;
    layers.push(Box::new(MissingOnePassword));
}

#[cfg(not(feature = "onepassword"))]
struct MissingOnePassword;

#[cfg(not(feature = "onepassword"))]
#[async_trait]
impl SecretProvider for MissingOnePassword {
    fn id(&self) -> &str {
        "1password"
    }

    async fn resolve(&self, name: &SecretName) -> Result<Secret, SecretError> {
        Err(SecretError::Unavailable {
            provider: self.id().to_string(),
            name: name.0.clone(),
            message: "1Password support is not compiled into this build".to_string(),
        })
    }

    async fn is_present(&self, _name: &SecretName) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct UnavailableProvider;

    #[async_trait]
    impl SecretProvider for UnavailableProvider {
        fn id(&self) -> &str {
            "1password"
        }

        async fn resolve(&self, name: &SecretName) -> Result<Secret, SecretError> {
            Err(SecretError::Unavailable {
                provider: self.id().to_string(),
                name: name.0.clone(),
                message: "op CLI timed out".to_string(),
            })
        }
    }

    #[tokio::test]
    async fn unavailable_backend_falls_through() {
        let chain = ChainSecretProvider::from_layers(vec![
            Box::new(UnavailableProvider),
            Box::new(MapSecretProvider::new().with("OPENAI_API_KEY", "from-map")),
        ]);
        let name = SecretName::new("OPENAI_API_KEY");
        assert_eq!(chain.resolve(&name).await.unwrap().expose(), "from-map");

        let missing = chain
            .resolve(&SecretName::new("MISSING"))
            .await
            .unwrap_err();
        let shown = missing.to_string();
        assert!(shown.contains("timed out"), "{shown}");
        assert!(!shown.contains("from-map"));
    }

    #[cfg(not(feature = "onepassword"))]
    #[tokio::test]
    async fn onepassword_layer_compiles_out() {
        let plan = SecretChainPlan {
            order: vec!["1password".into(), "env".into()],
            onepassword: OnePasswordProviderConfig::default(),
        };
        let chain = ChainSecretProvider::from_plan(plan);
        let name = SecretName::new("LAZYHAND_OP_COMPILE_OUT");
        // SAFETY: this test owns the variable name and removes it before returning.
        unsafe { std::env::set_var(name.as_str(), "from-env") };
        let resolved = chain.resolve(&name).await.unwrap();
        assert_eq!(resolved.expose(), "from-env");
        assert_eq!(chain.locate(&name).await.as_deref(), Some("env"));
        unsafe { std::env::remove_var(name.as_str()) };

        let missing = chain
            .resolve(&SecretName::new("LAZYHAND_OP_COMPILE_OUT_MISSING"))
            .await
            .unwrap_err();
        let shown = missing.to_string();
        assert!(
            shown.contains("1Password support is not compiled into this build"),
            "{shown}"
        );
        assert!(!shown.contains("op://"), "{shown}");
    }
}
