use std::sync::Arc;
use std::time::{Duration, Instant};

use indexmap::IndexMap;
use lazyhand_format::{PromptInputValue, PromptTemplate, RenderedPrompt};
use lazyhand_providers::{
    AgentCompletion, AgentMessage, AgentRole, CallContext, ProviderError, TurnFinish, Usage,
    build_questions_json_schema, ensure_json_schema, parse_chat_structured_answers,
    parse_validated_json,
};
use lazyhand_telemetry::{EventKind, SpanStatus, redact_json_value};
use mlua::{Lua, LuaSerdeExt, Table, Value as LuaValue};
use serde_json::{Value as JsonValue, json};

mod allow;
mod bridge;
mod cli;
mod dispatch;
mod tools;

use allow::resolve_allow;
use dispatch::{dispatch_tool, record_tool_step, tool_outcome};
use tools::tool_definitions;

use crate::capabilities::fault::{Fault, KIND_LIMIT};
use crate::capabilities::prompt::{self, AgentBrief, estimate_text};
use crate::capabilities::{CapabilityCx, SensitiveValue};
#[cfg(test)]
use crate::engine::RunMode;
use crate::engine::execution::resolve_provider_alias;

const AGENT_SYSTEM_OPENER: &str = "You are an agent running inside a Lazyhand workflow. You can act only through the tools listed below, within the grants and budgets shown; there is no other network, file, or shell access.";
const TRUNCATED_EXCERPT_CHARS: usize = 2_000;

pub(super) enum ToolFailure {
    Message(String),
    Value(JsonValue),
}

impl From<String> for ToolFailure {
    fn from(message: String) -> Self {
        ToolFailure::Message(message)
    }
}

struct ApprovalTagGuard {
    policy: Arc<lazyhand_policy::PolicyEngine>,
    previous: Option<String>,
}

impl Drop for ApprovalTagGuard {
    fn drop(&mut self) {
        self.policy.replace_approval_tag(self.previous.take());
    }
}

pub(crate) fn install_agent(lua: &Lua, cx: Arc<CapabilityCx>) -> mlua::Result<()> {
    let agent = lua.create_table()?;
    let cx_run = Arc::clone(&cx);
    agent.set(
        "run",
        lua.create_async_function(move |lua, (prompt_id, opts): (String, Option<Table>)| {
            let cx = Arc::clone(&cx_run);
            async move { run_agent(&lua, &cx, &prompt_id, opts).await }
        })?,
    )?;
    lua.globals().set("agent", agent)
}

pub(super) struct Limits {
    pub(super) max_steps: u32,
    pub(super) max_tokens: u64,
    pub(super) max_output_tokens: u64,
    pub(super) max_context_tokens: u64,
    pub(super) timeout_ms: u64,
}

#[derive(Default, serde::Serialize)]
struct TurnBudget {
    remaining: u64,
    estimated_input: u64,
    completion_cap: u64,
    estimated_unreported: u64,
    overrun: u64,
}

