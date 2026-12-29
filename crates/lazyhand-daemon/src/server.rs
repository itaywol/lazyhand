use std::collections::HashMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use indexmap::IndexMap;
use lazyhand_format::{
    ApprovalsConfig, DaemonConfig, LoadedDaemonFile, Workspace, headless_approval_warning,
    load_daemon_file, load_secrets_config, secret_chain_plan,
};
use lazyhand_policy::{
    ApprovalChannel, ApprovalOutcome, ApprovalScope, CompositeInteractionChannel, InputStatus,
    InteractionChannel, InteractionPayload, InteractionRequest, InteractionResponse, PersistTarget,
    TerminalLeg, resolve_approval_channel,
};
use lazyhand_secrets::{ChainSecretProvider, Redactor, Secret, SecretName, SecretProvider};
use lazyhand_telemetry::{GraphEvent, redact_json_value};
use serde::Deserialize;
use serde_json::{Value, json};
use thiserror::Error;
use tokio::net::TcpListener;
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::ReceiverStream;
use tokio_util::sync::CancellationToken;

use crate::approvals::ApprovalHub;
use crate::auth::{AuthChain, AuthPrincipal, BearerTokenAuthenticator, DaemonAuthenticator, Scope};
use crate::events::{self, EventLog, LiveEvent, LiveKind};
use crate::registry::{
    RootSource, TrustState, WatchedRoot, WorkflowRegistry, load_runtime_roots, valid_root_id,
};
use crate::runs::{self, RunRecord, RunService, StartError};

#[derive(Debug, Error)]
pub enum DaemonError {
    #[error("{0}")]
    Config(String),
    #[error("{0}")]
    Bind(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub struct DaemonOptions {
    pub config: Option<PathBuf>,
    pub bind: Option<String>,
    pub secrets: Arc<dyn SecretProvider>,
    pub authenticators: Vec<Arc<dyn DaemonAuthenticator>>,
}

impl DaemonOptions {
    pub fn from_env(config: Option<PathBuf>, bind: Option<String>) -> Result<Self, DaemonError> {
        Ok(Self {
            secrets: Arc::new(secret_chain(config.as_deref())?),
            config,
            bind,
            authenticators: Vec::new(),
        })
    }
}

pub struct RunningDaemon {
    addr: SocketAddr,
    state: AppState,
    warning: Option<String>,
    shutdown: CancellationToken,
    server: Option<JoinHandle<Result<(), std::io::Error>>>,
}

impl RunningDaemon {
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn approval_warning(&self) -> Option<&str> {
        self.warning.as_deref()
    }

    pub async fn run_until_signal(self) -> Result<(), DaemonError> {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = terminate_signal() => {}
        }
        self.shutdown().await
    }

    pub async fn shutdown(mut self) -> Result<(), DaemonError> {
        self.state.runs.shutdown_and_drain().await;
        self.shutdown.cancel();
        if let Some(server) = self.server.take() {
            let _ = server.await;
        }
        Ok(())
    }
}

impl Drop for RunningDaemon {
    fn drop(&mut self) {
        self.shutdown.cancel();
        if let Some(server) = self.server.take() {
            server.abort();
        }
    }
}

pub fn ensure_bind_allowed(addr: &SocketAddr, methods: &[String]) -> Result<(), String> {
    let configured = methods.iter().any(|method| !method.trim().is_empty());
    if addr.ip().is_loopback() || configured {
        Ok(())
    } else {
        Err(format!(
            "refusing to bind {addr} without authentication; a non-loopback address requires at least one [daemon.auth].methods entry"
        ))
    }
}

pub async fn serve(options: DaemonOptions) -> Result<RunningDaemon, DaemonError> {
    let (loaded, config_found) = load_config(options.config)?;
    let bind = options
        .bind
        .clone()
        .unwrap_or_else(|| loaded.config.bind.clone());
    let addr: SocketAddr = bind
        .parse()
        .map_err(|err| DaemonError::Bind(format!("invalid bind address `{bind}`: {err}")))?;
    ensure_bind_allowed(&addr, &loaded.config.auth.methods).map_err(DaemonError::Bind)?;

    let (auth, token) = build_chain(
        &loaded.config.auth,
        options.secrets.as_ref(),
        options.authenticators,
    )
    .await?;
    let redactor = Redactor::new();
    if let Some(token) = &token {
        redactor.register_secret(token);
    }

    let state_dir = resolve_state_dir(&loaded);
    std::fs::create_dir_all(&state_dir).map_err(|err| {
        DaemonError::Config(format!(
            "failed to create state dir {}: {err}",
            state_dir.display()
        ))
    })?;
    let roots = resolve_roots(&loaded, &state_dir, config_found)?;
    let registry =
        WorkflowRegistry::start(roots, state_dir.clone()).map_err(DaemonError::Config)?;
    if registry.current().entries.is_empty() {
        eprintln!("no workflows configured; add a root with POST /v1/registry/roots");
    }
    let events = Arc::new(EventLog::new(state_dir.join("events")));
    let approvals = ApprovalHub::new();
    let approval_override = approval_override(&loaded.approvals, &loaded.directory)?;
    let companion = if approval_override.is_none() {
        crate::telegram::companion(
            &loaded.approvals.telegram,
            options.secrets.as_ref(),
            &redactor,
        )
        .await?
    } else {
        None
    };
    let terminal_channel: Arc<dyn InteractionChannel> = match companion {
        Some(telegram) => Arc::new(CompositeInteractionChannel::new(vec![
            approvals.clone(),
            telegram,
        ])),
        None => approvals.clone(),
    };
    let runs = RunService::new(runs::RunDeps {
        state_dir,
        max_concurrent: loaded.config.max_concurrent_runs,
        retention: loaded.config.event_retention_runs,
        drain: loaded.config.shutdown_drain.as_duration(),
        registry,
        events,
        approvals,
        terminal_channel,
        secrets: Arc::clone(&options.secrets),
        approval_override,
        redactor,
    });
    let warning = headless_approval_warning(&loaded.approvals);
    if let Some(warning) = &warning {
        eprintln!("{warning}");
    }

    let state = AppState { runs, auth };
    let app = router(state.clone());
    let listener = TcpListener::bind(addr).await?;
    let local = listener.local_addr()?;
    let shutdown = CancellationToken::new();
    let shutdown_task = shutdown.clone();
    let server = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async move { shutdown_task.cancelled().await })
            .await
    });
    Ok(RunningDaemon {
        addr: local,
        state,
        warning,
        shutdown,
        server: Some(server),
    })
}

