use std::collections::BTreeMap;
use std::sync::Arc;

use indexmap::IndexMap;
use lazyhand_format::PromptInputValue;
use lazyhand_policy::Action;
use lazyhand_providers::{
    Answer, CallContext, DecisionRequest, ProviderError, Usage, extract_host_from_url,
};
use lazyhand_telemetry::{ActiveSpan, EventKind, SpanStatus};
use mlua::{Lua, LuaSerdeExt, Table, Value as LuaValue};
use serde_json::{Value as JsonValue, json};

use crate::capabilities::{CapSpec, Capability, CapabilityCx, SensitiveValue};
#[cfg(test)]
use crate::engine::RunMode;
use crate::engine::execution::resolve_provider_alias;

pub(super) struct JudgeCapability;

impl Capability for JudgeCapability {
    fn register(&self, lua: &Lua, cx: Arc<CapabilityCx>) -> mlua::Result<()> {
        let cx_j = Arc::clone(&cx);
        let judge_fn = lua.create_async_function(move |lua, opts: Table| {
            let cx = Arc::clone(&cx_j);
            async move {
                let prompt_name: String = opts.get("prompt")?;
                let from_opts = opts.get::<Option<String>>("provider")?;
                let provider_alias = resolve_provider_alias(
                    cx.execution.as_deref(),
                    &prompt_name,
                    from_opts,
                    cx.provider_override.as_deref(),
                    cx.effective.providers.default.as_deref(),
                    &cx.effective.providers.allow,
                    cx.mode,
                )
                .map_err(mlua::Error::RuntimeError)?;

                cx.policy
                    .enforcer()
                    .check_judge_call()
                    .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;

                let tpl = cx.pkg.prompts.get(&prompt_name).ok_or_else(|| {
                    mlua::Error::RuntimeError(format!("unknown prompt `{prompt_name}`"))
                })?;

                if crate::process::isolation::is_restricted(cx.as_ref())
                    && let Ok(provider) = cx.providers.get(&provider_alias)
                {
                    crate::process::isolation::ensure_cli_provider_allowed(
                        &provider_alias,
                        provider.as_ref(),
                        "judge",
                    )
                    .map_err(mlua::Error::RuntimeError)?;
                }

                let action = Action::JudgeCall {
                    provider: provider_alias.clone(),
                    prompt: prompt_name.clone(),
                };
                let opened = cx
                    .open_capability(
                        action,
                        CapSpec {
                            span_name: "lazyhand.judge",
                            step_label: "judge",
                            step_detail: format!("prompt={prompt_name} provider={provider_alias}"),
                            reason: format!("judge `{prompt_name}` via `{provider_alias}`"),
                            attributes: BTreeMap::from([
                                ("prompt.name".into(), json!(prompt_name)),
                                ("prompt.file".into(), json!(tpl.path.as_str())),
                                ("prompt.hash".into(), json!(tpl.hash)),
                                ("provider.alias".into(), json!(provider_alias)),
                            ]),
                        },
                    )
                    .await?;
                let mut span = opened.span;

                let provider = cx.providers.get(&provider_alias).map_err(|e| {
                    span.set_status(SpanStatus::Error);
                    mlua::Error::RuntimeError(e.to_string())
                })?;

                if crate::process::isolation::is_restricted(cx.as_ref()) {
                    crate::process::isolation::ensure_cli_provider_allowed(
                        &provider_alias,
                        provider.as_ref(),
                        "judge",
                    )
                    .map_err(|msg| {
                        span.set_status(SpanStatus::Error);
                        mlua::Error::RuntimeError(msg)
                    })?;
                }

                if cx.policy.enforcer().limit_runtime_hosts() && provider.capabilities().uses_network
                    && let Some(base_url) = provider.base_url() {
                        let host = extract_host_from_url(base_url).ok_or_else(|| {
                            span.set_status(SpanStatus::Error);
                            mlua::Error::RuntimeError(format!(
                                "cannot parse host from provider `{provider_alias}` base_url `{base_url}`"
                            ))
                        })?;
                        if let Err(limit_err) = cx.policy.enforcer().check_host(&host) {
                            span.set_attr("runtime_host_refused", json!(host));
                            span.set_status(SpanStatus::Error);
                            span.finish();
                            return Err(mlua::Error::RuntimeError(format!(
                                "provider `{provider_alias}` host `{host}` refused by limits.limitRuntimeHosts: {limit_err}"
                            )));
                        }
                    }

                let prompt_inputs = extract_prompt_inputs(&lua, &opts, &cx).inspect_err(|_| {
                    span.set_status(SpanStatus::Error);
                })?;
                let rendered = tpl.render(&prompt_inputs).map_err(|e| {
                    span.set_status(SpanStatus::Error);
                    mlua::Error::RuntimeError(e.to_string())
                })?;

                for sv in &rendered.sensitive_values {
                    cx.trace.redactor().register_sensitive(sv);
                }

                let input_names: Vec<&String> = rendered.sanitized_inputs.keys().collect();
                let input_sizes: BTreeMap<String, usize> = rendered
                    .sanitized_inputs
                    .iter()
                    .map(|(k, v)| (k.clone(), v.size_chars))
                    .collect();
                let mut sanitized_map = IndexMap::new();
                for (k, v) in &rendered.sanitized_inputs {
                    sanitized_map.insert(k.clone(), JsonValue::String(v.display.clone()));
                }
                span.set_attr("input.names", json!(input_names));
                span.set_attr("input.sizes", json!(input_sizes));
                span.set_attr("inputs", json!(sanitized_map));

                if let Some(m) = &cx.test_mocks {
                    m.calls.lock().unwrap().judge += 1;
                    m.record(
                        cx.trace.redactor(),
                        crate::capabilities::CallRecord {
                            capability: "judge".into(),
                            prompt: Some(prompt_name.clone()),
                            inputs: Some(json!(sanitized_map)),
                            ..Default::default()
                        },
                    );
                }

                let dec_req = DecisionRequest {
                    prompt_name: rendered.prompt_name.clone(),
                    prompt_hash: rendered.prompt_hash.clone(),
                    fixture_key_hash: rendered.fixture_key_hash.clone(),
                    state: JsonValue::String(rendered.text),
                    instructions: tpl.meta.instructions.clone(),
                    questions: tpl.meta.questions.clone(),
                    sanitized_inputs: sanitized_map,
                };

                let call_cx = CallContext {
                    cancel: cx.cancel.clone(),
                    redactor: cx.trace.redactor().clone(),
                };

                let resp = provider.decide(dec_req, &call_cx).await.map_err(|e| {
                    span.set_status(SpanStatus::Error);
                    if let ProviderError::WithUsage { usage, .. } = &e {
                        record_usage(&cx, &mut span, usage);
                    }
                    mlua::Error::RuntimeError(cx.trace.redactor().redact(&e.to_string()))
                })?;

                span.set_attr("model", json!(resp.model));
                span.set_attr("answers", json!(resp.answers));
                record_usage(&cx, &mut span, &resp.usage);
                span.finish();

                answers_to_lua_table(&lua, resp.answers, &cx)
            }
        })?;

        lua.globals().set("judge", judge_fn)?;
        Ok(())
    }
}