async fn run_agent(
    lua: &Lua,
    cx: &CapabilityCx,
    prompt_id: &str,
    opts: Option<Table>,
) -> mlua::Result<Table> {
    let tpl = cx
        .pkg
        .prompts
        .get(prompt_id)
        .ok_or_else(|| mlua::Error::RuntimeError(format!("unknown prompt `{prompt_id}`")))?;
    let schema = output_schema(tpl).map_err(runtime)?;
    let provider_alias = provider_alias(cx, prompt_id, opts.as_ref())?;
    if let Ok(provider) = cx.providers.get(&provider_alias) {
        if crate::process::isolation::is_restricted(cx) {
            crate::process::isolation::ensure_cli_provider_allowed(
                &provider_alias,
                provider.as_ref(),
                "agent.run",
            )
            .map_err(runtime)?;
        }
        cx.check_model_host(provider.as_ref()).map_err(runtime)?;
    }
    let limits = resolve_limits(cx, opts.as_ref(), &provider_alias).await?;
    let allow = resolve_allow(lua, cx, opts.as_ref())?;
    let inputs = extract_inputs(lua, opts.as_ref(), cx)?;
    let context = extract_context(lua, opts.as_ref(), cx)?;

    let rendered = tpl
        .render(&inputs)
        .map_err(|err| runtime(err.to_string()))?;
    for value in &rendered.sensitive_values {
        cx.trace.redactor().register_sensitive(value);
    }

    let previous = cx.policy.replace_approval_tag(Some(prompt_id.to_string()));
    let _tag = ApprovalTagGuard {
        policy: Arc::clone(&cx.policy),
        previous,
    };

    let mut span = cx.trace.start_span(
        "lazyhand.agent",
        std::collections::BTreeMap::from([
            ("prompt.name".into(), json!(prompt_id)),
            ("prompt.hash".into(), json!(tpl.hash)),
            ("provider.alias".into(), json!(provider_alias)),
            ("allow".into(), json!(allow.names)),
            ("max_steps".into(), json!(limits.max_steps)),
            ("max_tokens".into(), json!(limits.max_tokens)),
            ("max_output_tokens".into(), json!(limits.max_output_tokens)),
            (
                "max_context_tokens".into(),
                json!(limits.max_context_tokens),
            ),
            (
                "inputs".into(),
                serde_json::to_value(&rendered.sanitized_inputs).unwrap_or(JsonValue::Null),
            ),
            ("context".into(), context.clone().unwrap_or(JsonValue::Null)),
        ]),
    );

    let mut turns_used = 0;
    span.set_attr("turns_used", json!(turns_used));
    let provider = match cx.providers.get(&provider_alias) {
        Ok(provider) => provider,
        Err(err) => {
            span.set_status(SpanStatus::Error);
            span.finish();
            return Err(runtime(err.to_string()));
        }
    };
    let cli = provider.cli_agent();
    let backend = provider.as_agent();
    if cli.is_none() && backend.is_none() {
        span.set_status(SpanStatus::Error);
        span.finish();
        return Err(runtime(format!(
            "provider `{provider_alias}` does not support agent tool calling"
        )));
    }

    let channel = cx
        .approval_channel
        .as_ref()
        .map(|ch| ch.id().to_string())
        .unwrap_or_else(|| cx.policy.default_channel_name().to_string());
    let model = cli
        .as_ref()
        .map(|cli| cli.model.clone())
        .or_else(|| backend.map(|backend| backend.model().to_string()))
        .unwrap_or_default();
    let utc_date = prompt::utc_date();
    let workflows = if allow.names.iter().any(|name| name == "workflow.run") {
        prompt::callable_workflows(
            cx.workspace.as_ref(),
            &cx.pkg.manifest.name,
            &cx.effective.grants,
        )
    } else {
        Vec::new()
    };
    let providers = if allow.names.iter().any(|name| name == "judge") {
        if cx.effective.providers.allow.is_empty() {
            cx.effective.providers.default.clone().into_iter().collect()
        } else {
            cx.effective.providers.allow.clone()
        }
    } else {
        Vec::new()
    };
    let brief = |fuller| AgentBrief {
        workflow: &cx.pkg.manifest.name,
        workflow_version: &cx.pkg.manifest.version,
        runtime_version: env!("CARGO_PKG_VERSION"),
        utc_date: &utc_date,
        model: &model,
        os_name: std::env::consts::OS,
        prompt: prompt_id,
        allow: &allow.names,
        grants: &cx.effective.grants,
        rules: &cx.effective.approvals.rules,
        channel: &channel,
        providers: &providers,
        judge_calls: cx.effective.limits.max_judge_calls,
        steps: limits.max_steps,
        tokens: limits.max_tokens,
        timeout_ms: limits.timeout_ms,
        depth_left: cx.max_depth.saturating_sub(cx.depth),
        folders: &cx.effective.limits.folders,
        hosts: &cx.effective.limits.hosts,
        workflows: &workflows,
        fuller,
    };
    let run_dir = cx
        .execution
        .as_ref()
        .map(|execution| execution.run_dir.display().to_string());
    let project = cx
        .execution
        .as_ref()
        .zip(run_dir.as_deref())
        .map(|(execution, run_dir)| prompt::ProjectSemantics {
            run_dir,
            source: cx.pkg.root.as_str(),
            restricted: execution.restricted,
            authoring: execution.authoring,
        });
    let fuller_text = prompt::render_agent_brief_with_project(&brief(true), project.as_ref());
    let compact_text = prompt::render_agent_brief_with_project(&brief(false), project.as_ref());
    let used = rendered_tokens(&rendered, &schema)
        + estimate_text(
            &context
                .as_ref()
                .map(|value| value.to_string())
                .unwrap_or_default(),
        );
    let fuller = prompt::use_fuller_block(
        limits.max_context_tokens,
        used,
        limits.max_output_tokens,
        &fuller_text,
    );
    let block = if fuller { fuller_text } else { compact_text };
    let mut messages = initial_messages(&rendered, &schema, context.as_ref(), &block);
    let system_chars = messages
        .first()
        .map(|m| m.content.chars().count())
        .unwrap_or(0);
    let user_chars = messages
        .get(1)
        .map(|m| m.content.chars().count())
        .unwrap_or(0);
    span.set_attr("prompt.system_chars", json!(system_chars));
    span.set_attr("prompt.user_chars", json!(user_chars));
    span.set_attr("prompt.chars", json!(system_chars + user_chars));
    span.set_attr(
        "prompt.estimated_tokens",
        json!(estimate_messages(&messages)),
    );
    span.set_attr("prompt.fuller", json!(fuller));
    let mut steps = Vec::new();
    let mut usage = Usage {
        input_tokens: Some(0),
        output_tokens: Some(0),
        ..Default::default()
    };
    span.set_attr("usage", json!(usage));
    let mut artifact = JsonValue::Null;
    let mut stop_reason = "max_steps".to_string();
    let mut compacted = false;
    let mut repairs = 0u32;
    let mut last_validation_err: Option<String> = None;
    let mut budget = TurnBudget::default();
    let mut truncated_turn: Option<JsonValue> = None;
    let deadline = Instant::now() + Duration::from_millis(limits.timeout_ms);
    let tools = tool_definitions(&allow.names);
    let tool_tokens = if tools.is_empty() {
        0
    } else {
        estimate_text(&json!(tools).to_string())
    };

    if let Some(mocks) = &cx.test_mocks {
        mocks.calls.lock().unwrap().agent += 1;
        mocks.record(
            cx.trace.redactor(),
            crate::capabilities::CallRecord {
                capability: "agent".into(),
                prompt: Some(prompt_id.to_string()),
                inputs: Some(
                    serde_json::to_value(&rendered.sanitized_inputs).unwrap_or(JsonValue::Null),
                ),
                ..Default::default()
            },
        );
    }

    if let Some(cli) = cli.as_ref() {
        let system = messages
            .first()
            .map(|message| message.content.clone())
            .unwrap_or_default();
        let user = messages
            .get(1)
            .map(|message| message.content.clone())
            .unwrap_or_else(|| "Begin.".into());
        match cli::run_cli_agent(cli::CliRun {
            lua,
            cx,
            provider_alias: &provider_alias,
            prompt_id,
            allow: &allow,
            limits: &limits,
            tools: &tools,
            system: &system,
            user: &user,
            schema: &schema,
            cli,
            deadline,
        })
        .await
        {
            Ok(outcome) => match cli::finish_cli_outcome(tpl, outcome, cx.trace.redactor()) {
                Ok(finished) => {
                    steps = finished.steps;
                    usage = finished.usage;
                    turns_used = finished.turns_used;
                    span.set_attr("turns_used", json!(turns_used));
                    span.set_attr("usage", json!(usage));
                    stop_reason = finished.stop_reason;
                    artifact = finished.artifact;
                    last_validation_err = finished.validation_error;
                    if stop_reason == "cancelled" {
                        span.set_status(SpanStatus::Cancelled);
                    } else if let Some(err) = &last_validation_err {
                        span.set_attr("validation_error", json!(err));
                        span.set_status(SpanStatus::Error);
                    }
                }
                Err(err) => {
                    span.set_attr("steps", json!(err.steps));
                    span.set_status(SpanStatus::Error);
                    span.finish();
                    return Err(runtime(err.message));
                }
            },
            Err(err) => {
                let redacted = cx.trace.redactor().redact(&err);
                span.set_attr("steps", json!(steps));
                span.set_status(SpanStatus::Error);
                span.finish();
                return Err(runtime(redacted));
            }
        }
    }

    for step in 0..limits.max_steps {
        if cli.is_some() {
            break;
        }
        if cx.cancel.is_cancelled() {
            stop_reason = "cancelled".into();
            span.set_status(SpanStatus::Cancelled);
            break;
        }
        if Instant::now() >= deadline {
            stop_reason = "timeout".into();
            break;
        }
        if compact_messages(&mut messages, limits.max_context_tokens) {
            compacted = true;
        }
        budget.remaining = limits
            .max_tokens
            .saturating_sub(token_total(&usage))
            .saturating_sub(budget.estimated_unreported);
        budget.estimated_input = estimate_messages(&messages).saturating_add(tool_tokens);
        budget.completion_cap = limits
            .max_output_tokens
            .min(budget.remaining.saturating_sub(budget.estimated_input));
        if budget.completion_cap == 0 {
            stop_reason = "max_tokens".into();
            break;
        }
        let call_cx = CallContext {
            cancel: cx.cancel.clone(),
            redactor: cx.trace.redactor().clone(),
        };
        let trace = cx.trace.clone();
        let progress = |bytes: usize| {
            trace.emit(
                EventKind::AgentProgress,
                json!({"prompt": prompt_id, "kind": "generation", "bytes": bytes}),
            )
        };
        let completion = backend.expect("agent backend").complete_with_progress(
            AgentCompletion {
                prompt_name: prompt_id.to_string(),
                messages: messages.clone(),
                tools: tools.clone(),
                max_tokens: Some(budget.completion_cap),
            },
            &call_cx,
            &progress,
        );
        let reply = match tokio::time::timeout_at(deadline.into(), completion).await {
            Ok(reply) => reply,
            Err(_) => {
                stop_reason = "timeout".into();
                break;
            }
        };
        let reported = match &reply {
            Ok(turn) => Some(&turn.usage),
            Err(ProviderError::WithUsage { usage, .. }) => Some(usage),
            Err(_) => None,
        };
        if let Some(reported) = reported {
            usage.add_turn(reported, turns_used);
            budget.overrun = token_total(&usage).saturating_sub(limits.max_tokens);
            turns_used += 1;
            span.set_attr("turns_used", json!(turns_used));
            span.set_attr("usage", json!(usage));
            cx.trace.emit(
                EventKind::AgentTurn,
                json!({
                    "turn": turns_used,
                    "prompt": prompt_id,
                    "provider": provider_alias,
                    "model": reply.as_ref().map_or(model.as_str(), |turn| turn.model.as_str()),
                    "finish": reply.as_ref().map(|turn| json!(turn.finish)).unwrap_or(json!("error")),
                    "tool_calls": reply.as_ref().map_or(0, |turn| turn.message.tool_calls.len()),
                    "text": reply.as_ref().ok().map(|turn| cx.trace.redactor().redact(&turn.message.content)).unwrap_or_default(),
                    "reasoning": reply.as_ref().ok().and_then(|turn| turn.reasoning.as_deref()).map(|text| cx.trace.redactor().redact(text)),
                }),
            );
            if let Ok(turn) = &reply {
                if let Some(reasoning) = turn.reasoning.as_deref().filter(|text| !text.is_empty()) {
                    cx.trace.emit(
                        EventKind::AgentProgress,
                        json!({
                            "prompt": prompt_id,
                            "kind": "thinking",
                            "text": cx.trace.redactor().redact(reasoning),
                        }),
                    );
                }
                if !turn.message.content.is_empty() {
                    cx.trace.emit(
                        EventKind::AgentProgress,
                        json!({
                            "prompt": prompt_id,
                            "kind": "text",
                            "text": cx.trace.redactor().redact(&turn.message.content),
                        }),
                    );
                }
                for call in &turn.message.tool_calls {
                    cx.trace.emit(
                        EventKind::AgentProgress,
                        json!({
                            "prompt": prompt_id,
                            "kind": "tool",
                            "text": call.name,
                            "arguments": redact_json_value(cx.trace.redactor(), call.arguments.clone()),
                        }),
                    );
                }
            }
            cx.trace.emit(EventKind::UsageUpdated, json!(reported));
        }
        let turn = match reply {
            Ok(turn) => {
                if turn.usage.input_tokens.is_none() {
                    budget.estimated_unreported = budget
                        .estimated_unreported
                        .saturating_add(budget.estimated_input);
                }
                if turn.usage.output_tokens.is_none() {
                    let reasoning = turn
                        .usage
                        .reasoning_tokens
                        .unwrap_or_else(|| turn.reasoning.as_deref().map_or(0, estimate_text));
                    budget.estimated_unreported = budget
                        .estimated_unreported
                        .saturating_add(message_tokens(&turn.message))
                        .saturating_add(reasoning);
                }
                last_validation_err = None;
                turn
            }
            Err(err) => {
                let redacted = cx.trace.redactor().redact(&err.to_string());
                span.set_attr("token_budget", json!(budget));
                span.set_attr("steps", json!(steps));
                span.set_status(SpanStatus::Error);
                if let Some(val_err) = last_validation_err {
                    span.set_attr("validation_error", json!(val_err));
                    return Err(runtime(format!(
                        "{val_err} (repair turn failed: {redacted})"
                    )));
                }
                return Err(runtime(redacted));
            }
        };
        match turn.finish {
            TurnFinish::ToolCalls if !turn.message.tool_calls.is_empty() => {
                messages.push(turn.message.clone());
                for call in &turn.message.tool_calls {
                    if cx.cancel.is_cancelled() || Instant::now() >= deadline {
                        break;
                    }
                    let outcome = dispatch_tool(lua, cx, &provider_alias, &allow, call).await;
                    let (ok, result) = tool_outcome(outcome);
                    record_tool_step(
                        &mut steps,
                        cx.trace.redactor(),
                        &call.name,
                        &call.arguments,
                        ok,
                        &result,
                    );
                    messages.push(AgentMessage::tool(
                        &call.id,
                        &call.name,
                        serde_json::to_string(&result).unwrap_or_else(|_| "{}".into()),
                    ));
                }
            }
            TurnFinish::Length => {
                stop_reason = "max_tokens".into();
                truncated_turn = Some(truncated_turn_summary(
                    &turn,
                    budget.completion_cap,
                    cx.trace.redactor(),
                ));
                break;
            }
            TurnFinish::Stop | TurnFinish::ToolCalls => {
                match validate_artifact(tpl, &turn.message.content) {
                    Ok(value) => {
                        artifact = value;
                        stop_reason = "finished".into();
                        break;
                    }
                    Err(err) if repairs < 1 && step + 1 < limits.max_steps => {
                        repairs += 1;
                        messages.push(turn.message);
                        messages.push(AgentMessage::user(format!(
                            "The output failed schema validation: {err}. Reply with only a JSON object that matches the schema."
                        )));
                        last_validation_err = Some(err);
                    }
                    Err(err) => {
                        last_validation_err = Some(err.clone());
                        stop_reason = "invalid_output".into();
                        span.set_attr("validation_error", json!(err));
                        span.set_status(SpanStatus::Error);
                        break;
                    }
                }
            }
        }
        if budget.overrun > 0 {
            stop_reason = "max_tokens".into();
            break;
        }
    }

    let limit_message = limit_stop_message(prompt_id, &stop_reason, &limits, &usage, &budget);
    if stop_reason == "cancelled" {
        span.set_status(SpanStatus::Cancelled);
    } else if limit_message.is_some() {
        span.set_status(SpanStatus::Error);
    }
    span.set_attr("stop_reason", json!(stop_reason));
    span.set_attr("token_budget", json!(budget));
    span.set_attr("artifact", artifact.clone());
    span.set_attr("steps", json!(steps));
    span.set_attr("context.compacted", json!(compacted));
    if let Some(summary) = truncated_turn {
        span.set_attr("truncated_turn", summary);
    }
    let span_id = span.span_id().to_string();
    span.finish();

    if let Some(message) = limit_message {
        let redactor = cx.trace.redactor();
        return Err(cx.fail(Fault {
            target: Some(prompt_id.to_string()),
            span_id: Some(span_id),
            run_id: Some(cx.run_id.clone()),
            stop_reason: Some(stop_reason),
            steps: Some(redact_json_value(redactor, json!(steps))),
            usage: Some(redact_json_value(
                redactor,
                serde_json::to_value(&usage).unwrap_or(JsonValue::Null),
            )),
            artifact: Some(redact_json_value(redactor, artifact)),
            token_budget: Some(redact_json_value(
                redactor,
                serde_json::to_value(&budget).unwrap_or(JsonValue::Null),
            )),
            ..Fault::bare(KIND_LIMIT, message)
        }));
    }

    let out = lua.create_table()?;
    out.set("artifact", lua.to_value(&artifact)?)?;
    out.set("steps", lua.to_value(&steps)?)?;
    out.set("turns_used", turns_used)?;
    out.set("usage", lua.to_value(&usage)?)?;
    if stop_reason == "invalid_output"
        && let Some(err) = &last_validation_err
    {
        out.set("validation_error", cx.trace.redactor().redact(err))?;
    }
    out.set("stop_reason", stop_reason)?;
    Ok(out)
}
fn truncated_turn_summary(
    turn: &lazyhand_providers::AgentTurn,
    cap: u64,
    redactor: &lazyhand_secrets::Redactor,
) -> JsonValue {
    let mut obj = serde_json::Map::new();
    obj.insert("cap".into(), json!(cap));
    let content_chars = turn.message.content.chars().count();
    obj.insert("content_chars".into(), json!(content_chars));
    if content_chars > 0 {
        let redacted = redactor.redact(&turn.message.content);
        obj.insert(
            "content_tail".into(),
            json!(tail_excerpt(&redacted, TRUNCATED_EXCERPT_CHARS)),
        );
    }
    if let Some(reasoning) = turn.reasoning.as_deref().filter(|s| !s.is_empty()) {
        obj.insert("reasoning_chars".into(), json!(reasoning.chars().count()));
        let redacted = redactor.redact(reasoning);
        obj.insert(
            "reasoning_tail".into(),
            json!(tail_excerpt(&redacted, TRUNCATED_EXCERPT_CHARS)),
        );
    }
    if !turn.message.tool_calls.is_empty() {
        let calls: Vec<JsonValue> = turn
            .message
            .tool_calls
            .iter()
            .map(|call| {
                let args_chars = match &call.arguments {
                    JsonValue::String(raw) => raw.chars().count(),
                    other => other.to_string().chars().count(),
                };
                json!({
                    "name": call.name,
                    "arguments_chars": args_chars,
                })
            })
            .collect();
        obj.insert("tool_calls".into(), JsonValue::Array(calls));
    }
    if let Some(ot) = turn.usage.output_tokens {
        obj.insert("output_tokens".into(), json!(ot));
    }
    if let Some(rt) = turn.usage.reasoning_tokens {
        obj.insert("reasoning_tokens".into(), json!(rt));
    }
    JsonValue::Object(obj)
}

