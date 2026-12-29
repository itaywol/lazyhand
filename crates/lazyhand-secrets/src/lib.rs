mod file;
mod keychain;
mod onepassword;
mod paths;
mod provider;
mod redactor;
mod secret;
mod store;

#[cfg(feature = "onepassword")]
pub use onepassword::OnePasswordSecretProvider;
pub use onepassword::{
    DEFAULT_OP_BIN, DEFAULT_OP_CACHE_TTL, DEFAULT_OP_FIELD, DEFAULT_OP_TIMEOUT,
    OnePasswordDiagnostic, OnePasswordProviderConfig, diagnose_onepassword,
};
pub use paths::{
    CONFIG_DIR_ENV, STATE_DIR_ENV, credentials_path, state_dir, user_config_dir, user_config_path,
};
pub use provider::{
    ChainSecretProvider, EnvSecretProvider, MapSecretProvider, SecretChainPlan, SecretProvider,
};
pub use redactor::Redactor;
pub use secret::{Secret, SecretError, SecretFormat, SecretName, SecretRef};
pub use store::{StoredAt, store_secret};

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn secrets_redaction_and_providers() {
        let s = Secret::new("sk-live-99999");
        assert_eq!(format!("{s}"), "[redacted]");
        assert_eq!(format!("{s:?}"), "[redacted]");
        assert_eq!(s.expose(), "sk-live-99999");
        assert_eq!(
            SecretRef::bearer("API_KEY").format_secret(&s).as_str(),
            "Bearer sk-live-99999"
        );
        assert_eq!(
            SecretRef::raw("API_KEY").format_secret(&s).as_str(),
            "sk-live-99999"
        );

        let r = Redactor::new();
        r.register_secret(&s);
        r.register_sensitive("customer-ssn-123-45");
        let scrubbed = r.redact("header=Bearer sk-live-99999 body=customer-ssn-123-45 ok");
        assert_eq!(scrubbed, "header=Bearer [redacted] body=[sensitive] ok");

        let p = MapSecretProvider::new().with("API_KEY", "val-123");
        assert!(p.is_present(&SecretName::from("API_KEY")).await);
        assert_eq!(
            p.resolve(&SecretName::from("API_KEY"))
                .await
                .unwrap()
                .expose(),
            "val-123"
        );
        assert!(p.resolve(&SecretName::from("MISSING")).await.is_err());
        assert!(
            EnvSecretProvider
                .resolve(&SecretName::from("LAZYHAND_DEFINITELY_UNSET_SECRET_XYZ"))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn env_wins_over_credentials_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("credentials.toml");
        let name = SecretName::new("LAZYHAND_TEST_CHAIN_ENV_WINS");
        let file_secret = Secret::new("from-file");
        crate::file::upsert(&path, &name, &file_secret).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "credentials file mode {mode:#o}");
        }
        let on_disk = std::fs::read_to_string(&path).unwrap();
        assert!(on_disk.contains("from-file"));
        assert!(!format!("{file_secret:?}").contains("from-file"));

        let chain = ChainSecretProvider::from_layers(vec![
            Box::new(EnvSecretProvider),
            Box::new(crate::file::FileSecretProvider::at(&path)),
        ]);
        assert_eq!(chain.locate(&name).await.as_deref(), Some("file"));
        assert_eq!(chain.resolve(&name).await.unwrap().expose(), "from-file");

        // SAFETY: this test owns the variable name and removes it before returning.
        unsafe { std::env::set_var(name.as_str(), "from-env") };
        assert_eq!(chain.locate(&name).await.as_deref(), Some("env"));
        let resolved = chain.resolve(&name).await.unwrap();
        assert_eq!(resolved.expose(), "from-env");
        assert_eq!(format!("{resolved}"), "[redacted]");
        unsafe { std::env::remove_var(name.as_str()) };

        crate::file::remove_key(&path, &name).unwrap();
        assert!(!path.exists());
        assert!(chain.resolve(&name).await.is_err());
    }
}
