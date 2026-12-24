use std::collections::BTreeMap;
use std::sync::Arc;

use lazyhand_secrets::{SecretName, SecretRef};
use lazyhand_telemetry::{EventKind, SpanStatus};
use mlua::{AnyUserData, Lua, LuaSerdeExt, Table, Value as LuaValue};
use serde_json::{Value as JsonValue, json};

use crate::capabilities::{
    Capability, CapabilityCx, CheckRecord, CheckSeverity, SecretHandle, SensitiveValue,
};

pub(crate) fn register_json(lua: &Lua) -> mlua::Result<()> {
    let null = lua.null();
    let tbl = lua.create_table()?;
    tbl.set("null", null.clone())?;
    let is_null = null.clone();
    tbl.set(
        "is_null",
        lua.create_function(move |_, value: LuaValue| Ok(value.is_nil() || value == is_null))?,
    )?;
    tbl.set(
        "encode",
        lua.create_function(|lua, val: LuaValue| {
            let json_val: JsonValue = lua.from_value(val)?;
            serde_json::to_string(&json_val).map_err(|e| mlua::Error::RuntimeError(e.to_string()))
        })?,
    )?;
    tbl.set(
        "validate",
        lua.create_function(|lua, (value, schema): (LuaValue, LuaValue)| {
            let instance: JsonValue = lua.from_value(value)?;
            let schema: JsonValue = lua.from_value(schema)?;
            match lazyhand_providers::schema_validation_errors(&schema, &instance) {
                Err(message) => Err(mlua::Error::RuntimeError(message)),
                Ok(errors) if errors.is_empty() => Ok((true, LuaValue::Nil)),
                Ok(errors) => Ok((false, lua.to_value(&errors)?)),
            }
        })?,
    )?;
    tbl.set(
        "decode",
        lua.create_function(|lua, text: String| {
            let json_val: JsonValue = serde_json::from_str(&text)
                .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
            lua.to_value(&json_val)
        })?,
    )?;
    tbl.set(
        "array",
        lua.create_function(|lua, value: Option<Table>| {
            let arr = match value {
                Some(t) => t,
                None => lua.create_table()?,
            };
            arr.set_metatable(Some(lua.array_metatable()))?;
            Ok(arr)
        })?,
    )?;
    lua.globals().set("json", tbl)
}

pub(super) struct JsonCapability;

impl Capability for JsonCapability {
    fn register(&self, lua: &Lua, _cx: Arc<CapabilityCx>) -> mlua::Result<()> {
        register_json(lua)
    }
}

pub(super) struct SecretsCapability;

impl Capability for SecretsCapability {
    fn register(&self, lua: &Lua, _cx: Arc<CapabilityCx>) -> mlua::Result<()> {
        let tbl = lua.create_table()?;
        tbl.set(
            "ref",
            lua.create_function(|_, name: String| {
                Ok(SecretHandle(SecretRef::raw(SecretName::new(name))))
            })?,
        )?;
        tbl.set(
            "bearer",
            lua.create_function(|_, ud: AnyUserData| {
                let inner = ud.borrow::<SecretHandle>()?;
                Ok(SecretHandle(SecretRef::bearer(inner.0.name.clone())))
            })?,
        )?;
        lua.globals().set("secrets", tbl)?;
        Ok(())
    }
}

pub(super) struct LogCapability;