fn tail_excerpt(text: &str, max_chars: usize) -> String {
    let total = text.chars().count();
    if total <= max_chars {
        return text.to_string();
    }
    let tail: String = text.chars().skip(total - max_chars).collect();
    format!("...{tail}")
}

fn limit_stop_message(
    prompt_id: &str,
    stop_reason: &str,
    limits: &Limits,
    usage: &Usage,
    budget: &TurnBudget,
) -> Option<String> {
    let used = token_total(usage);
    let cap = budget.completion_cap;
    match stop_reason {
        "max_steps" => Some(format!(
            "agent `{prompt_id}` hit max_steps ({}) after {used} tokens without a result; raise `max_steps` in agent.run or `limits.max_agent_steps` in manifest.yaml",
            limits.max_steps
        )),
        "max_tokens" if budget.overrun > 0 => Some(format!(
            "agent `{prompt_id}` exceeded max_tokens ({}): provider reported {used} tokens, {} over budget (last turn: {} estimated input tokens, {cap} output cap)",
            limits.max_tokens, budget.overrun, budget.estimated_input
        )),
        "max_tokens" if cap >= limits.max_output_tokens => Some(format!(
            "agent `{prompt_id}` hit the {cap}-token output cap for one turn (max_output_tokens {}, {used} of max_tokens {} used) without a result; raise `limits.max_output_tokens` in manifest.yaml or max_output_tokens in the provider config",
            limits.max_output_tokens, limits.max_tokens
        )),
        "max_tokens" if cap == 0 => Some(format!(
            "agent `{prompt_id}` hit max_tokens ({}) before dispatch: {} estimated input tokens leave no room for output with {} tokens remaining; reduce input or raise `max_tokens` in agent.run or `limits.max_agent_tokens` in manifest.yaml",
            limits.max_tokens, budget.estimated_input, budget.remaining
        )),
        "max_tokens" => Some(format!(
            "agent `{prompt_id}` hit max_tokens ({}) with {used} tokens used and no result (last turn: {} estimated input tokens, {cap} output cap); raise `max_tokens` in agent.run or `limits.max_agent_tokens` in manifest.yaml",
            limits.max_tokens, budget.estimated_input
        )),
        _ => None,
    }
}

