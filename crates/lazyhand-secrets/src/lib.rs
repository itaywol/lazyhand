use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use zeroize::Zeroizing;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SecretName(pub String);

impl SecretName {
    pub fn new(name: impl Into<String>) -> Self {
        Self(name.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SecretName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<&str> for SecretName {
    fn from(value: &str) -> Self {
        Self(value.to_string())
    }
}

impl From<String> for SecretName {
    fn from(value: String) -> Self {
        Self(value)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SecretFormat {
    Raw,
    Bearer,
}

/// Opaque handle handed to Lua. Never carries the secret value itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretRef {
    pub name: SecretName,
    pub format: SecretFormat,
}

impl SecretRef {
    pub fn raw(name: impl Into<SecretName>) -> Self {
        Self {
            name: name.into(),
            format: SecretFormat::Raw,
        }
    }

    pub fn bearer(name: impl Into<SecretName>) -> Self {
        Self {
            name: name.into(),
            format: SecretFormat::Bearer,
        }
    }

    pub fn format_secret(&self, secret: &Secret) -> Zeroizing<String> {
        match self.format {
            SecretFormat::Raw => Zeroizing::new(secret.expose().to_string()),
            SecretFormat::Bearer => Zeroizing::new(format!("Bearer {}", secret.expose())),
        }
    }
}

/// Secret value stored in zeroized memory. `Debug` and `Display` always print `[redacted]`.
#[derive(Clone)]
pub struct Secret(Zeroizing<String>);

impl Secret {
    pub fn new(val: impl Into<String>) -> Self {
        Self(Zeroizing::new(val.into()))
    }

    /// Expose the raw secret string right at the point of use (e.g. HTTP header or env var).
    pub fn expose(&self) -> &str {
        self.0.as_str()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

#[derive(Debug, Error)]
pub enum SecretError {
    #[error("secret `{name}` not found in provider `{provider}`")]
    NotFound { name: String, provider: String },

    #[error("secret provider `{provider}` error for `{name}`: {message}")]
    Provider {
        provider: String,
        name: String,
        message: String,
    },
}

#[async_trait]
pub trait SecretProvider: Send + Sync {
    fn id(&self) -> &str;
    async fn resolve(&self, name: &SecretName) -> Result<Secret, SecretError>;

    /// Check whether a secret is present without returning its value (for `providers doctor`).
    async fn is_present(&self, name: &SecretName) -> bool {
        self.resolve(name).await.is_ok()
    }
}

/// Resolves secrets from process environment variables.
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

/// In-memory secret map, useful for tests and explicit runtime injection.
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

#[derive(Debug, Clone)]
struct RedactEntry {
    needle: Zeroizing<String>,
    replacement: &'static str,
}

/// Thread-safe redactor that scrubs registered secret values (`[redacted]`)
/// and sensitive field values (`[sensitive]`) from logs, traces, error messages,
/// and captured subprocess/HTTP output.
#[derive(Clone, Default)]
pub struct Redactor {
    entries: Arc<RwLock<Vec<RedactEntry>>>,
}

impl fmt::Debug for Redactor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self.entries.read().map(|g| g.len()).unwrap_or(0);
        f.debug_struct("Redactor")
            .field("registered_values", &count)
            .finish()
    }
}

impl Redactor {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_secret(&self, secret: &Secret) {
        self.register_raw(secret.expose(), "[redacted]");
    }

    pub fn register_sensitive(&self, value: &str) {
        self.register_raw(value, "[sensitive]");
    }

    fn register_raw(&self, needle: &str, replacement: &'static str) {
        if needle.is_empty() {
            return;
        }
        let mut guard = self.entries.write().expect("redactor lock poisoned");
        if guard.iter().any(|e| e.needle.as_str() == needle) {
            return;
        }
        guard.push(RedactEntry {
            needle: Zeroizing::new(needle.to_string()),
            replacement,
        });
        // Sort longest first so longer secrets are scrubbed before shorter substrings.
        guard.sort_by(|a, b| b.needle.len().cmp(&a.needle.len()));
    }

    pub fn redact(&self, input: &str) -> String {
        let guard = self.entries.read().expect("redactor lock poisoned");
        if guard.is_empty() || input.is_empty() {
            return input.to_string();
        }
        let mut out = input.to_string();
        for entry in guard.iter() {
            if out.contains(entry.needle.as_str()) {
                out = out.replace(entry.needle.as_str(), entry.replacement);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_never_prints_value() {
        let s = Secret::new("sk-super-secret-12345");
        assert_eq!(format!("{s}"), "[redacted]");
        assert_eq!(format!("{s:?}"), "[redacted]");
        assert_eq!(s.expose(), "sk-super-secret-12345");
    }

    #[test]
    fn redactor_scrubs_secrets_and_sensitive_values() {
        let r = Redactor::new();
        r.register_secret(&Secret::new("sk-live-99999"));
        r.register_sensitive("customer-ssn-123-45");

        let scrubbed = r.redact("header=Bearer sk-live-99999 body=customer-ssn-123-45 ok");
        assert_eq!(scrubbed, "header=Bearer [redacted] body=[sensitive] ok");
        assert!(!scrubbed.contains("sk-live-99999"));
        assert!(!scrubbed.contains("customer-ssn-123-45"));
    }

    #[tokio::test]
    async fn map_provider_resolves_and_errors() {
        let p = MapSecretProvider::new().with("API_KEY", "val-123");
        let s = p.resolve(&SecretName::from("API_KEY")).await.unwrap();
        assert_eq!(s.expose(), "val-123");
        assert!(p.resolve(&SecretName::from("MISSING")).await.is_err());
    }
}
