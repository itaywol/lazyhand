use std::sync::Arc;
use std::time::Duration;

use lazyhand_policy::{
    InputKind, InputSpec, InputStatus, InteractionPayload, InteractionRequest, InteractionResponse,
    PlanDecision,
};
use mlua::{Lua, LuaSerdeExt, Table, Value as LuaValue};
use serde::Deserialize;
use serde_json::Value;

use super::{CallRecord, Capability, CapabilityCx};

pub(super) struct InputCapability;

#[derive(Deserialize)]
struct Options {
    prompt: String,
    #[serde(rename = "type")]
    kind: Option<InputKind>,
    #[serde(default)]
    options: Vec<String>,
    default: Option<Value>,
    #[serde(default)]
    fallback_default: bool,
    #[serde(default)]
    secret: bool,
    timeout: Option<Value>,
}

impl Capability for InputCapability {
    fn register(&self, lua: &Lua, cx: Arc<CapabilityCx>) -> mlua::Result<()> {
        let input = lua.create_table()?;
        let cx_ask = Arc::clone(&cx);
        input.set(
            "ask",
            lua.create_async_function(move |lua, opts: Table| {
                let cx = Arc::clone(&cx_ask);
                async move {
                    let opts = lua
                        .from_value::<Options>(LuaValue::Table(opts))
                        .map_err(|e| mlua::Error::RuntimeError(format!("input.ask: {e}")))?;
                    ask(&lua, &cx, opts).await
                }
            })?,
        )?;
        input.set(
            "plan",
            lua.create_async_function(move |lua, spec: Table| {
                let cx = Arc::clone(&cx);
                async move { plan(&lua, &cx, spec).await }
            })?,
        )?;
        lua.globals().set("input", input)
    }
}

async fn ask(lua: &Lua, cx: &CapabilityCx, opts: Options) -> mlua::Result<Table> {
    if opts.prompt.trim().is_empty() {
        return Err(mlua::Error::runtime(
            "input.ask requires a non-empty prompt",
        ));
    }
    let input = InputSpec {
        kind: opts.kind.unwrap_or(InputKind::Text),
        options: opts.options,
        default: opts.default,
        fallback_default: opts.fallback_default,
        secret: opts.secret,
    };
    if input.kind == InputKind::Choice && input.options.is_empty() {
        return Err(mlua::Error::runtime(
            "input.ask choice requires non-empty options",
        ));
    }
    if input.kind != InputKind::Choice && !input.options.is_empty() {
        return Err(mlua::Error::runtime(
            "input.ask options require type 'choice'",
        ));
    }
    if let Some(default) = &input.default {
        if !input.accepts(default) {
            return Err(mlua::Error::runtime(
                "input.ask default must match type and options",
            ));
        }
        if input.secret
            && let Some(text) = default.as_str()
        {
            cx.trace.redactor().register_sensitive(text);
        }
    }
    let channel = if cx.authoring_session.is_some() {
        let terminal = cx
            .terminal_channel
            .as_ref()
            .filter(|channel| channel.is_terminal() && !channel.fans_out())
            .ok_or_else(|| mlua::Error::runtime("authoring requires a local terminal or TUI"))?;
        super::interaction::authoring_input(&cx.trace, terminal)
    } else {
        cx.policy.input_channel(cx.terminal_channel.clone())
    };
    let limit = cx.effective.limits.timeout.as_duration();
    let timeout = match opts.timeout {
        None => limit,
        Some(Value::String(text)) => humantime::parse_duration(&text)
            .map_err(|_| mlua::Error::runtime("input.ask timeout must be a duration"))?,
        Some(number) => number
            .as_f64()
            .and_then(|n| Duration::try_from_secs_f64(n).ok())
            .ok_or_else(|| {
                mlua::Error::runtime("input.ask timeout must be non-negative seconds or a duration")
            })?,
    }
    .min(limit);
    cx.check_step("input.ask", &opts.prompt)?;
    if let Some(mocks) = &cx.test_mocks {
        mocks.calls.lock().unwrap().input += 1;
        mocks.record(
            cx.trace.redactor(),
            CallRecord {
                capability: "input.ask".into(),
                prompt: Some(opts.prompt.clone()),
                ..Default::default()
            },
        );
    }
    let payload = InteractionPayload::UserInput {
        prompt: opts.prompt,
        input,
    };
    let req = InteractionRequest::new(&cx.run_id, payload, timeout);
    let InteractionResponse::UserInput { status, value, .. } =
        lazyhand_policy::await_prompt(channel.as_ref(), req, timeout, Some(&cx.cancel)).await
    else {
        return Err(mlua::Error::runtime(
            "input.ask received an approval response",
        ));
    };
    if cx.cancel.is_cancelled() {
        return Err(mlua::Error::runtime("run cancelled"));
    }
    if status == InputStatus::Unavailable {
        cx.trace.record_event(
            "warn",
            "input.ask requires user input; run interactively on a TTY or in the TUI, set fallback_default = true, or mock the answer in tests. --approve allow answers permission grants only",
            std::collections::BTreeMap::from([(
                "input.unavailable".into(),
                serde_json::json!(true),
            )]),
        );
    }
    let result = lua.create_table()?;
    result.set("status", lua.to_value(&status)?)?;
    if status == InputStatus::Answered {
        result.set("value", lua.to_value(&value)?)?;
    }
    Ok(result)
}

