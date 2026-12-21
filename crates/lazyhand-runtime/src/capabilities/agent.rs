use std::sync::Arc;
use std::time::{Duration, Instant};

use indexmap::IndexMap;
use lazyhand_format::{
    ActionKind, ApprovalRuleSpec, GrantDuration, GrantSpec, PromptInputValue, PromptTemplate,
    RenderedPrompt, RuleEffect, capability_doc, resolve_draft_file,
};
use lazyhand_policy::{Action, constrain_grants};
use lazyhand_providers::{
    AgentCompletion, AgentMessage, AgentRole, CallContext, ProviderError, ToolDefinition,
    TurnFinish, Usage, build_questions_json_schema, ensure_json_schema,
    parse_chat_structured_answers, parse_validated_json,
};
use lazyhand_telemetry::{EventKind, SpanStatus, redact_json_value};
use mlua::{Function, Lua, LuaSerdeExt, Table, Value as LuaValue};
use serde_json::{Value as JsonValue, json};

mod bridge;
mod cli;

use crate::capabilities::fault::{Fault, KIND_LIMIT};
use crate::capabilities::mcp::{self, McpFail, McpScope};
use crate::capabilities::prompt::{self, AgentBrief, estimate_text};
use crate::capabilities::{CapabilityCx, SensitiveValue, elevate_with_events};
use crate::engine::RunMode;

const AGENT_SYSTEM_OPENER: &str = "You are an agent running inside a Lazyhand harness. You can act only through the tools listed below, within the grants and budgets shown; there is no other network, file, or shell access.";
const TRUNCATED_EXCERPT_CHARS: usize = 2_000;

#[derive(Debug, PartialEq, Eq)]
struct AllowSet {
    names: Vec<String>,
    mcp: Option<McpScope>,
    narrowed: Option<NarrowedAllow>,
}

#[derive(Debug, PartialEq, Eq)]
struct NarrowedAllow {
    grants: Vec<GrantSpec>,
    asks: Vec<GrantSpec>,
}

enum ToolFailure {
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

struct Limits {
    max_steps: u32,
    max_tokens: u64,
    max_output_tokens: u64,
    max_context_tokens: u64,
    timeout_ms: u64,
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
    let provider_alias = provider_alias(cx, opts.as_ref())?;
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
    let harnesses = if allow.names.iter().any(|name| name == "harness.run") {
        prompt::callable_harnesses(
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
        harness: &cx.pkg.manifest.name,
        harness_version: &cx.pkg.manifest.version,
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
        harnesses: &harnesses,
        fuller,
    };
    let fuller_text = prompt::render_agent_brief(&brief(true));
    let compact_text = prompt::render_agent_brief(&brief(false));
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
            Ok(outcome) => {
                steps = outcome.steps;
                usage = outcome.usage;
                turns_used = outcome.turns_used;
                span.set_attr("turns_used", json!(turns_used));
                span.set_attr("usage", json!(usage));
                stop_reason = outcome.stop_reason;
                if stop_reason == "cancelled" {
                    span.set_status(SpanStatus::Cancelled);
                } else if stop_reason == "error" {
                    span.set_status(SpanStatus::Error);
                    span.set_attr("steps", json!(steps));
                    span.finish();
                    return Err(runtime(cx.trace.redactor().redact(&outcome.text)));
                } else {
                    let raw = outcome
                        .artifact_raw
                        .as_ref()
                        .map(JsonValue::to_string)
                        .unwrap_or(outcome.text);
                    match validate_artifact(tpl, &raw) {
                        Ok(value) => {
                            artifact = value;
                            stop_reason = "finished".into();
                        }
                        Err(err) => {
                            last_validation_err = Some(err.clone());
                            stop_reason = "invalid_output".into();
                            span.set_attr("validation_error", json!(err));
                            span.set_status(SpanStatus::Error);
                        }
                    }
                }
            }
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
        let reply = backend
            .expect("agent backend")
            .complete(
                AgentCompletion {
                    prompt_name: prompt_id.to_string(),
                    messages: messages.clone(),
                    tools: tools.clone(),
                    max_tokens: Some(budget.completion_cap),
                },
                &call_cx,
            )
            .await;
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
                }),
            );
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
                    let (ok, result) = match outcome {
                        Ok(value) => (true, value),
                        Err(ToolFailure::Message(err)) => (false, json!({ "error": err })),
                        Err(ToolFailure::Value(value)) => (false, value),
                    };
                    steps.push(json!({
                        "tool": call.name,
                        "arguments": call.arguments,
                        "ok": ok,
                        "result": result,
                    }));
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