fn rendered_tokens(rendered: &RenderedPrompt, schema: &JsonValue) -> u64 {
    let body = if rendered.system.is_some() || rendered.user.is_some() {
        format!(
            "{}{}",
            rendered.system.as_deref().unwrap_or(""),
            rendered.user.as_deref().unwrap_or("")
        )
    } else {
        rendered.text.clone()
    };
    let schema = serde_json::to_string(schema).unwrap_or_default();
    estimate_text(AGENT_SYSTEM_OPENER) + estimate_text(&body) + estimate_text(&schema)
}

fn initial_messages(
    rendered: &RenderedPrompt,
    schema: &JsonValue,
    context: Option<&JsonValue>,
    block: &str,
) -> Vec<AgentMessage> {
    let mut system = String::from(AGENT_SYSTEM_OPENER);
    let prompt_system = if rendered.system.is_some() || rendered.user.is_some() {
        rendered.system.clone().unwrap_or_default()
    } else {
        rendered.text.clone()
    };
    if !prompt_system.is_empty() {
        system.push_str("\n\n");
        system.push_str(&prompt_system);
    }
    if !block.is_empty() {
        system.push_str("\n\n");
        system.push_str(block);
    }
    system.push_str(
        "\n\nWhen you are finished, reply with one JSON object matching this schema and no other text:\n",
    );
    system.push_str(&serde_json::to_string(schema).unwrap_or_else(|_| "{}".into()));
    let mut user = if rendered.system.is_some() || rendered.user.is_some() {
        rendered
            .user
            .clone()
            .filter(|text| !text.trim().is_empty())
            .unwrap_or_else(|| "Begin.".into())
    } else {
        match context {
            Some(value) => format!("Caller context:\n{value}"),
            None => "Begin.".into(),
        }
    };
    if (rendered.system.is_some() || rendered.user.is_some())
        && let Some(value) = context
    {
        user = format!("{user}\n\nCaller context:\n{value}");
    }
    vec![AgentMessage::system(system), AgentMessage::user(user)]
}