#[derive(Deserialize)]
struct PlanSpec {
    title: String,
    summary: Option<String>,
    content: String,
    path_hint: Option<String>,
}

async fn plan(lua: &Lua, cx: &CapabilityCx, spec: Table) -> mlua::Result<Table> {
    let spec = lua
        .from_value::<PlanSpec>(LuaValue::Table(spec))
        .map_err(|e| mlua::Error::RuntimeError(format!("input.plan: {e}")))?;
    if spec.title.trim().is_empty() {
        return Err(mlua::Error::runtime(
            "input.plan requires a non-empty title",
        ));
    }
    if spec.content.trim().is_empty() {
        return Err(mlua::Error::runtime(
            "input.plan requires non-empty content",
        ));
    }
    cx.check_step("input.plan", &spec.title)?;
    if let Some(mocks) = &cx.test_mocks {
        mocks.calls.lock().unwrap().input += 1;
        mocks.record(
            cx.trace.redactor(),
            CallRecord {
                capability: "input.plan".into(),
                prompt: Some(spec.title.clone()),
                ..Default::default()
            },
        );
        let queued = mocks.plans.lock().unwrap();
        let answer = queued.first().cloned();
        drop(queued);
        if let Some(answer) = answer {
            mocks.plans.lock().unwrap().remove(0);
            return plan_result(lua, answer);
        }
        return plan_result(
            lua,
            serde_json::json!({
                "decision": "accept",
                "content": spec.content,
            }),
        );
    }
    let channel = if cx.authoring_session.is_some() {
        let Some(terminal) = cx
            .terminal_channel
            .as_ref()
            .filter(|channel| !channel.fans_out())
        else {
            let result = lua.create_table()?;
            result.set("decision", "deny")?;
            result.set("content", spec.content)?;
            return Ok(result);
        };
        Arc::clone(terminal)
    } else {
        cx.policy.input_channel(cx.terminal_channel.clone())
    };
    let timeout = cx.effective.limits.timeout.as_duration();
    let path_hint = if cx.execution.as_ref().is_some_and(|ctx| ctx.restricted)
        || cx.authoring_session.is_some()
    {
        let state = lazyhand_secrets::state_dir()
            .filter(|path| path.is_absolute())
            .ok_or_else(|| {
                mlua::Error::runtime("a private state directory is required for plan review")
            })?;
        let file = format!("{}.md", uuid::Uuid::new_v4());
        Some(state.join("plans").join(file).display().to_string())
    } else {
        spec.path_hint
    };
    let payload = InteractionPayload::PlanReview {
        title: spec.title,
        summary: spec.summary,
        content: spec.content.clone(),
        path_hint,
    };
    let req = InteractionRequest::new(&cx.run_id, payload, timeout);
    let response = if cx.authoring_session.is_some() {
        super::await_authoring_prompt(&cx.trace, channel.as_ref(), req, timeout, &cx.cancel).await
    } else {
        lazyhand_policy::await_prompt(channel.as_ref(), req, timeout, Some(&cx.cancel)).await
    };
    match response {
        InteractionResponse::PlanReview {
            mut decision,
            content,
            mut feedback,
            ..
        } => {
            if cx.cancel.is_cancelled() {
                return Err(mlua::Error::runtime("run cancelled"));
            }
            if decision == PlanDecision::Accept
                && let Some(session) = &cx.authoring_session
                && session.workspace().is_none()
            {
                let selected = session
                    .select(&cx.cancel, &cx.trace)
                    .await
                    .map_err(mlua::Error::runtime)?;
                if cx.cancel.is_cancelled() {
                    return Err(mlua::Error::runtime("run cancelled"));
                }
                if !selected {
                    decision = PlanDecision::Deny;
                    feedback = None;
                }
            }
            let result = lua.create_table()?;
            result.set(
                "decision",
                match decision {
                    PlanDecision::Accept => "accept",
                    PlanDecision::Deny => "deny",
                },
            )?;
            result.set("content", content)?;
            if let Some(feedback) = feedback {
                result.set("feedback", feedback)?;
            }
            Ok(result)
        }
        _ => Err(mlua::Error::runtime(
            "input.plan received an unexpected response",
        )),
    }
}

fn plan_result(lua: &Lua, answer: Value) -> mlua::Result<Table> {
    let result = lua.create_table()?;
    let decision = answer
        .get("decision")
        .and_then(Value::as_str)
        .unwrap_or("accept");
    result.set("decision", decision)?;
    result.set(
        "content",
        answer
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    )?;
    if let Some(feedback) = answer.get("feedback").and_then(Value::as_str) {
        result.set("feedback", feedback)?;
    }
    Ok(result)
}
