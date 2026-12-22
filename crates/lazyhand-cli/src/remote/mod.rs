mod sse;
mod token;

#[cfg(test)]
mod tests;

use std::time::Duration;

use anyhow::{Context, Result, bail};
use indexmap::IndexMap;
use lazyhand_policy::InteractionRequest;
use lazyhand_secrets::Secret;
use reqwest::header::{ACCEPT, AUTHORIZATION};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

pub(crate) use sse::{DaemonEvent, EventFollow, FollowItem};
pub(crate) use token::resolve_daemon_token;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// HTTP client for `lazyhand daemon`'s `/v1` API.
#[derive(Clone)]
pub(crate) struct RemoteClient {
    http: reqwest::Client,
    base: String,
    token: Option<Secret>,
}

impl std::fmt::Debug for RemoteClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteClient")
            .field("base", &self.base)
            .field("authenticated", &self.token.is_some())
            .finish()
    }
}

impl RemoteClient {
    pub(crate) fn new(base: &str, token: Option<Secret>) -> Result<Self> {
        let base = normalize_base(base)?;
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(24 * 60 * 60))
            .build()
            .context("failed to build daemon HTTP client")?;
        Ok(Self { http, base, token })
    }

    pub(crate) async fn health(&self) -> Result<Value> {
        self.get_json("/v1/health").await
    }

    pub(crate) async fn harnesses(&self) -> Result<Vec<RemoteHarness>> {
        let body: Listed<RemoteHarness> = self.get_json("/v1/harnesses").await?;
        Ok(body.harnesses)
    }

    pub(crate) async fn runs(&self) -> Result<Vec<RemoteRun>> {
        let body: ListedRuns = self.get_json("/v1/runs").await?;
        Ok(body.runs)
    }

    pub(crate) async fn run(&self, id: &str) -> Result<RemoteRun> {
        self.get_json(&format!("/v1/runs/{id}")).await
    }

    pub(crate) async fn start(
        &self,
        harness: &str,
        inputs: IndexMap<String, Value>,
    ) -> Result<RemoteRun> {
        self.send_json(
            self.authed(self.http.post(self.url("/v1/runs")))
                .json(&json!({ "harness": harness, "inputs": inputs })),
        )
        .await
    }

    pub(crate) async fn cancel(&self, id: &str) -> Result<RemoteRun> {
        self.send_json(self.authed(self.http.post(self.url(&format!("/v1/runs/{id}/cancel")))))
            .await
    }

    pub(crate) async fn approvals(&self) -> Result<Vec<InteractionRequest>> {
        let body: ListedApprovals = self.get_json("/v1/approvals").await?;
        Ok(body.approvals)
    }

    pub(crate) async fn answer(&self, request_id: &str, body: &Value) -> Result<Value> {
        self.send_json(
            self.authed(
                self.http
                    .post(self.url(&format!("/v1/approvals/{request_id}"))),
            )
            .json(body),
        )
        .await
    }

    pub(crate) async fn roots(&self) -> Result<Vec<RemoteRoot>> {
        let body: ListedRoots = self.get_json("/v1/registry/roots").await?;
        Ok(body.roots)
    }

    pub(crate) async fn add_root(
        &self,
        id: &str,
        path: &str,
        trust: Option<&str>,
    ) -> Result<Value> {
        let mut body = json!({ "id": id, "path": path });
        if let Some(trust) = trust {
            body["trust"] = json!(trust);
        }
        self.send_json(
            self.authed(self.http.post(self.url("/v1/registry/roots")))
                .json(&body),
        )
        .await
    }

    pub(crate) async fn remove_root(&self, id: &str) -> Result<()> {
        let response = self
            .dispatch(
                self.authed(
                    self.http
                        .delete(self.url(&format!("/v1/registry/roots/{id}"))),
                ),
            )
            .await?;
        expect_success(response).await.map(|_| ())
    }

    pub(crate) async fn reload(&self) -> Result<Value> {
        self.send_json(self.authed(self.http.post(self.url("/v1/registry/reload"))))
            .await
    }

    /// Live event stream. Reconnects with `Last-Event-ID` after a dropped connection.
    pub(crate) fn follow(&self, run_id: &str, cancel: CancellationToken) -> EventFollow {
        self.follow_from(run_id, None, cancel)
    }

    pub(crate) fn follow_from(
        &self,
        run_id: &str,
        last_id: Option<u64>,
        cancel: CancellationToken,
    ) -> EventFollow {
        EventFollow::new(self.clone(), run_id.to_string(), last_id, cancel)
    }

    pub(crate) async fn open_events(
        &self,
        run_id: &str,
        last_id: Option<u64>,
    ) -> Result<reqwest::Response, StreamError> {
        let mut request = self
            .authed(
                self.http
                    .get(self.url(&format!("/v1/runs/{run_id}/events"))),
            )
            .header(ACCEPT, "text/event-stream");
        if let Some(id) = last_id {
            request = request.header("last-event-id", id.to_string());
        }
        let response = match request.send().await {
            Ok(response) => response,
            Err(err) => {
                return Err(StreamError::retry(format!("event stream failed: {err}")));
            }
        };
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let body = response.text().await.unwrap_or_default();
        let message = format!("event stream returned {status}: {body}");
        if matches!(status.as_u16(), 408 | 429 | 500 | 502 | 503 | 504) {
            Err(StreamError::retry(message))
        } else {
            Err(StreamError::fatal(message))
        }
    }

    fn authed(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.token {
            Some(token) => request.header(AUTHORIZATION, format!("Bearer {}", token.expose())),
            None => request,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    async fn get_json<T: for<'de> Deserialize<'de>>(&self, path: &str) -> Result<T> {
        self.send_json(self.authed(self.http.get(self.url(path))))
            .await
    }

    async fn dispatch(&self, request: reqwest::RequestBuilder) -> Result<reqwest::Response> {
        request
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .context("daemon request failed")
    }

    async fn send_json<T: for<'de> Deserialize<'de>>(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<T> {
        let response = self.dispatch(request).await?;
        let text = expect_success(response).await?;
        if text.trim().is_empty() {
            serde_json::from_str("null").context("daemon returned an empty body")
        } else {
            serde_json::from_str(&text).context("daemon returned invalid JSON")
        }
    }
}

pub(crate) fn response_body(response: &lazyhand_policy::InteractionResponse) -> Value {
    match response {
        lazyhand_policy::InteractionResponse::Approval {
            outcome,
            scope,
            persist,
            ..
        } => json!({
            "outcome": outcome,
            "scope": scope,
            "persist": persist,
        }),
        lazyhand_policy::InteractionResponse::UserInput { status, value, .. } => json!({
            "status": status,
            "value": value,
        }),
    }
}

pub(crate) fn parse_input_value(value: &str) -> Value {
    serde_json::from_str(value).unwrap_or_else(|_| Value::String(value.to_string()))
}

#[derive(Debug)]
pub(crate) struct StreamError {
    pub(crate) retryable: bool,
    message: String,
}

impl StreamError {
    fn retry(message: impl Into<String>) -> Self {
        Self {
            retryable: true,
            message: message.into(),
        }
    }

    fn fatal(message: impl Into<String>) -> Self {
        Self {
            retryable: false,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for StreamError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub(crate) struct RemoteHarness {
    pub id: String,
    pub root: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub inputs: Value,
    #[serde(default)]
    pub trust: String,
    #[serde(default)]
    pub content_hash: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub(crate) struct RemoteRun {
    pub id: String,
    pub harness: String,
    pub status: String,
    #[serde(default)]
    pub inputs: Value,
    #[serde(default)]
    pub outputs: Option<Value>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub started_at_ms: u64,
    #[serde(default)]
    pub finished_at_ms: Option<u64>,
    #[serde(default)]
    pub snapshot_hash: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub(crate) struct RemoteRoot {
    pub id: String,
    pub path: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub trust: String,
}

#[derive(Deserialize)]
struct Listed<T> {
    harnesses: Vec<T>,
}

#[derive(Deserialize)]
struct ListedRuns {
    runs: Vec<RemoteRun>,
}

#[derive(Deserialize)]
struct ListedApprovals {
    approvals: Vec<InteractionRequest>,
}

#[derive(Deserialize)]
struct ListedRoots {
    roots: Vec<RemoteRoot>,
}

fn normalize_base(base: &str) -> Result<String> {
    let base = base.trim().trim_end_matches('/');
    if !(base.starts_with("http://") || base.starts_with("https://")) {
        bail!("daemon url must start with http:// or https://");
    }
    if base.contains(char::is_whitespace) {
        bail!("daemon url is invalid");
    }
    Ok(base.to_string())
}

async fn expect_success(response: reqwest::Response) -> Result<String> {
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if status.is_success() {
        Ok(text)
    } else {
        bail!("daemon returned {status}: {text}")
    }
}