fn output_schema(tpl: &PromptTemplate) -> Result<JsonValue, String> {
    if let Some(schema) = &tpl.meta.output {
        ensure_json_schema(schema).map_err(|err| err.to_string())?;
        return Ok(schema.clone());
    }
    if tpl.meta.questions.is_empty() {
        return Err(format!(
            "prompt `{}` declares neither questions nor an output schema",
            tpl.meta.name
        ));
    }
    Ok(build_questions_json_schema(&tpl.meta.questions))
}

pub(super) fn validate_artifact(tpl: &PromptTemplate, raw: &str) -> Result<JsonValue, String> {
    if let Some(schema) = &tpl.meta.output {
        return parse_validated_json(raw, schema).map_err(|err| err.to_string());
    }
    let schema = build_questions_json_schema(&tpl.meta.questions);
    parse_chat_structured_answers("agent", raw, &tpl.meta.questions, &schema)
        .map(|(_, value)| value)
        .map_err(|err| err.to_string())
}

async fn resolve_limits(
    cx: &CapabilityCx,
    opts: Option<&Table>,
    provider_alias: &str,
) -> mlua::Result<Limits> {
    let ceiling = &cx.effective.limits;
    let timeout_ceiling = u64::try_from(ceiling.timeout.0.as_millis()).unwrap_or(u64::MAX);
    let caps = match cx.providers.get(provider_alias) {
        Ok(provider) => provider.resolved_capabilities().await,
        Err(err) => return Err(runtime(err.to_string())),
    };
    Ok(Limits {
        max_steps: narrow_u64(
            "max_steps",
            u64::from(ceiling.max_agent_steps),
            optional_u64(opts, "max_steps")?,
        )
        .map_err(runtime)? as u32,
        max_tokens: narrow_u64(
            "max_tokens",
            ceiling.max_agent_tokens,
            optional_u64(opts, "max_tokens")?,
        )
        .map_err(runtime)?,
        max_output_tokens: narrow_with_provider(
            "max_output_tokens",
            ceiling.max_output_tokens,
            caps.max_output_tokens,
            optional_u64(opts, "max_output_tokens")?,
        )
        .map_err(runtime)?,
        max_context_tokens: narrow_with_provider(
            "max_context_tokens",
            ceiling.max_context_tokens,
            caps.context_tokens(),
            optional_u64(opts, "max_context_tokens")?,
        )
        .map_err(runtime)?,
        timeout_ms: narrow_u64(
            "timeout_ms",
            timeout_ceiling,
            optional_u64(opts, "timeout_ms")?,
        )
        .map_err(runtime)?,
    })
}

fn narrow_with_provider(
    name: &str,
    ceiling: u64,
    provider: Option<u64>,
    requested: Option<u64>,
) -> Result<u64, String> {
    let capped = match provider {
        Some(cap) => ceiling.min(cap),
        None => ceiling,
    };
    narrow_u64(name, capped, requested)
}

fn narrow_u64(name: &str, ceiling: u64, requested: Option<u64>) -> Result<u64, String> {
    match requested {
        None => Ok(ceiling),
        Some(value) if value <= ceiling => Ok(value),
        Some(value) => Err(format!(
            "agent.run {name} {value} widens the configured limit {ceiling}"
        )),
    }
}