#[derive(Clone)]
struct AppState {
    runs: RunService,
    auth: AuthChain,
}

fn router(state: AppState) -> Router {
    Router::new()
        .route("/v1/health", get(health))
        .merge(protected(state))
}

fn protected(state: AppState) -> Router {
    Router::new()
        .route(
            "/v1/workflows",
            get(list_workflows).layer(middleware::from_fn(require_workflows_read)),
        )
        .route(
            "/v1/workflows/{*path}",
            get(workflow_graph).layer(middleware::from_fn(require_workflows_read)),
        )
        .route(
            "/v1/runs",
            get(list_runs)
                .layer(middleware::from_fn(require_runs_read))
                .merge(post(start_run).layer(middleware::from_fn(require_runs_write))),
        )
        .route(
            "/v1/runs/{id}",
            get(get_run).layer(middleware::from_fn(require_runs_read)),
        )
        .route(
            "/v1/runs/{id}/cancel",
            post(cancel_run).layer(middleware::from_fn(require_runs_write)),
        )
        .route(
            "/v1/runs/{id}/events",
            get(run_events).layer(middleware::from_fn(require_runs_read)),
        )
        .route(
            "/v1/approvals",
            get(list_approvals).layer(middleware::from_fn(require_approvals)),
        )
        .route(
            "/v1/approvals/{request_id}",
            post(answer_approval).layer(middleware::from_fn(require_approvals)),
        )
        .route(
            "/v1/registry/roots",
            get(list_roots)
                .layer(middleware::from_fn(require_registry))
                .merge(post(add_root).layer(middleware::from_fn(require_registry))),
        )
        .route(
            "/v1/registry/roots/{id}",
            delete(remove_root).layer(middleware::from_fn(require_registry)),
        )
        .route(
            "/v1/registry/reload",
            post(reload_registry).layer(middleware::from_fn(require_registry)),
        )
        .layer(middleware::from_fn_with_state(state.clone(), authenticate))
        .with_state(state)
}

