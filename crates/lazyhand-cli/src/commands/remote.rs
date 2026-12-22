use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand, ValueEnum};
use indexmap::IndexMap;
use lazyhand_policy::{ApprovalOutcome, ApprovalScope, InputStatus, PersistTarget};
use lazyhand_telemetry::EventKind;
use serde_json::{Value, json};

use crate::commands::run::{RunArgs, RunOutput};
use crate::remote::{
    DaemonEvent, FollowItem, RemoteClient, parse_input_value, resolve_daemon_token,
};
use crate::runtime_setup::{host_secrets, spawn_ctrl_c_token};

#[derive(Args)]
pub(crate) struct RemoteArgs {
    /// Daemon base URL, for example `http://127.0.0.1:7420`.
    #[arg(long, value_name = "URL")]
    url: String,

    /// Secret name for the bearer token.
    /// Resolved through the environment, the OS keychain, then `credentials.toml`.
    /// Defaults to `[daemon.auth.bearer].token_secret`, then `LAZYHAND_DAEMON_TOKEN`.
    #[arg(long, value_name = "SECRET")]
    token: Option<String>,

    #[command(subcommand)]
    command: RemoteCommand,
}

#[derive(Subcommand)]
enum RemoteCommand {
    /// Check `GET /v1/health`.
    Health,
    /// List harnesses from `GET /v1/harnesses`.
    Harnesses,
    /// List runs from `GET /v1/runs`.
    Runs,
    /// Stream events for one run.
    Logs {
        /// Run id returned by `lazyhand run --remote` or `POST /v1/runs`.
        run_id: String,
    },
    /// Cancel a running run.
    Cancel {
        /// Run id to cancel.
        run_id: String,
    },
    /// Answer a pending `input.ask` or `permissions.request`.
    Approve {
        /// `request_id` from `GET /v1/approvals` or an `interaction` event.
        request_id: String,
        /// Approval outcome. Required for `permissions.request`.
        #[arg(long, value_enum)]
        outcome: Option<OutcomeArg>,
        /// How long an approval lasts. Defaults to `once`.
        #[arg(long, value_enum)]
        scope: Option<ScopeArg>,
        /// Where to save an approval grant.
        #[arg(long, value_enum)]
        persist: Option<PersistArg>,
        /// Input status. Defaults to `answered` when `--value` is set.
        #[arg(long, value_enum)]
        status: Option<StatusArg>,
        /// Input value. JSON when the text is valid JSON, otherwise a string.
        #[arg(long)]
        value: Option<String>,
    },
    /// List, add, remove, or reload harness roots.
    Roots(RootsArgs),
}

#[derive(Args)]
struct RootsArgs {
    #[command(subcommand)]
    command: Option<RootsCommand>,
}

#[derive(Subcommand)]
enum RootsCommand {
    /// List harness roots.
    List,
    /// Add a runtime root and reload its harnesses.
    Add {
        /// Root id. Letters, numbers, `-`, and `_`.
        id: String,
        /// Directory to watch. A workspace, a harness, or a directory of harnesses.
        path: String,
        /// `trusted` or `quarantined`. Defaults to `trusted`.
        #[arg(long, value_enum)]
        trust: Option<TrustArg>,
    },
    /// Remove a runtime root. Roots from `lazyhand.toml` stay in place.
    Remove {
        /// Root id to remove.
        id: String,
    },
    /// Rescan every root.
    Reload,
}

#[derive(Clone, Copy, ValueEnum)]
enum OutcomeArg {
    Approved,
    Denied,
    Timeout,
    Unavailable,
}

