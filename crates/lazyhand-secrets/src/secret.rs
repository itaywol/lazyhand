use std::fmt;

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

/// Opaque secret reference handed to Lua without exposing the underlying value.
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

/// Zeroized secret value whose `Debug` and `Display` always emit `[redacted]`.
#[derive(Clone)]
pub struct Secret(Zeroizing<String>);

impl Secret {
    pub fn new(val: impl Into<String>) -> Self {
        Self(Zeroizing::new(val.into()))
    }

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

    /// The backend cannot be used for this lookup. Callers that chain providers skip it.
    #[error("secret provider `{provider}` is unavailable for `{name}`: {message}")]
    Unavailable {
        provider: String,
        name: String,
        message: String,
    },
}
