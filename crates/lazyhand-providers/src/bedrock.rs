use std::time::{Duration, SystemTime};

use aws_config::profile::ProfileFileCredentialsProvider;
use aws_config::provider_config::ProviderConfig;
use aws_config::{BehaviorVersion, Region};
use aws_credential_types::Credentials;
use aws_credential_types::provider::{ProvideCredentials, SharedCredentialsProvider};
use aws_sigv4::http_request::{
    SignableBody, SignableRequest, SigningParams, SigningSettings, sign,
};
use aws_sigv4::sign::v4;
use lazyhand_secrets::{Redactor, Secret};
use serde_json::Value;
use tokio::sync::{Mutex, OnceCell};

use crate::chat_schema::send_json_request;
use crate::types::{CallContext, ProviderError};

pub(crate) mod session;
#[cfg(test)]
mod tests;

const BEDROCK_SIGNING_NAME: &str = "bedrock";
const COMPLETIONS_PATH: &str = "/openai/v1/chat/completions";
const CREDENTIAL_REFRESH_BUFFER: Duration = Duration::from_secs(60);
const DOCTOR_CREDENTIALS_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) fn valid_region(region: &str) -> bool {
    if region.is_empty() || region.len() > 63 {
        return false;
    }
    let parts: Vec<&str> = region.split('-').collect();
    let (prefix, num, middle_ok) = match parts.as_slice() {
        [prefix, dir, num] => (*prefix, *num, is_lower_ascii(dir)),
        [prefix, sub, dir, num] => (*prefix, *num, is_lower_ascii(sub) && is_lower_ascii(dir)),
        _ => return false,
    };
    (2..=4).contains(&prefix.len())
        && is_lower_ascii(prefix)
        && middle_ok
        && (1..=2).contains(&num.len())
        && num.bytes().all(|b| b.is_ascii_digit())
        && !num.starts_with('0')
}

pub(crate) fn base_url(region: &str) -> String {
    if valid_region(region) {
        format!("https://bedrock-runtime.{region}.amazonaws.com/openai/v1")
    } else {
        String::new()
    }
}

pub(crate) async fn check_credentials(region: &str, profile: Option<&str>) -> Result<(), String> {
    let auth = BedrockAuth::new(region.into(), profile.map(str::to_owned));
    tokio::time::timeout(DOCTOR_CREDENTIALS_TIMEOUT, auth.resolve_credentials())
        .await
        .map_err(|_| "timed out loading AWS credentials".to_string())?
        .map(|_| ())
}

pub(crate) fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .https_only(true)
        .build()
        .expect("failed to build Bedrock HTTP client")
}

#[cfg(test)]
pub(crate) fn test_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("failed to build Bedrock test HTTP client")
}

pub(crate) struct BedrockAuth {
    region: String,
    profile: Option<String>,
    session: Option<session::Session>,
    credentials_provider: OnceCell<SharedCredentialsProvider>,
    cached_credentials: Mutex<Option<Credentials>>,
    #[cfg(test)]
    test_transport: Option<String>,
}

impl BedrockAuth {
    pub(crate) fn new(region: String, profile: Option<String>) -> Self {
        Self {
            region,
            profile,
            session: None,
            credentials_provider: OnceCell::new(),
            cached_credentials: Mutex::new(None),
            #[cfg(test)]
            test_transport: None,
        }
    }

    pub(crate) fn with_role(mut self, def: &crate::ProviderDef) -> Self {
        self.session = def.role_arn.as_ref().map(|role| session::Session {
            host: format!("sts.{}.amazonaws.com", self.region),
            role_arn: role.clone(),
            tags: def.session_tags.clone(),
        });
        self
    }

    pub(crate) fn sts_host(&self) -> Option<&str> {
        self.session.as_ref().map(|s| s.host.as_str())
    }

