mod provider;
mod redactor;
mod secret;

pub use provider::{EnvSecretProvider, MapSecretProvider, SecretProvider};
pub use redactor::Redactor;
pub use secret::{Secret, SecretError, SecretFormat, SecretName, SecretRef};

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