macro_rules! require_scope {
    ($name:ident, $scope:expr) => {
        async fn $name(request: axum::extract::Request, next: Next) -> Result<Response, ApiError> {
            enforce_scope($scope, request, next).await
        }
    };
}

require_scope!(require_workflows_read, Scope::WorkflowsRead);
require_scope!(require_runs_read, Scope::RunsRead);
require_scope!(require_runs_write, Scope::RunsWrite);
require_scope!(require_approvals, Scope::ApprovalsRespond);
require_scope!(require_registry, Scope::RegistryAdmin);

async fn enforce_scope(
    scope: Scope,
    request: axum::extract::Request,
    next: Next,
) -> Result<Response, ApiError> {
    match request.extensions().get::<AuthPrincipal>().cloned() {
        Some(principal) if principal.scopes.contains(&scope) => Ok(next.run(request).await),
        Some(_) => Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            format!("missing scope {scope}"),
        )),
        None => Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "authentication required",
        )),
    }
}

async fn authenticate(
    State(app): State<AppState>,
    headers: HeaderMap,
    mut request: axum::extract::Request,
    next: Next,
) -> Result<Response, ApiError> {
    if app.auth.is_empty() {
        request.extensions_mut().insert(AuthPrincipal::local());
        return Ok(next.run(request).await);
    }
    match app.auth.authenticate(&headers) {
        Ok(Some(principal)) => {
            request.extensions_mut().insert(principal);
            Ok(next.run(request).await)
        }
        Ok(None) => Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "authentication required",
        )),
        Err(message) => Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            message,
        )),
    }
}

async fn health() -> Json<Value> {
    Json(json!({"status": "ok"}))
}

async fn list_workflows(State(app): State<AppState>) -> Json<Value> {
    let workflows: Vec<_> = app
        .runs
        .registry()
        .current()
        .entries
        .iter()
        .map(|entry| serde_json::to_value(entry).unwrap_or(Value::Null))
        .collect();
    Json(json!({ "workflows": workflows }))
}

async fn workflow_graph(
    State(app): State<AppState>,
    AxumPath(path): AxumPath<String>,
) -> Result<Json<lazyhand_format::Graph>, ApiError> {
    let Some(id) = path.strip_suffix("/graph") else {
        return Err(ApiError::not_found("workflow was not found"));
    };
    let entry = match app.runs.registry().resolve(id) {
        Ok(entry) => entry,
        Err(crate::registry::ResolveError::NotFound) => {
            return Err(ApiError::not_found("workflow was not found"));
        }
        Err(crate::registry::ResolveError::Ambiguous(matches)) => {
            return Err(map_start(StartError::Ambiguous(matches)));
        }
    };
    if let Some(error) = &entry.load_error {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "quarantined",
            format!("workflow `{}` is quarantined: {error}", entry.id),
        ));
    }
    if entry.trust == TrustState::Quarantined {
        return Err(map_start(StartError::Quarantined(entry.id)));
    }
    let utf8 = camino::Utf8PathBuf::from_path_buf(entry.dir.clone()).map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            format!("workflow path `{}` is not UTF-8", entry.dir.display()),
        )
    })?;
    let pkg = lazyhand_format::WorkflowPackage::load(&utf8).map_err(|err| {
        ApiError::new(
            StatusCode::FORBIDDEN,
            "quarantined",
            format!("workflow `{}` is quarantined: {err}", entry.id),
        )
    })?;
    let graph = lazyhand_format::build_expanded_graph(&pkg)
        .map_err(|err| ApiError::new(StatusCode::BAD_REQUEST, "bad_request", err.to_string()))?;
    Ok(Json(graph))
}