    #[cfg(test)]
    pub(crate) fn set_test_transport(
        &mut self,
        credentials: Credentials,
        transport_base_url: String,
    ) {
        let url = url::Url::parse(&transport_base_url).unwrap();
        assert_eq!(url.host_str(), Some("127.0.0.1"));
        self.credentials_provider = OnceCell::new();
        self.credentials_provider
            .set(SharedCredentialsProvider::new(credentials))
            .unwrap();
        self.cached_credentials = Mutex::new(None);
        self.test_transport = Some(transport_base_url);
    }

    pub(crate) async fn post_json(
        &self,
        client: &reqwest::Client,
        provider_id: &str,
        endpoint: &str,
        body: &Value,
        cx: &CallContext,
    ) -> Result<Value, ProviderError> {
        let canonical_url = validate_endpoint(&self.region, endpoint).map_err(|message| {
            ProviderError::Unsupported {
                provider: provider_id.to_string(),
                message,
            }
        })?;
        let creds = tokio::select! {
            _ = cx.cancel.cancelled() => {
                return Err(ProviderError::Cancelled {
                    provider: provider_id.to_string(),
                });
            }
            res = self.resolve_credentials() => res.map_err(|message| ProviderError::Secret {
                provider: provider_id.to_string(),
                message: cx.redactor.redact(&message),
            })?,
        };
        register_credential_secrets(&cx.redactor, &creds);

        let body_bytes = serde_json::to_vec(body).map_err(|e| ProviderError::Http {
            provider: provider_id.to_string(),
            message: cx
                .redactor
                .redact(&format!("failed to serialize JSON body: {e}")),
        })?;

        let signed = sign_request(
            &self.region,
            &canonical_url,
            &body_bytes,
            &creds,
            SystemTime::now(),
        )
        .map_err(|message| ProviderError::Http {
            provider: provider_id.to_string(),
            message: cx.redactor.redact(&message),
        })?;
        if let Some(auth) = signed
            .headers()
            .get(http::header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
        {
            cx.redactor.register_secret(&Secret::new(auth.to_string()));
        }

        #[cfg(test)]
        let target_url = match &self.test_transport {
            Some(base) => format!("{}{COMPLETIONS_PATH}", base.trim_end_matches('/')),
            None => canonical_url,
        };
        #[cfg(not(test))]
        let target_url = canonical_url;

        let (parts, signed_body) = signed.into_parts();
        let req = client
            .post(target_url)
            .headers(parts.headers)
            .body(signed_body);

        send_json_request(provider_id, req, cx).await
    }

    async fn resolve_credentials(&self) -> Result<Credentials, String> {
        let mut guard = self.cached_credentials.lock().await;
        if let Some(creds) = guard.as_ref()
            && let Some(cutoff) = SystemTime::now().checked_add(CREDENTIAL_REFRESH_BUFFER)
            && creds.expiry().is_some_and(|exp| exp > cutoff)
        {
            return Ok(creds.clone());
        }

        let provider = self
            .credentials_provider
            .get_or_try_init(|| build_credentials_provider(&self.region, self.profile.as_deref()))
            .await?;

        let creds = provider
            .provide_credentials()
            .await
            .map_err(|_| match &self.profile {
                Some(name) => format!(
                    "AWS credentials not available for profile `{name}`; check its configuration or run `aws sso login --profile {name}`"
                ),
                None => "AWS credentials not available from the default chain; configure AWS credentials or run `aws sso login`".into(),
            })?;
        validate_credentials(&creds)?;
        let creds = match &self.session {
            Some(session) => {
                session
                    .assume(
                        &self.region,
                        creds,
                        #[cfg(test)]
                        self.test_transport.as_deref(),
                    )
                    .await?
            }
            None => creds,
        };
        if creds.expiry().is_some() {
            *guard = Some(creds.clone());
        }
        Ok(creds)
    }
}

pub(crate) fn validate_endpoint(region: &str, url: &str) -> Result<String, String> {
    if !valid_region(region) {
        return Err(format!("invalid AWS region `{region}` for Bedrock"));
    }
    let expected = format!("https://bedrock-runtime.{region}.amazonaws.com{COMPLETIONS_PATH}");
    if url != expected {
        return Err(format!(
            "refusing to sign non-Bedrock endpoint; expected `{expected}`"
        ));
    }
    Ok(expected)
}

pub(crate) fn sign_request(
    region: &str,
    endpoint: &str,
    body_bytes: &[u8],
    creds: &Credentials,
    time: SystemTime,
) -> Result<http::Request<Vec<u8>>, String> {
    let canonical_url = validate_endpoint(region, endpoint)?;
    validate_credentials(creds)?;

    let identity = creds.clone().into();
    let signing_params: SigningParams<'_> = v4::SigningParams::builder()
        .identity(&identity)
        .region(region)
        .name(BEDROCK_SIGNING_NAME)
        .time(time)
        .settings(SigningSettings::default())
        .build()
        .map_err(|e| format!("failed to build AWS SigV4 signing parameters: {e}"))?
        .into();

    let headers = [("content-type", "application/json")];
    let signable_request = SignableRequest::new(
        http::Method::POST.as_str(),
        canonical_url.as_str(),
        headers.into_iter(),
        SignableBody::Bytes(body_bytes),
    )
    .map_err(|e| format!("failed to prepare signable AWS request: {e}"))?;

    let (signing_instructions, _signature) = sign(signable_request, &signing_params)
        .map_err(|e| format!("failed to sign AWS Bedrock request: {e}"))?
        .into_parts();

    let mut request = http::Request::builder()
        .method(http::Method::POST)
        .uri(canonical_url.as_str())
        .header(http::header::CONTENT_TYPE, "application/json")
        .body(body_bytes.to_vec())
        .map_err(|e| format!("failed to build signed HTTP request: {e}"))?;
    signing_instructions.apply_to_request_http1x(&mut request);
    if let Some(auth) = request.headers_mut().get_mut(http::header::AUTHORIZATION) {
        auth.set_sensitive(true);
    }
    Ok(request)
}

async fn build_credentials_provider(
    region: &str,
    profile: Option<&str>,
) -> Result<SharedCredentialsProvider, String> {
    if !valid_region(region) {
        return Err(format!("invalid AWS region `{region}` for Bedrock"));
    }
    let aws_region = Region::new(region.to_string());
    if let Some(profile_name) = profile {
        if !valid_profile(profile_name) {
            return Err("invalid AWS profile name".into());
        }
        // Explicit profile MUST NOT be silently superseded by AWS_* environment keys.
        let provider_config = ProviderConfig::without_region().with_region(Some(aws_region));
        let provider = ProfileFileCredentialsProvider::builder()
            .configure(&provider_config)
            .profile_name(profile_name)
            .build();
        return Ok(SharedCredentialsProvider::new(provider));
    }

    let sdk_config = aws_config::defaults(BehaviorVersion::latest())
        .region(aws_region)
        .load()
        .await;
    sdk_config
        .credentials_provider()
        .ok_or_else(|| "no AWS credentials provider is available".to_string())
}

pub(crate) fn valid_profile(profile: &str) -> bool {
    !profile.is_empty() && profile.trim() == profile && !profile.chars().any(char::is_control)
}

fn is_lower_ascii(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_lowercase())
}

fn validate_credentials(creds: &Credentials) -> Result<(), String> {
    if creds.access_key_id().is_empty() || creds.secret_access_key().is_empty() {
        return Err("AWS credentials provider returned empty credentials".into());
    }
    Ok(())
}

fn register_credential_secrets(redactor: &Redactor, creds: &Credentials) {
    redactor.register_secret(&Secret::new(creds.access_key_id().to_string()));
    redactor.register_secret(&Secret::new(creds.secret_access_key().to_string()));
    if let Some(token) = creds.session_token() {
        redactor.register_secret(&Secret::new(token.to_string()));
    }
}