fn record_usage(cx: &CapabilityCx, span: &mut ActiveSpan, usage: &Usage) {
    cx.trace.emit(EventKind::UsageUpdated, json!(usage));
    if let Some(n) = usage.input_tokens {
        span.set_attr("usage.input_tokens", json!(n));
    }
    if let Some(n) = usage.output_tokens {
        span.set_attr("usage.output_tokens", json!(n));
    }
    if let Some(n) = usage.reasoning_tokens {
        span.set_attr("usage.reasoning_tokens", json!(n));
    }
    if let Some(cost) = usage.cost {
        span.set_attr("usage.cost", json!(cost));
    }
}

fn extract_prompt_inputs(
    lua: &Lua,
    opts: &Table,
    cx: &CapabilityCx,
) -> mlua::Result<IndexMap<String, PromptInputValue>> {
    let mut prompt_inputs = IndexMap::new();
    if let Some(in_tbl) = opts.get::<Option<Table>>("inputs")? {
        for pair in in_tbl.pairs::<String, LuaValue>() {
            let (k, v) = pair?;
            match v {
                LuaValue::UserData(ud) => {
                    if let Ok(sv) = ud.borrow::<SensitiveValue>() {
                        prompt_inputs.insert(
                            k,
                            PromptInputValue::sensitive(JsonValue::String(sv.0.clone())),
                        );
                    } else {
                        return Err(mlua::Error::RuntimeError(format!(
                            "unsupported userdata in judge input `{k}`"
                        )));
                    }
                }
                other => {
                    let jv: JsonValue = lua.from_value(other)?;
                    let tainted = jv
                        .as_str()
                        .is_some_and(|s| cx.sensitive_input_values.contains(s));
                    prompt_inputs.insert(
                        k,
                        PromptInputValue {
                            value: jv,
                            sensitive: tainted,
                        },
                    );
                }
            }
        }
    }
    Ok(prompt_inputs)
}