async fn list_runs(State(app): State<AppState>) -> Json<Value> {
    let runs: Vec<_> = app
        .runs
        .list()
        .into_iter()
        .map(|record| runs::redact_record(app.runs.redactor(), record))
        .collect();
    Json(json!({ "runs": runs }))
}

async fn get_run(
    State(app): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<RunRecord>, ApiError> {
    app.runs
        .get(&id)
        .map(|record| Json(runs::redact_record(app.runs.redactor(), record)))
        .ok_or_else(|| ApiError::not_found(format!("run `{id}` was not found")))
}

async fn start_run(
    State(app): State<AppState>,
    Json(body): Json<StartBody>,
) -> Result<(StatusCode, Json<RunRecord>), ApiError> {
    let inputs = body.inputs.unwrap_or_default();
    match app.runs.start(&body.workflow, inputs).await {
        Ok(record) => Ok((
            StatusCode::ACCEPTED,
            Json(runs::redact_record(app.runs.redactor(), record)),
        )),
        Err(err) => Err(map_start(err)),
    }
}

async fn cancel_run(
    State(app): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<RunRecord>, ApiError> {
    match app.runs.cancel(&id) {
        Ok(record) => Ok(Json(runs::redact_record(app.runs.redactor(), record))),
        Err(StartError::NotFound) => Err(ApiError::not_found(format!("run `{id}` was not found"))),
        Err(err) => Err(map_start(err)),
    }
}

async fn run_events(
    State(app): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Result<Sse<impl tokio_stream::Stream<Item = Result<Event, Infallible>>>, ApiError> {
    if app.runs.get(&id).is_none() {
        return Err(ApiError::not_found(format!("run `{id}` was not found")));
    }
    let last_id = headers
        .get("last-event-id")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse().ok());
    let events = Arc::clone(app.runs.events());
    let runs = app.runs.clone();
    let (tx, rx) = mpsc::channel(64);
    tokio::spawn(async move {
        drive_sse(runs, events, id, last_id, tx).await;
    });
    Ok(Sse::new(ReceiverStream::new(rx).map(Ok)).keep_alive(
        axum::response::sse::KeepAlive::new().interval(std::time::Duration::from_secs(15)),
    ))
}

async fn list_approvals(State(app): State<AppState>) -> Json<Value> {
    let approvals: Vec<_> = app
        .runs
        .approvals()
        .list()
        .iter()
        .map(|request| scrub_request(app.runs.redactor(), request))
        .collect();
    Json(json!({ "approvals": approvals }))
}

async fn answer_approval(
    State(app): State<AppState>,
    AxumPath(request_id): AxumPath<String>,
    Json(body): Json<AnswerBody>,
) -> Result<Json<Value>, ApiError> {
    let Some(request) = app.runs.approvals().get(&request_id) else {
        return Err(ApiError::not_found(format!(
            "approval `{request_id}` was not found"
        )));
    };
    let response = answer_from_body(&request, &body)?;
    app.runs
        .approvals()
        .answer(&request_id, response)
        .map_err(|err| ApiError::new(StatusCode::CONFLICT, "conflict", err))?;
    Ok(Json(
        json!({ "request_id": request_id, "status": "accepted" }),
    ))
}

async fn list_roots(State(app): State<AppState>) -> Json<Value> {
    let roots: Vec<_> = app
        .runs
        .registry()
        .roots()
        .into_iter()
        .map(|root| {
            json!({
                "id": root.id,
                "path": root.path.display().to_string(),
                "source": root.source,
                "trust": root.trust,
            })
        })
        .collect();
    Json(json!({ "roots": roots }))
}

async fn add_root(
    State(app): State<AppState>,
    Json(body): Json<AddRootBody>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let path = PathBuf::from(&body.path);
    let trust = body.trust.unwrap_or_default();
    app.runs
        .registry()
        .add_runtime_root(body.id.clone(), path, trust)
        .map_err(|err| ApiError::new(StatusCode::BAD_REQUEST, "bad_request", err))?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "id": body.id, "trust": trust })),
    ))
}

