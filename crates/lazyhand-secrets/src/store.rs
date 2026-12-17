use std::path::PathBuf;

use crate::file;
use crate::keychain::KeychainSecretProvider;
use crate::paths;
use crate::secret::{Secret, SecretError, SecretName};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoredAt {
    Keychain,
    File(PathBuf),
}

impl StoredAt {
    pub fn backend_name(&self) -> &'static str {
        match self {
            StoredAt::Keychain => "keychain",
            StoredAt::File(_) => "file",
        }
    }
}

/// Write a secret to the OS keychain, or to the owner-only credentials file when that store is down.
pub fn store_secret(name: &SecretName, secret: &Secret) -> Result<StoredAt, SecretError> {
    if secret.is_empty() {
        return Err(SecretError::Provider {
            provider: "store".into(),
            name: name.0.clone(),
            message: "refusing to store an empty secret".into(),
        });
    }
    if KeychainSecretProvider::write(name, secret).is_ok() {
        return Ok(StoredAt::Keychain);
    }
    let path = paths::credentials_path().ok_or_else(|| SecretError::Provider {
        provider: "file".into(),
        name: name.0.clone(),
        message: "no user config directory is available".into(),
    })?;
    file::upsert(&path, name, secret)?;
    Ok(StoredAt::File(path))
}

pub fn delete_secret(name: &SecretName) -> Result<(), SecretError> {
    KeychainSecretProvider::delete(name)?;
    if let Some(path) = paths::credentials_path() {
        file::remove_key(&path, name)?;
    }
    Ok(())
}