fn answers_to_lua_table(
    lua: &Lua,
    answers: IndexMap<String, Answer>,
    cx: &CapabilityCx,
) -> mlua::Result<Table> {
    let out_tbl = lua.create_table()?;
    for (qname, ans) in answers {
        let a_tbl = lua.create_table()?;
        match ans {
            Answer::Noul { value, probability } => {
                a_tbl.set("value", value)?;
                if let Some(p) = probability {
                    a_tbl.set("probability", p)?;
                }
            }
            Answer::Choice {
                value,
                probabilities,
            } => {
                a_tbl.set("value", cx.trace.redactor().redact(&value))?;
                if let Some(probs) = probabilities {
                    a_tbl.set("probabilities", lua.to_value(&probs)?)?;
                }
            }
            Answer::Score {
                value,
                probabilities,
            } => {
                a_tbl.set("value", value)?;
                if let Some(probs) = probabilities {
                    a_tbl.set("probabilities", lua.to_value(&probs)?)?;
                }
            }
            Answer::Refusal => {
                a_tbl.set("refusal", true)?;
            }
        }
        out_tbl.set(qname, a_tbl)?;
    }
    Ok(out_tbl)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::engine::ExecutionContext;

    fn exec_with_roles(authoring: bool, roles: BTreeMap<String, String>) -> ExecutionContext {
        ExecutionContext {
            run_dir: PathBuf::from("/tmp/project"),
            restricted: false,
            authoring,
            existing_workflow: None,
            provider_inventory: json!({}),
            roles,
        }
    }

    #[test]
    fn judge_role_locks_provider_unless_authoring_and_enforces_allow() {
        let allow = vec!["openai".into(), "ollama".into()];
        let roles = BTreeMap::from([("review".into(), "openai".into())]);
        let run_exec = exec_with_roles(false, roles.clone());
        let auth_exec = exec_with_roles(true, roles);

        assert_eq!(
            resolve_provider_alias(
                Some(&run_exec),
                "review",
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
                "other",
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
                "review",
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
            Some(&exec_with_roles(
                false,
                BTreeMap::from([("review".into(), "disallowed".into())]),
            )),
            "review",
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
                Some(&exec_with_roles(
                    false,
                    BTreeMap::from([("review".into(), "disallowed".into())]),
                )),
                "review",
                None,
                None,
                Some("openai"),
                &allow,
                RunMode::Test,
            )
            .unwrap(),
            "disallowed"
        );
    }
}