async fn remove_root(
    State(app): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<StatusCode, ApiError> {
    match app.runs.registry().remove_runtime_root(&id) {
        Ok(()) => Ok(StatusCode::NO_CONTENT),
        Err(err) if err.contains("was not found") => Err(ApiError::not_found(err)),
        Err(err) if err.contains("lazyhand.toml") => {
            Err(ApiError::new(StatusCode::CONFLICT, "conflict", err))
        }
        Err(err) => Err(ApiError::new(StatusCode::BAD_REQUEST, "bad_request", err)),
    }
}

async fn reload_registry(State(app): State<AppState>) -> Json<Value> {
    let workflows = app.runs.registry().reload();
    Json(json!({ "workflows": workflows }))
}

#[derive(Deserialize)]
struct StartBody {
    workflow: String,
    #[serde(default)]
    inputs: Option<IndexMap<String, Value>>,
}

#[derive(Deserialize)]
struct AnswerBody {
    #[serde(default)]
    outcome: Option<ApprovalOutcome>,
    #[serde(default)]
    scope: Option<ApprovalScope>,
    #[serde(default)]
    persist: Option<PersistTarget>,
    #[serde(default)]
    status: Option<InputStatus>,
    #[serde(default)]
    value: Value,
    #[serde(default)]
    decision: Option<lazyhand_policy::PlanDecision>,
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    feedback: Option<String>,
    #[serde(default)]
    action: Option<lazyhand_policy::StepDebugAction>,
    #[serde(default)]
    note: Option<String>,
}

#[derive(Deserialize)]
struct AddRootBody {
    id: String,
    path: String,
    #[serde(default)]
    trust: Option<TrustState>,
}

fn answer_from_body(
    request: &InteractionRequest,
    body: &AnswerBody,
) -> Result<InteractionResponse, ApiError> {
    match &request.payload {
        InteractionPayload::Approval { .. } => {
            let outcome = body.outcome.ok_or_else(|| {
                ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "bad_request",
                    "approval responses require `outcome`",
                )
            })?;
            if matches!(body.persist, Some(PersistTarget::Personal)) {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "bad_request",
                    "daemon approvals cannot persist personal grants",
                ));
            }
            Ok(InteractionResponse::Approval {
                outcome,
                scope: body.scope.unwrap_or_default(),
                persist: body.persist,
                source: None,
            })
        }
        InteractionPayload::UserInput { .. } => {
            let status = body.status.unwrap_or(InputStatus::Answered);
            Ok(InteractionResponse::UserInput {
                status,
                value: body.value.clone(),
                source: None,
            })
        }
        InteractionPayload::PlanReview { content, .. } => {
            let decision = body.decision.ok_or_else(|| {
                ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "bad_request",
                    "plan review responses require `decision`",
                )
            })?;
            Ok(InteractionResponse::PlanReview {
                decision,
                content: body.content.clone().unwrap_or_else(|| content.clone()),
                feedback: body.feedback.clone(),
                source: None,
            })
        }
        InteractionPayload::StepDebug { .. } => {
            let action = body.action.clone().ok_or_else(|| {
                ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "bad_request",
                    "step debug responses require `action`",
                )
            })?;
            Ok(InteractionResponse::StepDebug {
                action,
                note: body.note.clone(),
                source: None,
            })
        }
    }
}

fn map_start(err: StartError) -> ApiError {
    match err {
        StartError::NotFound => ApiError::not_found("workflow was not found"),
        StartError::Ambiguous(matches) => ApiError {
            status: StatusCode::CONFLICT,
            body: json!({
                "error": "ambiguous_workflow",
                "message": "workflow name matches more than one root",
                "matches": matches,
            }),
        },
        StartError::Quarantined(id) => ApiError::new(
            StatusCode::FORBIDDEN,
            "quarantined",
            format!("workflow `{id}` is quarantined"),
        ),
        StartError::Busy { limit } => ApiError {
            status: StatusCode::TOO_MANY_REQUESTS,
            body: runs::busy_body(limit),
        },
        StartError::ShuttingDown => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "shutting_down",
            "daemon is shutting down",
        ),
        StartError::BadRequest(message) => {
            ApiError::new(StatusCode::BAD_REQUEST, "bad_request", message)
        }
        StartError::Internal(message) => {
            ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", message)
        }
    }
}

