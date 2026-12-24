mod sse;
mod token;

#[cfg(test)]
mod tests;

use std::time::Duration;

use anyhow::{Context, Result, bail};
use indexmap::IndexMap;
#[cfg(all(test, feature = "daemon"))]
use lazyhand_policy::InteractionRequest;
use lazyhand_secrets::Secret;
use reqwest::header::{ACCEPT, AUTHORIZATION};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;
use url::Url;

pub(crate) use sse::{CLI_OUTAGE_LIMIT, DaemonEvent, EventFollow, FollowItem};
pub(crate) use token::resolve_daemon_token;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// HTTP client for `lazyhand daemon`'s `/v1` API.
#[derive(Clone)]
pub(crate) struct RemoteClient {
    http: reqwest::Client,
    base: Url,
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
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .context("failed to build daemon HTTP client")?;
        Ok(Self { http, base, token })
    }

    pub(crate) async fn health(&self) -> Result<Value> {
        self.get_json_url(self.join(&["v1", "health"])?).await
    }

    pub(crate) async fn workflows(&self) -> Result<Vec<RemoteWorkflow>> {
        self.listed("/v1/workflows", "workflows").await
    }

    pub(crate) async fn workflow_inputs(
        &self,
        workflow: &str,
    ) -> Result<lazyhand_format::InputSchema> {
        let workflows = self.workflows().await?;
        if let Some(found) = workflows.iter().find(|entry| entry.id == workflow) {
            return Ok(found.inputs.clone());
        }
        if workflow.contains('/') {
            bail!("workflow `{workflow}` was not found");
        }
        let matches: Vec<_> = workflows
            .iter()
            .filter(|entry| entry.name == workflow)
            .collect();
        match matches.as_slice() {
            [found] => Ok(found.inputs.clone()),
            [] => bail!("workflow `{workflow}` was not found"),
            _ => bail!("workflow `{workflow}` matches more than one root"),
        }
    }

    #[cfg(any(feature = "tui", all(test, feature = "daemon")))]
    pub(crate) async fn graph(&self, id: &str) -> Result<lazyhand_format::Graph> {
        let mut segments = vec!["v1", "workflows"];
        let parts: Vec<&str> = id.split('/').filter(|part| !part.is_empty()).collect();
        if parts.is_empty() {
            bail!("workflow id is empty");
        }
        segments.extend(parts);
        segments.push("graph");
        self.get_json_url(self.join(&segments)?).await
    }

    pub(crate) async fn runs(&self) -> Result<Vec<RemoteRun>> {
        self.listed("/v1/runs", "runs").await
    }

    pub(crate) async fn run(&self, id: &str) -> Result<RemoteRun> {
        self.get_json_url(self.join(&["v1", "runs", id])?).await
    }

    pub(crate) async fn start(
        &self,
        workflow: &str,
        inputs: IndexMap<String, Value>,
    ) -> Result<RemoteRun> {
        self.send_json(
            self.authed(self.http.post(self.join(&["v1", "runs"])?))
                .json(&json!({ "workflow": workflow, "inputs": inputs })),
        )
        .await
    }

    pub(crate) async fn cancel(&self, id: &str) -> Result<RemoteRun> {
        self.send_json(self.authed(self.http.post(self.join(&["v1", "runs", id, "cancel"])?)))
            .await
    }

    #[cfg(all(test, feature = "daemon"))]
    pub(crate) async fn approvals(&self) -> Result<Vec<InteractionRequest>> {
        self.listed("/v1/approvals", "approvals").await
    }

    pub(crate) async fn answer(&self, request_id: &str, body: &Value) -> Result<Value> {
        self.send_json(
            self.authed(self.http.post(self.join(&["v1", "approvals", request_id])?))
                .json(body),
        )
        .await
    }

    pub(crate) async fn roots(&self) -> Result<Vec<RemoteRoot>> {
        self.listed("/v1/registry/roots", "roots").await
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
            self.authed(self.http.post(self.join(&["v1", "registry", "roots"])?))
                .json(&body),
        )
        .await
    }

    pub(crate) async fn remove_root(&self, id: &str) -> Result<()> {
        let response = self
            .dispatch(
                self.authed(
                    self.http
                        .delete(self.join(&["v1", "registry", "roots", id])?),
                ),
            )
            .await?;
        expect_success(response).await.map(|_| ())
    }

    pub(crate) async fn reload(&self) -> Result<Value> {
        self.send_json(self.authed(self.http.post(self.join(&["v1", "registry", "reload"])?)))
            .await
    }

    /// Live event stream. Reconnects with `Last-Event-ID` after a dropped connection.
    pub(crate) fn follow(&self, run_id: &str, cancel: CancellationToken) -> EventFollow {
        self.follow_from(run_id, None, cancel)
    }

    pub(crate) fn follow_cli(&self, run_id: &str, cancel: CancellationToken) -> EventFollow {
        self.follow(run_id, cancel)
            .with_outage_limit(CLI_OUTAGE_LIMIT)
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
        let url = self
            .join(&["v1", "runs", run_id, "events"])
            .map_err(|err| StreamError::fatal(err.to_string()))?;
        let mut request = self
            .authed(self.http.get(url))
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
        if status.as_u16() == 404 {
            return Err(StreamError::fatal(format!("run `{run_id}` was not found")));
        }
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

    fn join(&self, segments: &[&str]) -> Result<Url> {
        let mut url = self.base.clone();
        {
            let mut path = url
                .path_segments_mut()
                .map_err(|_| anyhow::anyhow!("daemon url cannot be a base"))?;
            path.pop_if_empty();
            path.extend(segments);
        }
        Ok(url)
    }

    async fn get_json<T: for<'de> Deserialize<'de>>(&self, path: &str) -> Result<T> {
        let segments: Vec<&str> = path
            .split('/')
            .filter(|segment| !segment.is_empty())
            .collect();
        self.get_json_url(self.join(&segments)?).await
    }

    async fn get_json_url<T: for<'de> Deserialize<'de>>(&self, url: Url) -> Result<T> {
        self.send_json(self.authed(self.http.get(url))).await
    }

    async fn listed<T: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
        field: &str,
    ) -> Result<Vec<T>> {
        let mut body: Map<String, Value> = self.get_json(path).await?;
        let items = body.remove(field).unwrap_or(Value::Array(Vec::new()));
        serde_json::from_value(items).with_context(|| format!("daemon response missing `{field}`"))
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

#[cfg(any(feature = "tui", all(test, feature = "daemon")))]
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
        lazyhand_policy::InteractionResponse::PlanReview {
            decision,
            content,
            feedback,
            ..
        } => json!({
            "decision": decision,
            "content": content,
            "feedback": feedback,
        }),
        lazyhand_policy::InteractionResponse::StepDebug { action, note, .. } => json!({
            "action": action,
            "note": note,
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
pub(crate) struct RemoteWorkflow {
    pub id: String,
    pub root: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub inputs: lazyhand_format::InputSchema,
    #[serde(default)]
    pub trust: String,
    #[serde(default)]
    pub load_error: Option<String>,
    #[serde(default)]
    pub content_hash: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub(crate) struct RemoteRun {
    pub id: String,
    pub workflow: String,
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

pub(crate) fn normalize_base(base: &str) -> Result<Url> {
    let url = Url::parse(base.trim()).map_err(|_| anyhow::anyhow!("daemon url is invalid"))?;
    if url.scheme() != "http" && url.scheme() != "https" {
        bail!("daemon url must start with http:// or https://");
    }
    if url.cannot_be_a_base() {
        bail!("daemon url is invalid");
    }
    Ok(url)
}

async fn expect_success(response: reqwest::Response) -> Result<String> {
    let status = response.status();
    let error = response.error_for_status_ref().err();
    let text = response.text().await.unwrap_or_default();
    if status.is_success() {
        Ok(text)
    } else if let Some(error) = error {
        Err(error).context(format!("daemon returned {status}: {text}"))
    } else {
        bail!("daemon returned {status}: {text}")
    }
}
