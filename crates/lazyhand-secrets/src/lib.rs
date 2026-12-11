mod provider;
mod redactor;
mod secret;

pub use provider::{EnvSecretProvider, MapSecretProvider, SecretProvider};
pub use redactor::Redactor;
pub use secret::{Secret, SecretError, SecretFormat, SecretName, SecretRef};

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
}