fn scrub_request(redactor: &Redactor, request: &InteractionRequest) -> Value {
    let value = serde_json::to_value(request).unwrap_or(Value::Null);
    redact_json_value(redactor, value)
}

struct ApiError {
    status: StatusCode,
    body: Value,
}

impl ApiError {
    fn new(status: StatusCode, code: &str, message: impl Into<String>) -> Self {
        Self {
            status,
            body: json!({
                "error": code,
                "message": message.into(),
            }),
        }
    }

    fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", message)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(self.body)).into_response()
    }
}

async fn drive_sse(
    runs: RunService,
    events: Arc<EventLog>,
    run_id: String,
    last_id: Option<u64>,
    tx: mpsc::Sender<Event>,
) {
    let mut live = events.subscribe(&run_id);
    let Ok(mut sent) = replay(&runs, &events, &run_id, last_id, &tx).await else {
        return;
    };
    if run_finished(&runs, &run_id) {
        return;
    }
    loop {
        match live.recv().await {
            Ok(event) if sent > 0 && event.id <= sent => {}
            Ok(event) => {
                if !forward(&runs, &tx, &event).await {
                    return;
                }
                sent = event.id.max(sent);
                if run_finished(&runs, &run_id) && delivered_finished(&events, &run_id, sent) {
                    return;
                }
            }
            Err(broadcast::error::RecvError::Lagged(_)) => {
                if tx.send(reset_event()).await.is_err() {
                    return;
                }
                let Ok(next) = replay(&runs, &events, &run_id, None, &tx).await else {
                    return;
                };
                sent = next;
                if run_finished(&runs, &run_id) {
                    return;
                }
            }
            Err(broadcast::error::RecvError::Closed) => return,
        }
    }
}

fn run_finished(runs: &RunService, run_id: &str) -> bool {
    runs.get(run_id)
        .is_some_and(|record| record.status != runs::RunPhase::Running)
}

fn delivered_finished(events: &EventLog, run_id: &str, sent: u64) -> bool {
    events.read(run_id).iter().any(|event| {
        event.is_root_finished()
            && events::frames_for(event)
                .last()
                .is_some_and(|frame| frame.id <= sent)
    })
}

async fn replay(
    runs: &RunService,
    events: &EventLog,
    run_id: &str,
    last_id: Option<u64>,
    tx: &mpsc::Sender<Event>,
) -> Result<u64, ()> {
    let stored = events.read(run_id);
    let Some(last_id) = last_id else {
        return send_events(runs, &stored, None, tx).await;
    };
    if stored.is_empty() {
        if !events.exists(run_id) {
            tx.send(reset_event()).await.map_err(|_| ())?;
        }
        return Ok(0);
    }
    let first_id = events::frames_for(&stored[0])
        .first()
        .map(|frame| frame.id)
        .unwrap_or(0);
    if last_id.saturating_add(1) < first_id {
        tx.send(reset_event()).await.map_err(|_| ())?;
        return send_events(runs, &stored, None, tx).await;
    }
    send_events(runs, &stored, Some(last_id), tx).await
}

async fn send_events(
    runs: &RunService,
    events: &[GraphEvent],
    after_id: Option<u64>,
    tx: &mpsc::Sender<Event>,
) -> Result<u64, ()> {
    let mut last = after_id.unwrap_or(0);
    for event in events {
        for frame in events::frames_for(event) {
            if after_id.is_some_and(|id| frame.id <= id) {
                continue;
            }
            if !forward(runs, tx, &frame).await {
                return Err(());
            }
            last = frame.id;
        }
    }
    Ok(last)
}