fn validate_artifact(tpl: &PromptTemplate, raw: &str) -> Result<JsonValue, String> {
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

fn resolve_allow(lua: &Lua, cx: &CapabilityCx, opts: Option<&Table>) -> mlua::Result<AllowSet> {
    let Some(opts) = opts else {
        return Ok(AllowSet {
            names: Vec::new(),
            mcp: None,
            narrowed: None,
        });
    };
    let listed = match opts.get::<LuaValue>("allow")? {
        LuaValue::Nil => {
            return Ok(AllowSet {
                names: Vec::new(),
                mcp: None,
                narrowed: None,
            });
        }
        LuaValue::Table(table) => table,
        _ => {
            return Err(runtime(
                "agent.run allow must be a list of capability names or grants",
            ));
        }
    };
    let mut strings = Vec::new();
    let mut grants = Vec::new();
    for item in listed.sequence_values::<LuaValue>() {
        match item? {
            LuaValue::String(text) => strings.push(text.to_str()?.to_string()),
            LuaValue::Table(grant) => {
                let parsed = lua
                    .from_value::<GrantSpec>(LuaValue::Table(grant))
                    .map_err(|err| runtime(format!("invalid agent.run allow grant: {err}")))?;
                grants.push(parsed);
            }
            _ => {
                return Err(runtime(
                    "agent.run allow entries must be capability names or grants",
                ));
            }
        }
    }
    let mut allow = expand_allow(&strings).map_err(runtime)?;
    for grant in &grants {
        push_unique(
            &mut allow.names,
            grant_tool_name(grant.action).map_err(runtime)?,
        );
    }
    if !grants.is_empty() {
        allow.narrowed = Some(narrow_allow(cx, &grants).map_err(runtime)?);
    }
    if let Some(scope) = &allow.mcp {
        for selector in &scope.entries {
            mcp::selector_within_policy(cx, selector).map_err(runtime)?;
        }
    }
    for name in &allow.names {
        if name == "mcp.search" || name == "mcp.call" || name.starts_with("mcp.") {
            continue;
        }
        let kind = tool_kind(name).expect("expand_allow only returns known tools");
        if !cx.policy.permits_action_kind(kind) {
            return Err(runtime(format!(
                "agent allow `{name}` widens the parent policy"
            )));
        }
    }
    Ok(allow)
}

fn expand_allow(listed: &[String]) -> Result<AllowSet, String> {
    let mut names = Vec::new();
    let mut selectors = Vec::new();
    for item in listed {
        match item.as_str() {
            "fs.*" => {
                for name in ["fs.read", "fs.write", "fs.list", "fs.exists"] {
                    push_unique(&mut names, name.to_string());
                }
            }
            "judge" | "judge.call" => push_unique(&mut names, "judge".into()),
            "fs.read"
            | "fs.write"
            | "fs.list"
            | "fs.exists"
            | "shell.run"
            | "http.request"
            | "harness.run"
            | "drafts.write"
            | "introspect.run"
            | "introspect.spec"
            | "introspect.workspace" => push_unique(&mut names, item.clone()),
            "introspect.*" => {
                for name in ["introspect.run", "introspect.spec", "introspect.workspace"] {
                    push_unique(&mut names, name.to_string());
                }
            }
            other if other.starts_with("mcp.") => {
                let selector = mcp::parse_mcp_selector(other)?;
                selectors.push(selector);
                push_unique(&mut names, other.to_string());
                push_unique(&mut names, "mcp.search".into());
                push_unique(&mut names, "mcp.call".into());
            }
            other => {
                return Err(format!(
                    "unknown agent allow `{other}`; expected fs.*, fs.read, fs.write, fs.list, fs.exists, shell.run, http.request, judge, harness.run, drafts.write, introspect.*, introspect.run, introspect.spec, introspect.workspace, mcp.*, mcp.<server>, or mcp.<server>.<tool>"
                ));
            }
        }
    }
    Ok(AllowSet {
        names,
        mcp: (!selectors.is_empty()).then(|| mcp::scope_from(selectors)),
        narrowed: None,
    })
}

fn grant_tool_name(action: ActionKind) -> Result<String, String> {
    let name = match action {
        ActionKind::FsRead => "fs.read",
        ActionKind::FsWrite => "fs.write",
        ActionKind::ShellRun => "shell.run",
        ActionKind::HttpRequest => "http.request",
        ActionKind::JudgeCall => "judge",
        ActionKind::HarnessRun => "harness.run",
        ActionKind::DraftsWrite => "drafts.write",
        ActionKind::IntrospectRun => "introspect.run",
        ActionKind::IntrospectSpec => "introspect.spec",
        ActionKind::IntrospectWorkspace => "introspect.workspace",
        other => {
            return Err(format!(
                "agent allow grant `{other}` is not an agent tool; use a capability name"
            ));
        }
    };
    Ok(name.into())
}

fn ask_grants(rules: &[ApprovalRuleSpec]) -> Vec<GrantSpec> {
    rules
        .iter()
        .filter(|rule| rule.effect == RuleEffect::Ask)
        .map(|rule| GrantSpec {
            id: rule.id.clone(),
            action: rule.action,
            when: rule.when.clone(),
            duration: GrantDuration::Ongoing,
            max_uses: None,
        })
        .collect()
}

fn when_unusable(when: &lazyhand_format::WhenSpec) -> bool {
    fn empty(values: &Option<Vec<String>>) -> bool {
        values.as_ref().is_some_and(Vec::is_empty)
    }
    empty(&when.program)
        || empty(&when.dir)
        || empty(&when.path_within)
        || empty(&when.host)
        || empty(&when.provider)
        || empty(&when.secret)
        || empty(&when.custom_name)
        || empty(&when.target)
        || empty(&when.prompt)
        || empty(&when.server)
        || empty(&when.tool)
}

fn narrow_allow(cx: &CapabilityCx, caps: &[GrantSpec]) -> Result<NarrowedAllow, String> {
    let grants = constrain_grants(&cx.effective.grants, caps);
    let asks = constrain_grants(&ask_grants(&cx.effective.approvals.rules), caps);
    for cap in caps {
        let usable = |list: &[GrantSpec]| {
            list.iter()
                .any(|grant| grant.action == cap.action && !when_unusable(&grant.when))
        };
        if usable(&grants) || usable(&asks) {
            continue;
        }
        let mentioned = grants.iter().any(|grant| grant.action == cap.action)
            || asks.iter().any(|grant| grant.action == cap.action);
        if mentioned {
            return Err(format!(
                "agent allow `{}` does not overlap the parent policy",
                cap.action
            ));
        }
        return Err(format!(
            "agent allow `{}` widens the parent policy",
            cap.action
        ));
    }
    Ok(NarrowedAllow { grants, asks })
}

fn ceiling_covers(cx: &CapabilityCx, grants: &[GrantSpec], action: &Action) -> bool {
    grants
        .iter()
        .any(|grant| cx.policy.matches_grant(grant, action))
}

fn push_unique(out: &mut Vec<String>, value: String) {
    if !out.iter().any(|existing| existing == &value) {
        out.push(value);
    }
}

fn tool_kind(name: &str) -> Option<ActionKind> {
    match name {
        "fs.read" | "fs.list" | "fs.exists" => Some(ActionKind::FsRead),
        "fs.write" => Some(ActionKind::FsWrite),
        "shell.run" => Some(ActionKind::ShellRun),
        "http.request" => Some(ActionKind::HttpRequest),
        "judge" => Some(ActionKind::JudgeCall),
        "harness.run" => Some(ActionKind::HarnessRun),
        "drafts.write" => Some(ActionKind::DraftsWrite),
        "introspect.run" => Some(ActionKind::IntrospectRun),
        "introspect.spec" => Some(ActionKind::IntrospectSpec),
        "introspect.workspace" => Some(ActionKind::IntrospectWorkspace),
        _ => None,
    }
}

fn tool_definitions(allow: &[String]) -> Vec<ToolDefinition> {
    allow
        .iter()
        .filter_map(|name| tool_definition(name))
        .collect()
}

fn tool_definition(name: &str) -> Option<ToolDefinition> {
    let doc = capability_doc(name)?;
    let parameters = tool_parameters(name)?;
    Some(ToolDefinition {
        name: name.to_string(),
        description: doc.notes.to_string(),
        parameters,
    })
}

fn tool_parameters(name: &str) -> Option<JsonValue> {
    Some(match name {
        "fs.read" | "fs.list" | "fs.exists" => {
            json!({"type":"object","properties":{"path":{"type":"string"}},"required":["path"],"additionalProperties":false})
        }
        "fs.write" => {
            json!({"type":"object","properties":{"path":{"type":"string"},"content":{"type":"string"}},"required":["path","content"],"additionalProperties":false})
        }
        "shell.run" => {
            json!({"type":"object","properties":{"program":{"type":"string"},"args":{"type":"array","items":{"type":"string"}},"cwd":{"type":"string"}},"required":["program"],"additionalProperties":false})
        }
        "http.request" => {
            json!({"type":"object","properties":{"method":{"type":"string"},"url":{"type":"string"},"body":{"type":"string"}},"required":["url"],"additionalProperties":false})
        }
        "judge" => {
            json!({"type":"object","properties":{"prompt":{"type":"string"},"inputs":{"type":"object"},"provider":{"type":"string"}},"required":["prompt"],"additionalProperties":false})
        }
        "harness.run" => {
            json!({"type":"object","properties":{"target":{"type":"string"},"inputs":{"type":"object"}},"required":["target"],"additionalProperties":false})
        }
        "drafts.write" => {
            json!({"type":"object","properties":{"name":{"type":"string"},"path":{"type":"string"},"content":{"type":"string"}},"required":["name","path","content"],"additionalProperties":false})
        }
        "introspect.run" | "introspect.workspace" => {
            json!({"type":"object","properties":{},"additionalProperties":false})
        }
        "introspect.spec" => {
            json!({
                "type": "object",
                "properties": {
                    "section": {
                        "type": "string",
                        "enum": ["capabilities", "capability", "manifest", "prompt", "test", "workspace"]
                    },
                    "name": { "type": "string" }
                },
                "additionalProperties": false
            })
        }
        "mcp.search" => {
            json!({"type":"object","properties":{"query":{"type":"string"}},"required":["query"],"additionalProperties":false})
        }
        "mcp.call" => {
            json!({"type":"object","properties":{"server":{"type":"string"},"tool":{"type":"string"},"arguments":{"type":"object"}},"required":["server","tool"],"additionalProperties":false})
        }
        _ => return None,
    })
}

fn provider_alias(cx: &CapabilityCx, opts: Option<&Table>) -> mlua::Result<String> {
    let from_opts = match opts {
        Some(opts) => opts.get::<Option<String>>("provider")?,
        None => None,
    };
    let alias = from_opts
        .or_else(|| cx.provider_override.clone())
        .or_else(|| cx.effective.providers.default.clone())
        .ok_or_else(|| runtime(lazyhand_providers::missing_provider_message()))?;
    if !cx.effective.providers.allow.is_empty()
        && !cx.effective.providers.allow.contains(&alias)
        && alias != "fixtures"
        && cx.mode != RunMode::Test
    {
        return Err(runtime(format!(
            "provider `{alias}` is not in allowed providers {:?}",
            cx.effective.providers.allow
        )));
    }
    Ok(alias)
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

async fn dispatch_tool(
    lua: &Lua,
    cx: &CapabilityCx,
    provider_alias: &str,
    allow: &AllowSet,
    call: &lazyhand_providers::AgentToolCall,
) -> Result<JsonValue, ToolFailure> {
    if !allow.names.iter().any(|name| name == &call.name) {
        return Err(format!(
            "`{}` is outside this agent allow {:?}",
            call.name, allow.names
        )
        .into());
    }
    if call.name == "mcp.search" || call.name == "mcp.call" {
        return dispatch_mcp(cx, allow, call).await;
    }
    let action = action_for(cx, provider_alias, &call.name, &call.arguments)?;
    if let Some(narrowed) = &allow.narrowed {
        let covered = ceiling_covers(cx, &narrowed.grants, &action)
            || ceiling_covers(cx, &narrowed.asks, &action);
        if !covered {
            return Err(format!(
                "`{}` ({}) is outside the narrowed agent allow",
                call.name,
                action.target_summary()
            )
            .into());
        }
    }
    if let lazyhand_policy::Verdict::Deny { .. } = cx.policy.evaluate(&action) {
        if let Some(reason) = cx.policy.explicit_denial(&action) {
            return Err(reason.into());
        }
        if allow.narrowed.is_some()
            && !ceiling_covers(cx, &allow.narrowed.as_ref().unwrap().asks, &action)
        {
            return Err(format!(
                "`{}` ({}) is outside the narrowed agent allow",
                call.name,
                action.target_summary()
            )
            .into());
        }
        elevate_with_events(
            cx,
            action,
            &format!("agent `{}` requests elevation", call.name),
        )
        .await
        .map_err(|err| err.to_string())?;
    }
    invoke_lua(lua, cx, provider_alias, &call.name, &call.arguments)
        .await
        .map_err(ToolFailure::from)
}

async fn dispatch_mcp(
    cx: &CapabilityCx,
    allow: &AllowSet,
    call: &lazyhand_providers::AgentToolCall,
) -> Result<JsonValue, ToolFailure> {
    let Some(scope) = &allow.mcp else {
        return Err("mcp tools are outside this agent allow".to_string().into());
    };
    let result = match call.name.as_str() {
        "mcp.search" => {
            let query = call
                .arguments
                .get("query")
                .and_then(JsonValue::as_str)
                .unwrap_or("");
            mcp::mcp_search(cx, query, Some(scope)).await
        }
        "mcp.call" => {
            let server = required_string(&call.arguments, "server")?;
            let tool = required_string(&call.arguments, "tool")?;
            let args = call
                .arguments
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            mcp::mcp_call(cx, &server, &tool, &args, Some(scope)).await
        }
        other => return Err(format!("unknown agent tool `{other}`").into()),
    };
    result.map_err(|err| match err {
        McpFail::Drift(value) => ToolFailure::Value(value),
        McpFail::Message(message) => ToolFailure::Message(cx.trace.redactor().redact(&message)),
    })
}

fn action_for(
    cx: &CapabilityCx,
    provider_alias: &str,
    name: &str,
    args: &JsonValue,
) -> Result<Action, String> {
    match name {
        "fs.read" | "fs.list" | "fs.exists" => {
            let path = required_string(args, "path")?;
            let resolved = cx
                .policy
                .resolver()
                .resolve_path(&path)
                .map_err(|err| err.to_string())?;
            Ok(Action::FsRead { path: resolved })
        }
        "fs.write" => {
            let path = required_string(args, "path")?;
            let resolved = cx
                .policy
                .resolver()
                .resolve_path(&path)
                .map_err(|err| err.to_string())?;
            Ok(Action::FsWrite { path: resolved })
        }
        "shell.run" => {
            let program = required_string(args, "program")?;
            let shell_args = string_list(args, "args");
            let cwd_raw = args.get("cwd").and_then(|v| v.as_str()).unwrap_or("./");
            let resolved_prog = cx
                .policy
                .resolver()
                .resolve_program(&program)
                .map_err(|err| err.to_string())?;
            let cwd = cx
                .policy
                .resolver()
                .resolve_path(cwd_raw)
                .map_err(|err| err.to_string())?;
            Ok(Action::ShellRun {
                program: resolved_prog,
                program_name: program,
                args: shell_args,
                cwd,
            })
        }
        "http.request" => {
            let url = required_string(args, "url")?;
            let method = args
                .get("method")
                .and_then(|v| v.as_str())
                .unwrap_or("GET")
                .to_ascii_uppercase();
            let host = lazyhand_providers::extract_host_from_url(&url).unwrap_or_default();
            Ok(Action::HttpRequest { method, url, host })
        }
        "judge" => {
            let prompt = required_string(args, "prompt")?;
            let provider = args
                .get("provider")
                .and_then(|v| v.as_str())
                .unwrap_or(provider_alias)
                .to_string();
            Ok(Action::JudgeCall { provider, prompt })
        }
        "harness.run" => Ok(Action::HarnessRun {
            target: required_string(args, "target")?,
        }),
        "drafts.write" => {
            let name = required_string(args, "name")?;
            let rel = required_string(args, "path")?;
            let workspace = cx
                .workspace
                .as_ref()
                .ok_or_else(|| "drafts.write requires a workspace (lazyhand.toml)".to_string())?;
            let path = resolve_draft_file(workspace, &name, &rel)?;
            Ok(Action::DraftsWrite { name, rel, path })
        }
        "introspect.run" => Ok(Action::Introspect {
            method: "run".into(),
        }),
        "introspect.spec" => Ok(Action::Introspect {
            method: "spec".into(),
        }),
        "introspect.workspace" => Ok(Action::Introspect {
            method: "workspace".into(),
        }),
        other => Err(format!("unknown agent tool `{other}`")),
    }
}

async fn invoke_lua(
    lua: &Lua,
    cx: &CapabilityCx,
    provider_alias: &str,
    name: &str,
    args: &JsonValue,
) -> Result<JsonValue, String> {
    let value = match name {
        "fs.read" | "fs.list" | "fs.exists" => {
            let method = name.trim_start_matches("fs.");
            let path = required_string(args, "path")?;
            let func = lua_method(lua, "fs", method)?;
            func.call_async::<LuaValue>(path)
                .await
                .map_err(|err| err.to_string())?
        }
        "fs.write" => {
            let path = required_string(args, "path")?;
            let content = required_string(args, "content")?;
            let func = lua_method(lua, "fs", "write")?;
            func.call_async::<LuaValue>((path, content))
                .await
                .map_err(|err| err.to_string())?
        }
        "shell.run" => {
            let opts = lua.create_table().map_err(|err| err.to_string())?;
            opts.set("program", required_string(args, "program")?)
                .map_err(|err| err.to_string())?;
            opts.set("args", string_list(args, "args"))
                .map_err(|err| err.to_string())?;
            if let Some(cwd) = args.get("cwd").and_then(|v| v.as_str()) {
                opts.set("cwd", cwd).map_err(|err| err.to_string())?;
            }
            let func = lua_method(lua, "shell", "run")?;
            func.call_async::<LuaValue>(opts)
                .await
                .map_err(|err| err.to_string())?
        }
        "http.request" => {
            let opts = lua.create_table().map_err(|err| err.to_string())?;
            opts.set(
                "method",
                args.get("method").and_then(|v| v.as_str()).unwrap_or("GET"),
            )
            .map_err(|err| err.to_string())?;
            opts.set("url", required_string(args, "url")?)
                .map_err(|err| err.to_string())?;
            if let Some(body) = args.get("body").and_then(|v| v.as_str()) {
                opts.set("body", body).map_err(|err| err.to_string())?;
            }
            let func = lua_method(lua, "http", "request")?;
            func.call_async::<LuaValue>(opts)
                .await
                .map_err(|err| err.to_string())?
        }
        "judge" => {
            let opts = lua.create_table().map_err(|err| err.to_string())?;
            opts.set("prompt", required_string(args, "prompt")?)
                .map_err(|err| err.to_string())?;
            let provider = args
                .get("provider")
                .and_then(|v| v.as_str())
                .unwrap_or(provider_alias);
            opts.set("provider", provider)
                .map_err(|err| err.to_string())?;
            if let Some(inputs) = args.get("inputs") {
                opts.set(
                    "inputs",
                    lua.to_value(inputs).map_err(|err| err.to_string())?,
                )
                .map_err(|err| err.to_string())?;
            }
            let func: Function = lua.globals().get("judge").map_err(|err| err.to_string())?;
            func.call_async::<LuaValue>(opts)
                .await
                .map_err(|err| cx.trace.redactor().redact(&err.to_string()))?
        }
        "harness.run" => {
            let target = required_string(args, "target")?;
            let inputs = args.get("inputs").cloned().unwrap_or(json!({}));
            let inputs = lua.to_value(&inputs).map_err(|err| err.to_string())?;
            let harness: Table = lua
                .globals()
                .get("harness")
                .map_err(|err| err.to_string())?;
            let func: Function = harness.get("run").map_err(|err| err.to_string())?;
            func.call_async::<LuaValue>((target, inputs, LuaValue::Nil))
                .await
                .map_err(|err| cx.trace.redactor().redact(&err.to_string()))?
        }
        "drafts.write" => {
            let func = lua_method(lua, "drafts", "write")?;
            func.call_async::<LuaValue>((
                required_string(args, "name")?,
                required_string(args, "path")?,
                required_string(args, "content")?,
            ))
            .await
            .map_err(|err| cx.trace.redactor().redact(&err.to_string()))?
        }
        "introspect.run" | "introspect.workspace" => {
            let method = name.trim_start_matches("introspect.");
            let func = lua_method(lua, "introspect", method)?;
            func.call_async::<LuaValue>(())
                .await
                .map_err(|err| cx.trace.redactor().redact(&err.to_string()))?
        }
        "introspect.spec" => {
            let section = args
                .get("section")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            if section.as_deref().map(str::trim) == Some("full") {
                return Err(
                    "introspect.spec(\"full\") is disabled for agents; request one section/name instead (e.g. section: \"capability\", name: \"http.request\" or section: \"manifest\", name: \"grants\")"
                        .into(),
                );
            }
            let item_name = args
                .get("name")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let func = lua_method(lua, "introspect", "spec")?;
            func.call_async::<LuaValue>((section, item_name))
                .await
                .map_err(|err| cx.trace.redactor().redact(&err.to_string()))?
        }
        other => return Err(format!("unknown agent tool `{other}`")),
    };
    lua.from_value(value).map_err(|err| err.to_string())
}

fn lua_method(lua: &Lua, table: &str, method: &str) -> Result<Function, String> {
    let tbl: Table = lua.globals().get(table).map_err(|err| err.to_string())?;
    tbl.get(method).map_err(|err| err.to_string())
}

fn required_string(args: &JsonValue, key: &str) -> Result<String, String> {
    args.get(key)
        .and_then(|value| value.as_str())
        .map(str::to_string)
        .ok_or_else(|| format!("`{key}` must be a string"))
}

fn string_list(args: &JsonValue, key: &str) -> Vec<String> {
    args.get(key)
        .and_then(|value| value.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn token_total(usage: &Usage) -> u64 {
    usage
        .input_tokens
        .unwrap_or(0)
        .saturating_add(usage.output_tokens.unwrap_or(0))
}

fn runtime(message: impl Into<String>) -> mlua::Error {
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
    fn allow_expands_fs_star_and_rejects_unknown() {
        let allow = expand_allow(&["fs.*".into(), "judge.call".into()])
            .unwrap()
            .names;
        assert_eq!(
            allow,
            vec![
                "fs.read".to_string(),
                "fs.write".to_string(),
                "fs.list".to_string(),
                "fs.exists".to_string(),
                "judge".to_string(),
            ]
        );
        let err = expand_allow(&["secret.use".into()]).unwrap_err();
        assert!(err.contains("unknown agent allow"), "{err}");
        let introspect = expand_allow(&["introspect.*".into()]).unwrap().names;
        assert_eq!(
            introspect,
            vec![
                "introspect.run".to_string(),
                "introspect.spec".to_string(),
                "introspect.workspace".to_string(),
            ]
        );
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
    fn initial_messages_prepends_harness_opener_before_prompt_system() {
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
}
