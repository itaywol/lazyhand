use std::collections::BTreeMap;
use std::sync::Arc;

use indexmap::IndexMap;
use lazyhand_format::PromptInputValue;
use lazyhand_policy::Action;
use lazyhand_providers::{Answer, CallContext, DecisionRequest, extract_host_from_url};
use lazyhand_telemetry::SpanStatus;
use mlua::{Lua, LuaSerdeExt, Table, Value as LuaValue};
use serde_json::{Value as JsonValue, json};

use crate::capabilities::{Capability, CapabilityCx, SensitiveValue, tty_progress};
use crate::engine::RunMode;

pub(super) struct JudgeCapability;

impl Capability for JudgeCapability {
    fn register(&self, lua: &Lua, cx: Arc<CapabilityCx>) -> mlua::Result<()> {
        let cx_j = Arc::clone(&cx);
        let judge_fn = lua.create_async_function(move |lua, opts: Table| {
            let cx = Arc::clone(&cx_j);
            async move {
                let prompt_name: String = opts.get("prompt")?;
                let provider_alias: String = opts
                    .get::<Option<String>>("provider")?
                    .or_else(|| cx.provider_override.clone())
                    .or_else(|| cx.effective.providers.default.clone())
                    .unwrap_or_else(|| "ollama".into());

                if !cx.effective.providers.allow.is_empty()
                    && !cx.effective.providers.allow.contains(&provider_alias)
                    && provider_alias != "fixtures"
                    && cx.mode != RunMode::Test
                {
                    return Err(mlua::Error::RuntimeError(format!(
                        "provider `{provider_alias}` is not in allowed providers {:?}",
                        cx.effective.providers.allow
                    )));
                }

                cx.policy
                    .enforcer()
                    .check_judge_call()
                    .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;

                let tpl = cx.pkg.prompts.get(&prompt_name).ok_or_else(|| {
                    mlua::Error::RuntimeError(format!("unknown prompt `{prompt_name}`"))
                })?;

                let action = Action::JudgeCall {
                    provider: provider_alias.clone(),
                    prompt: prompt_name.clone(),
                };
                let verdict = cx.policy.evaluate(&action);
                cx.check_step(
                    "judge",
                    &format!(
                        "prompt={prompt_name} provider={provider_alias} verdict={}",
                        verdict.label()
                    ),
                )?;

                let mut span = cx.trace.start_span(
                    "lazyhand.judge",
                    BTreeMap::from([
                        ("prompt.name".into(), json!(prompt_name)),
                        ("prompt.file".into(), json!(tpl.path.as_str())),
                        ("prompt.hash".into(), json!(tpl.hash)),
                        ("provider.alias".into(), json!(provider_alias)),
                        ("verdict".into(), json!(verdict.label())),
                    ]),
                );

                let auth = cx
                    .policy
                    .authorize(
                        action,
                        &cx.run_id,
                        &format!("judge `{prompt_name}` via `{provider_alias}`"),
                    )
                    .await
                    .map_err(|e| {
                        span.set_status(SpanStatus::Error);
                        mlua::Error::RuntimeError(e.to_string())
                    })?;
                if let (Some(ch), Some(out)) = (&auth.channel_used, auth.approval_outcome) {
                    cx.record_approval_span("judge.call", ch, out.as_str(), auth.wait_ms);
                }

                let progress = format!("judge {prompt_name} via {provider_alias}");
                tty_progress(cx.mode, &progress);

                let provider = cx.providers.get(&provider_alias).map_err(|e| {
                    tty_progress(cx.mode, &format!("{progress} failed"));
                    span.set_status(SpanStatus::Error);
                    mlua::Error::RuntimeError(e.to_string())
                })?;

                if cx.policy.enforcer().limit_runtime_hosts() && provider.capabilities().uses_network
                    && let Some(base_url) = provider.base_url() {
                        let host = extract_host_from_url(base_url).ok_or_else(|| {
                            span.set_status(SpanStatus::Error);
                            tty_progress(cx.mode, &format!("{progress} failed"));
                            mlua::Error::RuntimeError(format!(
                                "cannot parse host from provider `{provider_alias}` base_url `{base_url}`"
                            ))
                        })?;
                        if let Err(limit_err) = cx.policy.enforcer().check_host(&host) {
                            span.set_attr("runtime_host_refused", json!(host));
                            span.set_status(SpanStatus::Error);
                            tty_progress(cx.mode, &format!("{progress} failed"));
                            span.finish();
                            return Err(mlua::Error::RuntimeError(format!(
                                "provider `{provider_alias}` host `{host}` refused by limits.limitRuntimeHosts: {limit_err}"
                            )));
                        }
                    }

                let prompt_inputs = extract_prompt_inputs(&lua, &opts, &cx).inspect_err(|_| {
                    tty_progress(cx.mode, &format!("{progress} failed"));
                })?;
                let rendered = tpl.render(&prompt_inputs).map_err(|e| {
                    span.set_status(SpanStatus::Error);
                    tty_progress(cx.mode, &format!("{progress} failed"));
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
                    tty_progress(cx.mode, &format!("{progress} failed"));
                    mlua::Error::RuntimeError(cx.trace.redactor().redact(&e.to_string()))
                })?;
                tty_progress(cx.mode, &format!("{progress} done"));

                span.set_attr("model", json!(resp.model));
                span.set_attr("answers", json!(resp.answers));
                if let Some(it) = resp.usage.input_tokens {
                    span.set_attr("usage.input_tokens", json!(it));
                }
                if let Some(ot) = resp.usage.output_tokens {
                    span.set_attr("usage.output_tokens", json!(ot));
                }
                span.finish();

                answers_to_lua_table(&lua, resp.answers, &cx)
            }
        })?;

        lua.globals().set("judge", judge_fn)?;
        Ok(())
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