async fn forward(runs: &RunService, tx: &mpsc::Sender<Event>, event: &LiveEvent) -> bool {
    let payload = match event.kind {
        LiveKind::Interaction => interaction_payload(runs, &event.payload),
        LiveKind::Workflow => event.payload.clone(),
    };
    let built = match event.kind {
        LiveKind::Interaction => Event::default()
            .event("interaction")
            .id(event.id.to_string())
            .json_data(&payload),
        LiveKind::Workflow => Event::default()
            .id(event.id.to_string())
            .json_data(&payload),
    };
    match built {
        Ok(event) => tx.send(event).await.is_ok(),
        Err(_) => true,
    }
}

fn interaction_payload(runs: &RunService, event_data: &Value) -> Value {
    let Some(request_id) = event_data.get("request_id").and_then(Value::as_str) else {
        return event_data.clone();
    };
    match runs.approvals().get(request_id) {
        Some(request) => scrub_request(runs.redactor(), &request),
        None => event_data.clone(),
    }
}

fn reset_event() -> Event {
    Event::default()
        .event("reset")
        .json_data(json!({ "reason": "retention" }))
        .expect("retention reset payload")
}

fn secret_chain(config: Option<&Path>) -> Result<ChainSecretProvider, DaemonError> {
    let cfg =
        load_secrets_config(daemon_config_path(config).as_deref()).map_err(DaemonError::Config)?;
    Ok(ChainSecretProvider::from_plan(secret_chain_plan(&cfg)))
}

fn daemon_config_path(config: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = config {
        return Some(path.to_path_buf());
    }
    if let Ok(cwd) = std::env::current_dir()
        && let Some(workspace) = Workspace::discover(&cwd)
    {
        return Some(workspace.toml_path());
    }
    lazyhand_secrets::user_config_path().filter(|path| path.is_file())
}

fn load_config(config: Option<PathBuf>) -> Result<(LoadedDaemonFile, bool), DaemonError> {
    let path = if let Some(path) = config {
        if !path.is_file() {
            return Err(DaemonError::Config(format!(
                "config `{}` does not exist",
                path.display()
            )));
        }
        path
    } else if let Ok(cwd) = std::env::current_dir()
        && let Some(workspace) = Workspace::discover(&cwd)
    {
        workspace.toml_path()
    } else if let Some(path) = lazyhand_secrets::user_config_path()
        && path.is_file()
    {
        path
    } else {
        let directory = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        return Ok((
            LoadedDaemonFile {
                path: directory.join("lazyhand.toml"),
                directory,
                config: DaemonConfig::default(),
                approvals: ApprovalsConfig::default(),
            },
            false,
        ));
    };
    Ok((load_daemon_file(&path).map_err(DaemonError::Config)?, true))
}

fn resolve_state_dir(loaded: &LoadedDaemonFile) -> PathBuf {
    match &loaded.config.state_dir {
        Some(path) => {
            let raw = PathBuf::from(path);
            if raw.is_absolute() {
                raw
            } else {
                loaded.directory.join(raw)
            }
        }
        None => dirs::state_dir()
            .map(|dir| dir.join("lazyhand"))
            .unwrap_or_else(|| loaded.directory.join(".lazyhand-daemon")),
    }
}

fn resolve_roots(
    loaded: &LoadedDaemonFile,
    state_dir: &Path,
    config_found: bool,
) -> Result<Vec<WatchedRoot>, DaemonError> {
    let specs = loaded.config.roots.clone().unwrap_or_else(|| {
        if config_found {
            vec![lazyhand_format::DaemonRootConfig {
                id: "workspace".into(),
                path: ".".into(),
            }]
        } else {
            Vec::new()
        }
    });
    let mut roots = Vec::new();
    for spec in specs {
        if !valid_root_id(&spec.id) {
            return Err(DaemonError::Config(format!(
                "invalid root id `{}`",
                spec.id
            )));
        }
        if roots.iter().any(|root: &WatchedRoot| root.id == spec.id) {
            return Err(DaemonError::Config(format!(
                "duplicate root id `{}`",
                spec.id
            )));
        }
        let path = resolve_dir(&loaded.directory, &spec.path)?;
        roots.push(WatchedRoot {
            id: spec.id,
            path,
            trust: TrustState::Trusted,
            source: RootSource::Config,
        });
    }
    for root in load_runtime_roots(state_dir).map_err(DaemonError::Config)? {
        if roots.iter().any(|existing| existing.id == root.id) {
            tracing::warn!(root = %root.id, "runtime root id collides with config; keeping the config root");
            continue;
        }
        if roots.iter().any(|existing| existing.path == root.path) {
            tracing::warn!(
                root = %root.id,
                path = %root.path.display(),
                "runtime root path collides with an existing root; keeping the existing root"
            );
            continue;
        }
        roots.push(root);
    }
    Ok(roots)
}