impl Capability for LogCapability {
    fn register(&self, lua: &Lua, cx: Arc<CapabilityCx>) -> mlua::Result<()> {
        let trace = cx.trace.clone();
        lua.globals().set(
            "print",
            lua.create_function(move |lua, values: mlua::MultiValue| {
                let tostring = lua.globals().get::<mlua::Function>("tostring")?;
                let parts = values
                    .into_iter()
                    .map(|value| tostring.call::<String>(value))
                    .collect::<mlua::Result<Vec<_>>>()?;
                trace
                    .start_span(
                        "lazyhand.output",
                        BTreeMap::from([("message".into(), json!(parts.join("\t")))]),
                    )
                    .finish();
                Ok(())
            })?,
        )?;
        let tbl = lua.create_table()?;

        for level in ["info", "warn", "error", "debug"] {
            let cx_l = Arc::clone(&cx);
            let lvl = level.to_string();
            tbl.set(
                level,
                lua.create_function(move |lua, (msg, fields_opt): (String, Option<Table>)| {
                    let mut fields_map = BTreeMap::new();
                    if let Some(ftbl) = fields_opt {
                        for pair in ftbl.pairs::<String, LuaValue>() {
                            let (k, v) = pair?;
                            match v {
                                LuaValue::UserData(ud) => {
                                    if let Ok(sv) = ud.borrow::<SensitiveValue>() {
                                        cx_l.trace.redactor().register_sensitive(&sv.0);
                                        fields_map.insert(
                                            k,
                                            json!({
                                                "value": "[sensitive]",
                                                "size_chars": sv.0.chars().count(),
                                            }),
                                        );
                                    } else if ud.borrow::<SecretHandle>().is_ok() {
                                        fields_map.insert(k, json!("[redacted]"));
                                    } else {
                                        fields_map.insert(k, json!("[userdata]"));
                                    }
                                }
                                other => {
                                    let jv: JsonValue = lua.from_value(other)?;
                                    fields_map.insert(k, jv);
                                }
                            }
                        }
                    }
                    cx_l.trace.record_event(lvl.clone(), msg, fields_map);
                    Ok(())
                })?,
            )?;
        }

        lua.globals().set("log", tbl)?;

        let cx_sens = Arc::clone(&cx);
        let sens_fn = lua.create_function(move |_, val: LuaValue| {
            let raw = match val {
                LuaValue::String(s) => s.to_str()?.to_string(),
                LuaValue::Integer(n) => n.to_string(),
                LuaValue::Number(n) => n.to_string(),
                LuaValue::Boolean(b) => b.to_string(),
                LuaValue::UserData(ud) => {
                    if let Ok(sv) = ud.borrow::<SensitiveValue>() {
                        sv.0.clone()
                    } else {
                        "[userdata]".into()
                    }
                }
                _ => String::new(),
            };
            cx_sens.trace.redactor().register_sensitive(&raw);
            Ok(SensitiveValue(raw))
        })?;
        lua.globals().set("sensitive", sens_fn)?;

        Ok(())
    }
}

pub(super) struct CheckCapability;

impl Capability for CheckCapability {
    fn register(&self, lua: &Lua, cx: Arc<CapabilityCx>) -> mlua::Result<()> {
        let tbl = lua.create_table()?;
        let cx_c = Arc::clone(&cx);
        tbl.set(
            "record",
            lua.create_function(
                move |lua,
                      (name, passed, details_opt, severity_opt): (
                    String,
                    bool,
                    Option<LuaValue>,
                    Option<String>,
                )| {
                    let details = match details_opt {
                        Some(v) => lua.from_value(v)?,
                        None => JsonValue::Null,
                    };
                    let severity = match severity_opt.as_deref() {
                        None | Some("") => CheckSeverity::default_for(passed),
                        Some(raw) => CheckSeverity::parse(raw).ok_or_else(|| {
                            mlua::Error::runtime(
                                "check.record severity must be \"info\", \"warn\", or \"fail\"",
                            )
                        })?,
                    };
                    cx_c.checks.lock().unwrap().push(CheckRecord {
                        name: name.clone(),
                        passed,
                        details: details.clone(),
                        severity: Some(severity),
                    });
                    cx_c.trace.emit(
                        EventKind::CheckRecorded,
                        json!({
                            "name": name,
                            "passed": passed,
                            "severity": severity.as_str(),
                        }),
                    );
                    let level = match severity {
                        CheckSeverity::Fail => "error",
                        CheckSeverity::Warn => "warn",
                        CheckSeverity::Info => "info",
                    };
                    cx_c.trace.record_event(
                        level,
                        format!("check `{name}`: {}", severity.summary_label(passed)),
                        BTreeMap::from([
                            ("check.name".into(), json!(name)),
                            ("check.passed".into(), json!(passed)),
                            ("check.severity".into(), json!(severity.as_str())),
                            ("details".into(), details),
                        ]),
                    );
                    Ok(())
                },
            )?,
        )?;
        lua.globals().set("check", tbl)?;
        Ok(())
    }
}

pub(super) struct StepCapability;

tokio::task_local! {
    pub(super) static STEP_ID: String;
}

impl Capability for StepCapability {
    fn register(&self, lua: &Lua, cx: Arc<CapabilityCx>) -> mlua::Result<()> {
        let cx_st = Arc::clone(&cx);
        let step_fn =
            lua.create_async_function(move |_, (name, func): (String, mlua::Function)| {
                let cx = Arc::clone(&cx_st);
                async move {
                    let mut span = cx.trace.start_span(
                        "lazyhand.step",
                        BTreeMap::from([("step.name".into(), json!(name))]),
                    );
                    span.set_status(SpanStatus::Cancelled);
                    let res = STEP_ID
                        .scope(name, func.call_async::<mlua::MultiValue>(()))
                        .await;
                    span.set_status(if res.is_err() {
                        SpanStatus::Error
                    } else {
                        SpanStatus::Ok
                    });
                    span.finish();
                    res
                }
            })?;
        lua.globals().set("step", step_fn)?;
        Ok(())
    }
}
