use std::sync::OnceLock;
use std::time::Duration;

use zeroize::Zeroize;

use crate::secret::{Secret, SecretError, SecretName};

const SERVICE: &str = "lazyhand";
const TIMEOUT: Duration = Duration::from_secs(2);

static AVAILABLE: OnceLock<bool> = OnceLock::new();

pub(crate) struct KeychainSecretProvider;

impl KeychainSecretProvider {
    pub(crate) fn available() -> bool {
        if keychain_disabled() {
            return false;
        }
        *AVAILABLE.get_or_init(|| {
            with_timeout(|| keyring::Entry::store_status().is_ok()).unwrap_or(false)
        })
    }

    pub(crate) fn read(name: &SecretName) -> Result<Option<Secret>, SecretError> {
        if !Self::available() {
            return Ok(None);
        }
        let owned = name.0.clone();
        match with_timeout(move || read_password(&owned)) {
            Some(result) => result,
            None => {
                let _ = AVAILABLE.set(false);
                Ok(None)
            }
        }
    }

    pub(crate) fn write(name: &SecretName, secret: &Secret) -> Result<(), SecretError> {
        if !Self::available() {
            return Err(unavailable(name));
        }
        let owned = name.0.clone();
        let value = secret.expose().to_string();
        let written = with_timeout(move || {
            let mut value = value;
            let result = write_password(&owned, &value);
            value.zeroize();
            result
        });
        match written {
            Some(result) => result,
            None => Err(unavailable(name)),
        }
    }

    pub(crate) fn delete(name: &SecretName) -> Result<(), SecretError> {
        if !Self::available() {
            return Ok(());
        }
        let owned = name.0.clone();
        match with_timeout(move || delete_password(&owned)) {
            Some(result) => result,
            None => Ok(()),
        }
    }
}

fn keychain_disabled() -> bool {
    std::env::var("LAZYHAND_DISABLE_KEYCHAIN").is_ok_and(|value| {
        matches!(
            value.trim(),
            "1" | "true" | "TRUE" | "yes" | "YES" | "on" | "ON"
        )
    })
}

fn unavailable(name: &SecretName) -> SecretError {
    SecretError::Provider {
        provider: "keychain".into(),
        name: name.0.clone(),
        message: "OS keychain is unavailable".into(),
    }
}

fn read_password(name: &str) -> Result<Option<Secret>, SecretError> {
    let entry = keyring::Entry::new(SERVICE, name).map_err(|err| keyring_error(name, &err))?;
    match entry.get_password() {
        Ok(mut password) => {
            let secret = Secret::new(password.as_str());
            password.zeroize();
            Ok(Some(secret))
        }
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(err) => Err(keyring_error(name, &err)),
    }
}

fn write_password(name: &str, secret: &str) -> Result<(), SecretError> {
    let entry = keyring::Entry::new(SERVICE, name).map_err(|err| keyring_error(name, &err))?;
    entry
        .set_password(secret)
        .map_err(|err| keyring_error(name, &err))
}

fn delete_password(name: &str) -> Result<(), SecretError> {
    let entry = keyring::Entry::new(SERVICE, name).map_err(|err| keyring_error(name, &err))?;
    match entry.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(err) => Err(keyring_error(name, &err)),
    }
}

fn keyring_error(name: &str, err: &keyring::Error) -> SecretError {
    let message = match err {
        keyring::Error::NoEntry => "no matching credential".to_string(),
        keyring::Error::NoStorageAccess(_) => "credential store is locked or unavailable".into(),
        keyring::Error::NoDefaultStore => "no credential store is available".into(),
        keyring::Error::PlatformFailure(_) => "credential store failed".into(),
        keyring::Error::BadEncoding(_) => "stored credential was not valid text".into(),
        keyring::Error::BadDataFormat(_, _) => "stored credential was malformed".into(),
        other => {
            let text = other.to_string();
            if text.len() > 180 {
                "credential store error".into()
            } else {
                text
            }
        }
    };
    SecretError::Provider {
        provider: "keychain".into(),
        name: name.to_string(),
        message,
    }
}

fn with_timeout<T: Send + 'static>(op: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    if std::thread::Builder::new()
        .name("lazyhand-keychain".into())
        .spawn(move || {
            let _ = tx.send(op());
        })
        .is_err()
    {
        return None;
    }
    rx.recv_timeout(TIMEOUT).ok()
}