fn optional_u64(opts: Option<&Table>, key: &str) -> mlua::Result<Option<u64>> {
    let Some(opts) = opts else {
        return Ok(None);
    };
    opts.get(key)
}
fn provider_alias(
    cx: &CapabilityCx,
    prompt_id: &str,
    opts: Option<&Table>,
) -> mlua::Result<String> {
    let from_opts = match opts {
        Some(opts) => opts.get::<Option<String>>("provider")?,
        None => None,
    };
    resolve_provider_alias(
        cx.execution.as_deref(),
        prompt_id,
        from_opts,
        cx.provider_override.as_deref(),
        cx.effective.providers.default.as_deref(),
        &cx.effective.providers.allow,
        cx.mode,
    )
    .map_err(runtime)
}

fn extract_inputs(
    lua: &Lua,
    opts: Option<&Table>,
    cx: &CapabilityCx,
) -> mlua::Result<IndexMap<String, PromptInputValue>> {
    let mut inputs = IndexMap::new();
    let Some(opts) = opts else {
        return Ok(inputs);
    };
    let Some(table) = opts.get::<Option<Table>>("inputs")? else {
        return Ok(inputs);
    };
    for pair in table.pairs::<String, LuaValue>() {
        let (key, value) = pair?;
        match value {
            LuaValue::UserData(ud) => {
                if let Ok(sensitive) = ud.borrow::<SensitiveValue>() {
                    inputs.insert(key, PromptInputValue::sensitive(json!(sensitive.0)));
                } else {
                    return Err(runtime(format!(
                        "unsupported userdata in agent input `{key}`"
                    )));
                }
            }
            other => {
                let value: JsonValue = lua.from_value(other)?;
                let tainted = value
                    .as_str()
                    .is_some_and(|text| cx.sensitive_input_values.contains(text));
                inputs.insert(
                    key,
                    PromptInputValue {
                        value,
                        sensitive: tainted,
                    },
                );
            }
        }
    }
    Ok(inputs)
}

fn extract_context(
    lua: &Lua,
    opts: Option<&Table>,
    cx: &CapabilityCx,
) -> mlua::Result<Option<JsonValue>> {
    let Some(opts) = opts else {
        return Ok(None);
    };
    match opts.get::<LuaValue>("context")? {
        LuaValue::Nil => Ok(None),
        LuaValue::UserData(ud) => {
            if let Ok(sensitive) = ud.borrow::<SensitiveValue>() {
                cx.trace.redactor().register_sensitive(&sensitive.0);
                Ok(Some(json!(sensitive.0)))
            } else {
                Err(runtime("agent.run context userdata must be sensitive(...)"))
            }
        }
        other => Ok(Some(lua.from_value(other)?)),
    }
}

pub(super) fn token_total(usage: &Usage) -> u64 {
    usage
        .input_tokens
        .unwrap_or(0)
        .saturating_add(usage.output_tokens.unwrap_or(0))
}

pub(super) fn runtime(message: impl Into<String>) -> mlua::Error {
    mlua::Error::RuntimeError(message.into())
}

pub(crate) fn estimate_messages(messages: &[AgentMessage]) -> u64 {
    messages.iter().map(message_tokens).sum()
}

fn message_tokens(message: &AgentMessage) -> u64 {
    let mut chars = message.content.chars().count();
    if let Some(name) = &message.name {
        chars += name.chars().count();
    }
    for call in &message.tool_calls {
        chars += call.name.chars().count();
        chars += call.arguments.to_string().chars().count();
    }
    let chars = chars as u64;
    if chars == 0 { 1 } else { chars.div_ceil(4) }
}

/// Drop the oldest middle turns once `messages` exceeds `limit` tokens.
/// The system prompt, the first user message, and the newest turns are kept.
/// Returns whether any message was dropped or truncated.
pub(crate) fn compact_messages(messages: &mut Vec<AgentMessage>, limit: u64) -> bool {
    if estimate_messages(messages) <= limit {
        return false;
    }
    let head = preserved_head(messages);
    let mut dropped = 0u32;
    while estimate_messages(messages) > limit && messages.len() > head + 1 {
        messages.remove(head);
        dropped += 1;
    }
    if dropped > 0 {
        messages.insert(
            head,
            AgentMessage::user(format!("[compacted {dropped} messages]")),
        );
    }
    let truncated = truncate_to_limit(messages, limit);
    dropped > 0 || truncated
}

fn preserved_head(messages: &[AgentMessage]) -> usize {
    let mut head = 0;
    while head < messages.len() && messages[head].role == AgentRole::System {
        head += 1;
    }
    if head < messages.len() && messages[head].role == AgentRole::User {
        head += 1;
    }
    head
}

fn truncate_to_limit(messages: &mut [AgentMessage], limit: u64) -> bool {
    let mut changed = false;
    let mut guard = 0;
    while estimate_messages(messages) > limit && guard < 64 {
        guard += 1;
        let Some(index) = shrink_index(messages) else {
            break;
        };
        shrink_message(&mut messages[index]);
        changed = true;
    }
    changed
}

fn shrink_index(messages: &[AgentMessage]) -> Option<usize> {
    let system_only = messages.len() == 1;
    messages
        .iter()
        .enumerate()
        .rev()
        .find_map(|(index, message)| {
            if index == 0 && message.role == AgentRole::System && !system_only {
                return None;
            }
            if message.content == "[truncated]" && message.tool_calls.is_empty() {
                return None;
            }
            Some(index)
        })
        .or_else(|| {
            messages
                .iter()
                .enumerate()
                .rev()
                .find_map(|(index, message)| {
                    (message.content != "[truncated]" || !message.tool_calls.is_empty())
                        .then_some(index)
                })
        })
}

