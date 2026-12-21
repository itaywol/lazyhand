use std::path::Path;

use anyhow::{Result, bail};
use lazyhand_format::{Workspace, load_daemon_file};
use lazyhand_secrets::{Secret, SecretError, SecretName, SecretProvider, user_config_path};

pub(crate) const DEFAULT_TOKEN_SECRET: &str = "LAZYHAND_DAEMON_TOKEN";

/// Resolve the daemon bearer token without printing it.
///
/// `--token` is a secret name. Otherwise the client tries
/// `[daemon.auth.bearer].token_secret` from the discovered `lazyhand.toml`,
/// then `LAZYHAND_DAEMON_TOKEN`. Each name is resolved through `secrets`
/// (environment, keychain, then the credentials file). `Ok(None)` means no
/// token is configured, which is valid for a loopback daemon with no auth.
pub(crate) async fn resolve_daemon_token(
    secrets: &dyn SecretProvider,
    explicit: Option<&str>,
    config: Option<&Path>,
) -> Result<Option<Secret>> {
    if let Some(name) = explicit.map(str::trim).filter(|name| !name.is_empty()) {
        return Ok(Some(resolve_named(secrets, name).await?));
    }
    let mut names = Vec::new();
    if let Some(name) = configured_token_secret(config) {
        names.push(name);
    }
    if !names.iter().any(|name| name == DEFAULT_TOKEN_SECRET) {
        names.push(DEFAULT_TOKEN_SECRET.to_string());
    }
    for name in names {
        match secrets.resolve(&SecretName::new(&name)).await {
            Ok(secret) => return Ok(Some(secret)),
            Err(SecretError::NotFound { .. }) => {}
            Err(err) => return Err(anyhow::anyhow!(err)),
        }
    }
    Ok(None)
}

async fn resolve_named(secrets: &dyn SecretProvider, name: &str) -> Result<Secret> {
    match secrets.resolve(&SecretName::new(name)).await {
        Ok(secret) => Ok(secret),
        Err(SecretError::NotFound { .. }) if echoable_secret_name(name) => {
            bail!("secret `{name}` was not found")
        }
        Err(_) => bail!(
            "configured daemon token secret was not found (pass a secret name like LAZYHAND_DAEMON_TOKEN, not the raw token)"
        ),
    }
}

fn echoable_secret_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && name.len() <= 64
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn configured_token_secret(config: Option<&Path>) -> Option<String> {
    let path = if let Some(path) = config {
        if !path.is_file() {
            return None;
        }
        path.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        if let Some(workspace) = Workspace::discover(&cwd) {
            workspace.toml_path()
        } else {
            user_config_path().filter(|path| path.is_file())?
        }
    } else {
        return None;
    };
    let loaded = load_daemon_file(&path).ok()?;
    let name = loaded.config.auth.bearer?.token_secret;
    let name = name.trim();
    if name.is_empty() {
        None
    } else {
        Some(name.to_string())
    }
}