impl From<OutcomeArg> for ApprovalOutcome {
    fn from(value: OutcomeArg) -> Self {
        match value {
            OutcomeArg::Approved => Self::Approved,
            OutcomeArg::Denied => Self::Denied,
            OutcomeArg::Timeout => Self::Timeout,
            OutcomeArg::Unavailable => Self::Unavailable,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum ScopeArg {
    Once,
    Run,
}

impl From<ScopeArg> for ApprovalScope {
    fn from(value: ScopeArg) -> Self {
        match value {
            ScopeArg::Once => Self::Once,
            ScopeArg::Run => Self::Run,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum PersistArg {
    Overrides,
    Manifest,
}

impl From<PersistArg> for PersistTarget {
    fn from(value: PersistArg) -> Self {
        match value {
            PersistArg::Overrides => Self::Overrides,
            PersistArg::Manifest => Self::Manifest,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum StatusArg {
    Answered,
    Cancelled,
    Timeout,
    Unavailable,
}

impl From<StatusArg> for InputStatus {
    fn from(value: StatusArg) -> Self {
        match value {
            StatusArg::Answered => Self::Answered,
            StatusArg::Cancelled => Self::Cancelled,
            StatusArg::Timeout => Self::Timeout,
            StatusArg::Unavailable => Self::Unavailable,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum TrustArg {
    Trusted,
    Quarantined,
}

impl TrustArg {
    fn as_str(self) -> &'static str {
        match self {
            Self::Trusted => "trusted",
            Self::Quarantined => "quarantined",
        }
    }
}

pub(crate) async fn execute(args: RemoteArgs) -> Result<ExitCode> {
    let client = connect(&args.url, args.token.as_deref()).await?;
    match args.command {
        RemoteCommand::Health => print_json(&client.health().await?)?,
        RemoteCommand::Harnesses => print_json(&json!({ "harnesses": client.harnesses().await? }))?,
        RemoteCommand::Runs => print_json(&json!({ "runs": client.runs().await? }))?,
        RemoteCommand::Logs { run_id } => return logs(&client, &run_id).await,
        RemoteCommand::Cancel { run_id } => print_json(&client.cancel(&run_id).await?)?,
        RemoteCommand::Approve {
            request_id,
            outcome,
            scope,
            persist,
            status,
            value,
        } => {
            let body = approve_body(outcome, scope, persist, status, value)?;
            print_json(&client.answer(&request_id, &body).await?)?;
        }
        RemoteCommand::Roots(roots) => match roots.command {
            None | Some(RootsCommand::List) => {
                print_json(&json!({ "roots": client.roots().await? }))?;
            }
            Some(RootsCommand::Add { id, path, trust }) => {
                print_json(
                    &client
                        .add_root(&id, &path, trust.map(TrustArg::as_str))
                        .await?,
                )?;
            }
            Some(RootsCommand::Remove { id }) => {
                client.remove_root(&id).await?;
            }
            Some(RootsCommand::Reload) => print_json(&client.reload().await?)?,
        },
    }
    Ok(ExitCode::SUCCESS)
}

pub(crate) async fn execute_run(args: RunArgs) -> Result<ExitCode> {
    if args.hot
        || args.dry_run
        || args.step
        || args.step_lines
        || args.no_strict
        || args.tui
        || args.stubs.is_some()
        || args.judge_fixtures.is_some()
        || args.record_judge.is_some()
    {
        bail!(
            "--remote runs on the daemon; omit --hot, --dry-run, --step, --tui, --no-strict, and fixture flags"
        );
    }
    if args.value.is_some() {
        bail!("pass inputs with --input name=value when using --remote");
    }
    let url = args
        .remote
        .as_deref()
        .context("--remote requires a daemon url")?;
    let harness = args
        .target
        .as_deref()
        .context("--remote requires a harness id")?;
    let client = connect(url, args.token.as_deref()).await?;
    let record = client.start(harness, parse_inputs(&args.inputs)?).await?;
    if args.detach {
        println!("{}", record.id);
        return Ok(ExitCode::SUCCESS);
    }
    let cancel = spawn_ctrl_c_token();
    let run_id = record.id.clone();
    let mut follow = client.follow(&run_id, cancel.clone());
    let mut status = None;
    let mut error = None;
    while let Some(item) = follow.next().await? {
        if cancel.is_cancelled() {
            break;
        }
        match item {
            FollowItem::Connected => {}
            FollowItem::Reconnecting => eprintln!("reconnecting"),
            FollowItem::Event(event) => {
                if event.is_root_finished() {
                    status = event.finish_status().map(str::to_string);
                    error = finish_error(&event);
                }
                print_event(&args, &event)?;
                if event.is_root_finished() {
                    break;
                }
            }
        }
    }
    if cancel.is_cancelled() && status.is_none() {
        let _ = client.cancel(&run_id).await;
        return Ok(ExitCode::FAILURE);
    }
    let (status, error) = fill_from_record(&client, &run_id, status, error).await;
    finish_exit(status.as_deref(), error.as_deref())
}

pub(crate) async fn connect(url: &str, token: Option<&str>) -> Result<RemoteClient> {
    let secrets = host_secrets()?;
    let secret = resolve_daemon_token(secrets.as_ref(), token, None).await?;
    RemoteClient::new(url, secret)
}

async fn logs(client: &RemoteClient, run_id: &str) -> Result<ExitCode> {
    let cancel = spawn_ctrl_c_token();
    let mut follow = client.follow(run_id, cancel.clone());
    let mut status = None;
    let mut error = None;
    while let Some(item) = follow.next().await? {
        if cancel.is_cancelled() {
            break;
        }
        match item {
            FollowItem::Connected => {}
            FollowItem::Reconnecting => eprintln!("reconnecting"),
            FollowItem::Event(event) => {
                if event.is_root_finished() {
                    status = event.finish_status().map(str::to_string);
                    error = finish_error(&event);
                }
                println!("{}", serde_json::to_string(&event_value(&event)?)?);
                if event.is_root_finished() {
                    break;
                }
            }
        }
    }
    if cancel.is_cancelled() && status.is_none() {
        return Ok(ExitCode::FAILURE);
    }
    let (status, error) = fill_from_record(client, run_id, status, error).await;
    finish_exit(status.as_deref(), error.as_deref())
}

fn finish_error(event: &DaemonEvent) -> Option<String> {
    match event {
        DaemonEvent::Workflow { event, .. }
            if event.event == EventKind::RunFinished && event.parent_span_id.is_none() =>
        {
            event
                .data
                .get("error")
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
        }
        _ => None,
    }
}

async fn fill_from_record(
    client: &RemoteClient,
    run_id: &str,
    status: Option<String>,
    error: Option<String>,
) -> (Option<String>, Option<String>) {
    let needs_record = status
        .as_deref()
        .is_none_or(|status| !matches!(status, "ok" | "succeeded"))
        && error.is_none();
    if !needs_record {
        return (status, error);
    }
    match client.run(run_id).await {
        Ok(record) if record.status != "running" => {
            (status.or(Some(record.status)), error.or(record.error))
        }
        _ => (status, error),
    }
}

fn finish_exit(status: Option<&str>, error: Option<&str>) -> Result<ExitCode> {
    match status {
        Some("ok") | Some("succeeded") => Ok(ExitCode::SUCCESS),
        Some(other) => {
            if let Some(error) = error.filter(|text| !text.is_empty()) {
                eprintln!("{error}");
            } else {
                eprintln!("run {other}");
            }
            Ok(ExitCode::FAILURE)
        }
        None => {
            eprintln!("run ended without a finished status");
            Ok(ExitCode::FAILURE)
        }
    }
}

fn approve_body(
    outcome: Option<OutcomeArg>,
    scope: Option<ScopeArg>,
    persist: Option<PersistArg>,
    status: Option<StatusArg>,
    value: Option<String>,
) -> Result<Value> {
    if outcome.is_some() && (status.is_some() || value.is_some()) {
        bail!("pass either --outcome for an approval or --status/--value for input");
    }
    if let Some(outcome) = outcome {
        return Ok(json!({
            "outcome": ApprovalOutcome::from(outcome),
            "scope": ApprovalScope::from(scope.unwrap_or(ScopeArg::Once)),
            "persist": persist.map(PersistTarget::from),
        }));
    }
    if status.is_some() || value.is_some() {
        return Ok(json!({
            "status": InputStatus::from(status.unwrap_or(StatusArg::Answered)),
            "value": value.as_deref().map(parse_input_value).unwrap_or(Value::Null),
        }));
    }
    bail!("pass --outcome for an approval or --value for input")
}

fn parse_inputs(pairs: &[String]) -> Result<IndexMap<String, Value>> {
    let mut inputs = IndexMap::new();
    for pair in pairs {
        let (key, value) = pair
            .split_once('=')
            .with_context(|| format!("--input expects key=value, got `{pair}`"))?;
        let key = key.trim();
        if key.is_empty() {
            bail!("--input is missing a name");
        }
        inputs.insert(key.to_string(), parse_input_value(value));
    }
    Ok(inputs)
}

fn print_event(args: &RunArgs, event: &DaemonEvent) -> Result<()> {
    if args.output == RunOutput::Json {
        println!("{}", serde_json::to_string(&event_value(event)?)?);
        return Ok(());
    }
    match event {
        DaemonEvent::Workflow {
            event: workflow, ..
        } => {
            if workflow.event == EventKind::InteractionRequested {
                let request_id = workflow
                    .data
                    .get("request_id")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                println!("{} interaction.requested {request_id}", workflow.seq);
                return Ok(());
            }
            if let Some(line) = resolved_line(workflow) {
                println!("{line}");
                return Ok(());
            }
            let action = workflow
                .data
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("");
            let status = workflow
                .data
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("");
            println!(
                "{} {} {action} {status}",
                workflow.seq,
                workflow.event.as_str()
            );
            if workflow.event == EventKind::RunFinished
                && workflow.parent_span_id.is_none()
                && let Some(outputs) = workflow
                    .data
                    .get("outputs")
                    .filter(|value| !value.is_null())
            {
                println!("{}", serde_json::to_string_pretty(outputs)?);
            }
        }
        DaemonEvent::Interaction { data, .. } => {
            let kind = data
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("interaction");
            let request_id = data.get("request_id").and_then(Value::as_str).unwrap_or("");
            println!("interaction {kind} {request_id}");
        }
        DaemonEvent::Reset { reason } => println!("reset {reason}"),
    }
    Ok(())
}

fn resolved_line(workflow: &lazyhand_telemetry::WorkflowEvent) -> Option<String> {
    let source = workflow
        .data
        .get("source")
        .and_then(Value::as_str)
        .filter(|source| !source.is_empty());
    let label = match workflow.event {
        EventKind::ApprovalResolved => workflow
            .data
            .get("outcome")
            .and_then(Value::as_str)
            .unwrap_or("done"),
        EventKind::InteractionResolved => workflow
            .data
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("done"),
        _ => return None,
    };
    Some(match source {
        Some(source) => format!(
            "{} {} {label} via {source}",
            workflow.seq,
            workflow.event.as_str()
        ),
        None => format!("{} {} {label}", workflow.seq, workflow.event.as_str()),
    })
}

fn event_value(event: &DaemonEvent) -> Result<Value> {
    match event {
        DaemonEvent::Workflow {
            event: workflow, ..
        } => Ok(serde_json::to_value(workflow)?),
        DaemonEvent::Interaction { sse_id, data } => Ok(json!({
            "event": "interaction",
            "id": sse_id,
            "data": data,
        })),
        DaemonEvent::Reset { reason } => Ok(json!({
            "event": "reset",
            "reason": reason,
        })),
    }
}

fn print_json(value: &impl serde::Serialize) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use lazyhand_telemetry::{EventKind, WorkflowEvent};
    use serde_json::json;

    use super::resolved_line;

    fn event(kind: EventKind, data: serde_json::Value) -> WorkflowEvent {
        WorkflowEvent {
            v: 1,
            seq: 4,
            trace_id: "trace".into(),
            ts_ms: 4,
            run_id: "run".into(),
            event: kind,
            span_id: "span".into(),
            parent_span_id: None,
            data,
        }
    }

    #[test]
    fn remote_cli_prints_the_answering_channel() {
        let approved = event(
            EventKind::ApprovalResolved,
            json!({"outcome":"approved","source":"telegram"}),
        );
        assert_eq!(
            resolved_line(&approved).as_deref(),
            Some("4 approval.resolved approved via telegram")
        );
        let answered = event(
            EventKind::InteractionResolved,
            json!({"status":"answered","source":"daemon"}),
        );
        assert_eq!(
            resolved_line(&answered).as_deref(),
            Some("4 interaction.resolved answered via daemon")
        );
        let expired = event(EventKind::ApprovalResolved, json!({"outcome":"timeout"}));
        assert_eq!(
            resolved_line(&expired).as_deref(),
            Some("4 approval.resolved timeout")
        );
    }
}