fn shrink_message(message: &mut AgentMessage) {
    message.tool_calls.clear();
    let count = message.content.chars().count();
    if count <= 16 {
        message.content = "[truncated]".into();
        return;
    }
    let keep = count / 2;
    let chars: Vec<char> = message.content.chars().collect();
    let head = keep / 2;
    let tail = keep - head;
    let mut next: String = chars.iter().take(head).collect();
    next.push_str("\n[truncated]\n");
    if tail > 0 && chars.len() > tail {
        next.extend(chars.iter().skip(chars.len() - tail));
    }
    message.content = next;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(role: AgentRole, content: &str) -> AgentMessage {
        match role {
            AgentRole::System => AgentMessage::system(content),
            AgentRole::User => AgentMessage::user(content),
            AgentRole::Tool => AgentMessage::tool("1", "fs.read", content),
            AgentRole::Assistant => AgentMessage {
                role: AgentRole::Assistant,
                content: content.into(),
                name: None,
                tool_call_id: None,
                tool_calls: Vec::new(),
            },
        }
    }

    #[test]
    fn compaction_keeps_system_task_and_newest_tool_result() {
        let old = "OLD_RESULT_".repeat(80);
        let new = "NEW_RESULT_ok";
        let mut messages = vec![
            msg(AgentRole::System, "SYSTEM_PROMPT stay"),
            msg(AgentRole::User, "TASK_INPUT stay"),
            msg(AgentRole::Tool, &old),
            msg(AgentRole::Tool, new),
        ];
        let head = estimate_messages(&messages[..2]);
        let tail = estimate_messages(&messages[3..]);
        let marker = message_tokens(&AgentMessage::user("[compacted 1 messages]"));
        let limit = head + tail + marker + 4;
        let changed = compact_messages(&mut messages, limit);
        assert!(changed);
        let blob = messages
            .iter()
            .map(|message| message.content.clone())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(blob.contains("SYSTEM_PROMPT stay"), "{blob}");
        assert!(blob.contains("TASK_INPUT stay"), "{blob}");
        assert!(blob.contains("NEW_RESULT_ok"), "{blob}");
        assert!(blob.contains("[compacted 1 messages]"), "{blob}");
        assert!(!blob.contains("OLD_RESULT_"), "{blob}");

        let mut again = vec![
            msg(AgentRole::System, "SYSTEM_PROMPT stay"),
            msg(AgentRole::User, "TASK_INPUT stay"),
            msg(AgentRole::Tool, &old),
            msg(AgentRole::Tool, new),
        ];
        compact_messages(&mut again, limit);
        assert_eq!(messages, again);
        assert!(estimate_messages(&messages) <= limit);
    }

    #[test]
    fn token_limits_are_narrow_only() {
        let err = narrow_with_provider("max_context_tokens", 8_192, Some(1_024), Some(2_048))
            .unwrap_err();
        assert!(err.contains("widens"), "{err}");
        assert_eq!(
            narrow_with_provider("max_context_tokens", 8_192, Some(1_024), Some(512)).unwrap(),
            512
        );
        assert_eq!(
            narrow_with_provider("max_output_tokens", 32_768, Some(256), None).unwrap(),
            256
        );
        assert_eq!(
            narrow_with_provider("max_context_tokens", 8_192, None, None).unwrap(),
            8_192
        );
        assert_eq!(narrow_u64("max_tokens", 100, Some(40)).unwrap(), 40);
        assert!(narrow_u64("max_tokens", 100, Some(101)).is_err());
    }

    #[test]
    fn limit_stops_name_the_limit_that_was_hit() {
        let limits = Limits {
            max_steps: 8,
            max_tokens: 24_576,
            max_output_tokens: 4_096,
            max_context_tokens: 16_384,
            timeout_ms: 300_000,
        };
        let usage = Usage {
            input_tokens: Some(24_000),
            output_tokens: Some(600),
            ..Default::default()
        };
        let message = |reason, cap| {
            let budget = TurnBudget {
                completion_cap: cap,
                ..Default::default()
            };
            limit_stop_message("explore", reason, &limits, &usage, &budget)
        };
        let steps = message("max_steps", 0).unwrap();
        assert!(steps.contains("max_steps (8)"), "{steps}");
        let tokens = message("max_tokens", 0).unwrap();
        assert!(tokens.contains("max_tokens (24576)"), "{tokens}");
        let cap = message("max_tokens", 4_096).unwrap();
        assert!(cap.contains("max_output_tokens 4096"), "{cap}");
        let clamped = message("max_tokens", 175).unwrap();
        assert!(clamped.contains("max_tokens (24576)"), "{clamped}");
        for reason in ["finished", "invalid_output", "timeout", "cancelled"] {
            assert!(message(reason, 0).is_none());
        }
    }

    #[test]
    fn initial_messages_prepends_workflow_opener_before_prompt_system() {
        let rendered = RenderedPrompt {
            prompt_name: "p".into(),
            prompt_hash: "h".into(),
            text: "body".into(),
            system: Some("Prompt system instructions.".into()),
            user: Some("Do the thing.".into()),
            fixture_key_hash: "f".into(),
            sensitive_values: Vec::new(),
            sanitized_inputs: IndexMap::new(),
        };
        let messages = initial_messages(
            &rendered,
            &json!({"type":"object"}),
            None,
            "Tools:\n- fs.read",
        );
        let sys = &messages[0].content;
        let opener_pos = sys.find(AGENT_SYSTEM_OPENER).expect("opener");
        let prompt_pos = sys.find("Prompt system instructions.").expect("prompt");
        let brief_pos = sys.find("Tools:\n- fs.read").expect("brief");
        assert_eq!(opener_pos, 0);
        assert!(opener_pos < prompt_pos && prompt_pos < brief_pos);
    }

    #[test]
    fn agent_role_locks_provider_unless_authoring_and_preserves_fallback() {
        use std::collections::BTreeMap;
        use std::path::PathBuf;

        use crate::engine::ExecutionContext;

        let allow = vec!["openai".into(), "ollama".into()];
        let roles = BTreeMap::from([("developer".into(), "openai".into())]);
        let run_exec = ExecutionContext {
            run_dir: PathBuf::from("/tmp/project"),
            restricted: false,
            authoring: false,
            existing_workflow: None,
            provider_inventory: json!({}),
            roles: roles.clone(),
        };
        let auth_exec = ExecutionContext {
            authoring: true,
            ..run_exec.clone()
        };

        assert_eq!(
            resolve_provider_alias(
                Some(&run_exec),
                "developer",
                Some("ollama".into()),
                Some("ollama"),
                Some("ollama"),
                &allow,
                RunMode::Normal,
            )
            .unwrap(),
            "openai"
        );
        assert_eq!(
            resolve_provider_alias(
                Some(&run_exec),
                "reviewer",
                None,
                Some("ollama"),
                Some("openai"),
                &allow,
                RunMode::Normal,
            )
            .unwrap(),
            "ollama"
        );
        assert_eq!(
            resolve_provider_alias(
                Some(&auth_exec),
                "developer",
                None,
                Some("ollama"),
                Some("openai"),
                &allow,
                RunMode::Normal,
            )
            .unwrap(),
            "ollama"
        );

        let err = resolve_provider_alias(
            Some(&ExecutionContext {
                roles: BTreeMap::from([("developer".into(), "grok".into())]),
                ..run_exec.clone()
            }),
            "developer",
            None,
            None,
            Some("openai"),
            &allow,
            RunMode::Normal,
        )
        .unwrap_err();
        assert!(err.contains("not in allowed providers"), "{err}");

        assert_eq!(
            resolve_provider_alias(
                Some(&ExecutionContext {
                    roles: BTreeMap::from([("developer".into(), "grok".into())]),
                    ..run_exec
                }),
                "developer",
                None,
                None,
                Some("openai"),
                &allow,
                RunMode::Test,
            )
            .unwrap(),
            "grok"
        );
    }

    #[tokio::test]
    async fn runtime_hosts_restrict_agent_providers_before_credentials_or_inference() {
        use camino::Utf8Path;
        use lazyhand_format::WorkflowPackage;
        use lazyhand_providers::{ProviderRegistry, UserConfig};
        use lazyhand_secrets::MapSecretProvider;

        use crate::capabilities::TestMockState;
        use crate::engine::{RunOptions, RunStatus, Runtime};

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir(root.join("prompts")).unwrap();
        std::fs::write(
            root.join("prompts/dev.md"),
            "---\nname: dev\noutput: { type: object }\n---\nBuild.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("workflow.lua"),
            "function workflow.main() return agent.run('dev', {}) end\n",
        )
        .unwrap();
        let config: UserConfig = serde_json::from_value(json!({"providers": {
            "build": {"kind": "grok_build", "model": "grok-4.7"},
            "aws": {"kind": "bedrock", "model": "us.xai.grok-4.7", "region": "us-east-1",
                "role_arn": "arn:aws:iam::123456789012:role/Bedrock", "session_tags": {"team": "build"}}
        }})).unwrap();
        let secrets = Arc::new(MapSecretProvider::new());
        let runtime = Runtime::new(
            ProviderRegistry::from_user_config(&config, secrets.clone()),
            secrets,
        );
        for (alias, allowed, expected) in [
            ("build", "example.org", "no fixed endpoint"),
            (
                "aws",
                "example.org",
                "bedrock-runtime.us-east-1.amazonaws.com",
            ),
            (
                "aws",
                "bedrock-runtime.us-east-1.amazonaws.com",
                "sts.us-east-1.amazonaws.com",
            ),
        ] {
            std::fs::write(
                root.join("manifest.yaml"),
                format!("schema: lazyhand/1\nname: demo\nversion: 0.1.0\nproviders:\n  default: {alias}\nlimits:\n  limitRuntimeHosts: true\n  hosts: [{allowed}]\n"),
            ).unwrap();
            let pkg = WorkflowPackage::load(Utf8Path::from_path(root).unwrap()).unwrap();
            let mocks = Arc::new(TestMockState::default());
            let res = runtime
                .run(
                    &pkg,
                    RunOptions {
                        test_mocks: Some(mocks.clone()),
                        ..RunOptions::default()
                    },
                )
                .await
                .unwrap();
            assert_eq!(res.status, RunStatus::Error);
            let error = res.error.unwrap_or_default();
            assert!(
                error.contains("limitRuntimeHosts") && error.contains(expected),
                "{error}"
            );
            assert_eq!(mocks.calls.lock().unwrap().agent, 0);
        }
    }

    #[tokio::test]
    async fn restricted_cli_agent_refused_before_effects() {
        use std::collections::BTreeMap;

        use camino::Utf8Path;
        use lazyhand_format::WorkflowPackage;
        use lazyhand_providers::{GrokCliProvider, ProviderRegistry};
        use lazyhand_secrets::MapSecretProvider;

        use crate::capabilities::TestMockState;
        use crate::engine::{ExecutionContext, RunOptions, RunStatus, Runtime};

        let tmp = tempfile::tempdir().unwrap();
        let pkg_dir = tmp.path().join("pkg");
        let target_dir = tmp.path().join("target");
        std::fs::create_dir_all(pkg_dir.join("prompts")).unwrap();
        std::fs::create_dir_all(&target_dir).unwrap();
        std::fs::write(
            pkg_dir.join("manifest.yaml"),
            "schema: lazyhand/1\nname: demo\nversion: 0.1.0\nproviders:\n  default: grok\n",
        )
        .unwrap();
        std::fs::write(
            pkg_dir.join("workflow.lua"),
            "function workflow.main()\n  return agent.run('dev', {})\nend\n",
        )
        .unwrap();
        std::fs::write(
            pkg_dir.join("prompts").join("dev.md"),
            "---\nname: dev\noutput:\n  type: object\n---\nBuild.\n",
        )
        .unwrap();

        let pkg = WorkflowPackage::load(Utf8Path::from_path(&pkg_dir).unwrap()).unwrap();
        let mut providers = ProviderRegistry::new();
        providers.register(
            "grok",
            Arc::new(GrokCliProvider::new("grok", "/nonexistent/grok", "grok")),
        );
        let mocks = Arc::new(TestMockState::default());
        let exec = Arc::new(ExecutionContext {
            run_dir: target_dir,
            restricted: true,
            authoring: false,
            existing_workflow: None,
            provider_inventory: json!({}),
            roles: BTreeMap::new(),
        });
        let runtime = Runtime::new(providers, Arc::new(MapSecretProvider::new()));
        let res = runtime
            .run(
                &pkg,
                RunOptions {
                    execution: Some(exec),
                    test_mocks: Some(Arc::clone(&mocks)),
                    ..RunOptions::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(res.status, RunStatus::Error);
        let err = res.error.as_deref().unwrap_or("");
        assert!(
            err.contains("restricted runs do not support CLI model provider"),
            "{err}"
        );
        assert_eq!(mocks.calls.lock().unwrap().agent, 0);
    }
}
