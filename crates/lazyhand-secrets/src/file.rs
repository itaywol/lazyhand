use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

use crate::secret::{Secret, SecretError, SecretName};

pub(crate) struct FileSecretProvider {
    path: PathBuf,
}

impl FileSecretProvider {
    #[cfg(test)]
    pub(crate) fn at(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub(crate) fn from_user_config() -> Self {
        Self {
            path: crate::paths::credentials_path()
                .unwrap_or_else(|| PathBuf::from("credentials.toml")),
        }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

#[derive(Default, Serialize, Deserialize)]
struct CredentialsDocument {
    #[serde(default)]
    secrets: BTreeMap<String, String>,
}

pub(crate) fn read_secret(path: &Path, name: &SecretName) -> Result<Option<Secret>, SecretError> {
    let map = load(path)?;
    Ok(map.get(name.as_str()).cloned())
}

pub(crate) fn upsert(path: &Path, name: &SecretName, secret: &Secret) -> Result<(), SecretError> {
    let mut map = load(path)?;
    map.insert(name.0.clone(), secret.clone());
    write_map(path, &map)
}

#[cfg(test)]
pub(crate) fn remove_key(path: &Path, name: &SecretName) -> Result<(), SecretError> {
    if !path.exists() {
        return Ok(());
    }
    let mut map = load(path)?;
    map.remove(name.as_str());
    if map.is_empty() {
        std::fs::remove_file(path).map_err(|err| io_error(name, err))?;
        return Ok(());
    }
    write_map(path, &map)
}

fn load(path: &Path) -> Result<BTreeMap<String, Secret>, SecretError> {
    if !path.exists() {
        return Ok(BTreeMap::new());
    }
    tighten(path);
    let mut text = std::fs::read_to_string(path).map_err(|err| io_error_path(path, err))?;
    let parsed = toml::from_str::<CredentialsDocument>(&text).map_err(|_| SecretError::Provider {
        provider: "file".into(),
        name: path.display().to_string(),
        message: "credentials file is invalid".into(),
    });
    text.zeroize();
    let mut doc = parsed?;
    let mut out = BTreeMap::new();
    for (key, mut value) in std::mem::take(&mut doc.secrets) {
        let secret = Secret::new(value.as_str());
        value.zeroize();
        out.insert(key, secret);
    }
    Ok(out)
}

fn write_map(path: &Path, map: &BTreeMap<String, Secret>) -> Result<(), SecretError> {
    let mut doc = CredentialsDocument::default();
    for (key, secret) in map {
        doc.secrets.insert(key.clone(), secret.expose().to_string());
    }
    let mut rendered = toml::to_string_pretty(&doc).map_err(|_| SecretError::Provider {
        provider: "file".into(),
        name: path.display().to_string(),
        message: "failed to encode credentials file".into(),
    })?;
    for value in doc.secrets.values_mut() {
        value.zeroize();
    }
    let result = write_private(path, rendered.as_bytes());
    rendered.zeroize();
    result
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<(), SecretError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|err| io_error_path(path, err))?;
    }
    let tmp = path.with_extension("toml.partial");
    {
        let mut options = std::fs::OpenOptions::new();
        options.create(true).write(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp).map_err(|err| io_error_path(path, err))?;
        use std::io::Write;
        file.write_all(bytes)
            .and_then(|()| file.sync_all())
            .map_err(|err| io_error_path(path, err))?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))
            .map_err(|err| io_error_path(path, err))?;
    }
    #[cfg(windows)]
    {
        let _ = std::fs::remove_file(path);
    }
    std::fs::rename(&tmp, path).map_err(|err| io_error_path(path, err))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|err| io_error_path(path, err))?;
    }
    Ok(())
}

fn tighten(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(path) {
            let mode = meta.permissions().mode();
            if mode & 0o077 != 0 {
                let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

#[cfg(test)]
fn io_error(name: &SecretName, err: std::io::Error) -> SecretError {
    SecretError::Provider {
        provider: "file".into(),
        name: name.0.clone(),
        message: err.to_string(),
    }
}

fn io_error_path(path: &Path, err: std::io::Error) -> SecretError {
    SecretError::Provider {
        provider: "file".into(),
        name: path.display().to_string(),
        message: err.to_string(),
    }
}
