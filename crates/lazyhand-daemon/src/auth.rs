use std::collections::BTreeSet;
use std::fmt;

use axum::http::HeaderMap;
use lazyhand_secrets::Secret;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// Permission checked by route middleware.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scope {
    WorkflowsRead,
    RunsRead,
    RunsWrite,
    ApprovalsRespond,
    RegistryAdmin,
}

impl Scope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::WorkflowsRead => "workflows:read",
            Self::RunsRead => "runs:read",
            Self::RunsWrite => "runs:write",
            Self::ApprovalsRespond => "approvals:respond",
            Self::RegistryAdmin => "registry:admin",
        }
    }

    pub fn all() -> BTreeSet<Self> {
        [
            Self::WorkflowsRead,
            Self::RunsRead,
            Self::RunsWrite,
            Self::ApprovalsRespond,
            Self::RegistryAdmin,
        ]
        .into_iter()
        .collect()
    }
}

impl fmt::Display for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone)]
pub struct AuthPrincipal {
    pub id: String,
    pub method: String,
    pub scopes: BTreeSet<Scope>,
}

impl AuthPrincipal {
    pub fn full(id: impl Into<String>, method: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            method: method.into(),
            scopes: Scope::all(),
        }
    }

    /// Loopback daemon with no configured auth methods.
    pub fn local() -> Self {
        Self::full("local", "none")
    }
}

#[derive(Debug)]
pub enum AuthOutcome {
    Authenticated(AuthPrincipal),
    /// This method does not apply to the request. Try the next one.
    NotApplicable,
    /// A credential for this method was present and rejected.
    Rejected(String),
}

/// Pluggable request authenticator. Route handlers do not change when a new
/// method is added; middleware walks `[daemon.auth].methods` and checks scopes.
pub trait DaemonAuthenticator: Send + Sync {
    fn method(&self) -> &str;
    fn authenticate(&self, headers: &HeaderMap) -> AuthOutcome;
}

pub struct BearerTokenAuthenticator {
    token: Secret,
}

impl BearerTokenAuthenticator {
    pub fn new(token: Secret) -> Self {
        Self { token }
    }
}

impl fmt::Debug for BearerTokenAuthenticator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BearerTokenAuthenticator")
            .finish_non_exhaustive()
    }
}

impl DaemonAuthenticator for BearerTokenAuthenticator {
    fn method(&self) -> &str {
        "bearer"
    }

    fn authenticate(&self, headers: &HeaderMap) -> AuthOutcome {
        match bearer_token(headers) {
            None => AuthOutcome::NotApplicable,
            Some(presented) if tokens_match(presented, self.token.expose()) => {
                AuthOutcome::Authenticated(AuthPrincipal::full("bearer", "bearer"))
            }
            Some(_) => AuthOutcome::Rejected("invalid bearer token".into()),
        }
    }
}

/// Test authenticator that reads one header value.
#[cfg(test)]
pub struct HeaderTokenAuthenticator {
    method_name: String,
    header_name: String,
    token: Secret,
    principal: AuthPrincipal,
}

#[cfg(test)]
impl HeaderTokenAuthenticator {
    pub fn new(
        method_name: impl Into<String>,
        header_name: impl Into<String>,
        token: impl Into<String>,
        principal: AuthPrincipal,
    ) -> Self {
        Self {
            method_name: method_name.into(),
            header_name: header_name.into(),
            token: Secret::new(token),
            principal,
        }
    }
}

#[cfg(test)]
impl DaemonAuthenticator for HeaderTokenAuthenticator {
    fn method(&self) -> &str {
        &self.method_name
    }

    fn authenticate(&self, headers: &HeaderMap) -> AuthOutcome {
        match headers
            .get(&self.header_name)
            .and_then(|value| value.to_str().ok())
        {
            None => AuthOutcome::NotApplicable,
            Some(presented) if tokens_match(presented, self.token.expose()) => {
                AuthOutcome::Authenticated(self.principal.clone())
            }
            Some(_) => AuthOutcome::Rejected(format!("invalid {} credential", self.method_name)),
        }
    }
}

#[derive(Clone)]
pub struct AuthChain {
    methods: Vec<std::sync::Arc<dyn DaemonAuthenticator>>,
}

impl AuthChain {
    pub fn new(methods: Vec<std::sync::Arc<dyn DaemonAuthenticator>>) -> Self {
        Self { methods }
    }

    pub fn is_empty(&self) -> bool {
        self.methods.is_empty()
    }

    pub fn authenticate(&self, headers: &HeaderMap) -> Result<Option<AuthPrincipal>, String> {
        for method in &self.methods {
            match method.authenticate(headers) {
                AuthOutcome::Authenticated(principal) => return Ok(Some(principal)),
                AuthOutcome::NotApplicable => {}
                AuthOutcome::Rejected(message) => return Err(message),
            }
        }
        Ok(None)
    }
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(axum::http::header::AUTHORIZATION)?;
    let value = value.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("Bearer") || token.is_empty() {
        None
    } else {
        Some(token)
    }
}

/// Compare SHA-256 digests with a constant-time equality check.
pub(crate) fn tokens_match(provided: &str, expected: &str) -> bool {
    let left = Sha256::digest(provided.as_bytes());
    let right = Sha256::digest(expected.as_bytes());
    bool::from(left.ct_eq(&right))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bearer_matches_in_constant_time_digest_and_rejects_partial_headers() {
        assert!(tokens_match("secret-token", "secret-token"));
        assert!(!tokens_match("secret-token", "secret-tokem"));
        assert!(!tokens_match("secret-token", "secret-token-extra"));
        assert!(!tokens_match("", "secret-token"));

        let auth = BearerTokenAuthenticator::new(Secret::new("secret-token"));
        let mut headers = HeaderMap::new();
        assert!(matches!(
            auth.authenticate(&headers),
            AuthOutcome::NotApplicable
        ));
        headers.insert(
            axum::http::header::AUTHORIZATION,
            "Basic secret-token".parse().unwrap(),
        );
        assert!(matches!(
            auth.authenticate(&headers),
            AuthOutcome::NotApplicable
        ));
        headers.insert(
            axum::http::header::AUTHORIZATION,
            "Bearer wrong".parse().unwrap(),
        );
        assert!(matches!(
            auth.authenticate(&headers),
            AuthOutcome::Rejected(_)
        ));
        headers.insert(
            axum::http::header::AUTHORIZATION,
            "Bearer secret-token".parse().unwrap(),
        );
        match auth.authenticate(&headers) {
            AuthOutcome::Authenticated(principal) => {
                assert_eq!(principal.method, "bearer");
                assert!(principal.scopes.contains(&Scope::RegistryAdmin));
                assert!(principal.scopes.contains(&Scope::RunsWrite));
            }
            other => panic!("expected authenticated, got {other:?}"),
        }
        headers.insert(
            axum::http::header::AUTHORIZATION,
            "bearer secret-token".parse().unwrap(),
        );
        assert!(matches!(
            auth.authenticate(&headers),
            AuthOutcome::Authenticated(_)
        ));
        headers.insert(
            axum::http::header::AUTHORIZATION,
            "bearer Secret-token".parse().unwrap(),
        );
        assert!(matches!(
            auth.authenticate(&headers),
            AuthOutcome::Rejected(_)
        ));
    }
}