fn resolve_dir(base: &Path, path: &str) -> Result<PathBuf, DaemonError> {
    let raw = Path::new(path);
    let joined = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        base.join(raw)
    };
    std::fs::canonicalize(&joined)
        .map_err(|err| DaemonError::Config(format!("root path `{}`: {err}", joined.display())))
}

fn approval_override(
    approvals: &lazyhand_format::ApprovalsConfig,
    base: &Path,
) -> Result<Option<Arc<dyn ApprovalChannel>>, DaemonError> {
    resolve_approval_channel(None, approvals.channel.as_ref(), TerminalLeg::Surface, base)
        .map(|resolved| resolved.channel)
        .map_err(DaemonError::Config)
}

async fn build_chain(
    auth: &lazyhand_format::DaemonAuthConfig,
    secrets: &dyn SecretProvider,
    extra: Vec<Arc<dyn DaemonAuthenticator>>,
) -> Result<(AuthChain, Option<Secret>), DaemonError> {
    let mut available: HashMap<String, Arc<dyn DaemonAuthenticator>> = HashMap::new();
    for authenticator in extra {
        available.insert(authenticator.method().to_string(), authenticator);
    }
    let mut token = None;
    if auth.methods.iter().any(|method| method == "bearer") {
        let bearer = auth.bearer.as_ref().ok_or_else(|| {
            DaemonError::Config(
                "[daemon.auth.bearer].token_secret is required when methods includes \"bearer\""
                    .into(),
            )
        })?;
        let secret = secrets
            .resolve(&SecretName::new(&bearer.token_secret))
            .await
            .map_err(|err| {
                DaemonError::Config(format!(
                    "failed to resolve daemon token secret `{}`: {err}",
                    bearer.token_secret
                ))
            })?;
        token = Some(secret.clone());
        available.insert(
            "bearer".into(),
            Arc::new(BearerTokenAuthenticator::new(secret)),
        );
    }
    let mut ordered = Vec::new();
    for method in &auth.methods {
        let method = method.trim();
        if method.is_empty() {
            return Err(DaemonError::Config(
                "[daemon.auth].methods contains an empty name".into(),
            ));
        }
        let Some(authenticator) = available.get(method) else {
            return Err(DaemonError::Config(format!(
                "unknown auth method `{method}`"
            )));
        };
        ordered.push(Arc::clone(authenticator));
    }
    Ok((AuthChain::new(ordered), token))
}

#[cfg(unix)]
async fn terminate_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    if let Ok(mut sig) = signal(SignalKind::terminate()) {
        sig.recv().await;
    }
}

#[cfg(not(unix))]
async fn terminate_signal() {
    std::future::pending::<()>().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_loopback_bind_requires_auth() {
        let open: SocketAddr = "0.0.0.0:7420".parse().unwrap();
        let loopback: SocketAddr = "127.0.0.1:7420".parse().unwrap();
        let v6_any: SocketAddr = "[::]:7420".parse().unwrap();
        let v6_loop: SocketAddr = "[::1]:7420".parse().unwrap();
        let err = ensure_bind_allowed(&open, &[]).unwrap_err();
        assert!(err.contains("refusing to bind"), "{err}");
        assert!(ensure_bind_allowed(&v6_any, &[]).is_err());
        assert!(ensure_bind_allowed(&loopback, &[]).is_ok());
        assert!(ensure_bind_allowed(&v6_loop, &[]).is_ok());
        assert!(ensure_bind_allowed(&open, &["bearer".into()]).is_ok());
        assert!(ensure_bind_allowed(&open, &["  ".into()]).is_err());
    }
}
