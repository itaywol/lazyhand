use std::sync::Arc;

use lazyhand_policy::{Action, LimitError, PermissionError};
use mlua::{
    AnyUserData, Function, Lua, LuaSerdeExt, MultiValue, Table, UserData, Value as LuaValue,
};
use serde_json::Value as JsonValue;

use crate::capabilities::CapabilityCx;

pub(crate) const KIND_DENIED: &str = lazyhand_format::LUA_ERROR_DENIED;
pub(crate) const KIND_TIMEOUT: &str = lazyhand_format::LUA_ERROR_TIMEOUT;
pub(crate) const KIND_LIMIT: &str = lazyhand_format::LUA_ERROR_LIMIT;
pub(crate) const KIND_CAPABILITY: &str = lazyhand_format::LUA_ERROR_CAPABILITY;
pub(crate) const KIND_CHILD: &str = lazyhand_format::LUA_ERROR_CHILD;
pub(crate) const KIND_DRIFT: &str = lazyhand_format::LUA_ERROR_DRIFT;

const FAULT_FIELDS: &[(&str, bool)] = &[
    ("kind", true),
    ("message", true),
    ("target", false),
    ("span_id", false),
    ("run_id", false),
    ("stop_reason", false),
    ("steps", false),
    ("usage", false),
    ("artifact", false),
    ("token_budget", false),
    ("detail", false),
];

pub(crate) struct Fault {
    pub kind: &'static str,
    pub message: String,
    pub target: Option<String>,
    pub span_id: Option<String>,
    pub run_id: Option<String>,
    pub detail: Option<JsonValue>,
    pub stop_reason: Option<String>,
    pub steps: Option<JsonValue>,
    pub usage: Option<JsonValue>,
    pub artifact: Option<JsonValue>,
    pub token_budget: Option<JsonValue>,
}

pub(crate) fn fault_table_shape() -> String {
    let mut parts = Vec::new();
    for (key, required) in FAULT_FIELDS {
        if *required {
            parts.push((*key).to_string());
        } else {
            parts.push(format!("{key}?"));
        }
    }
    format!("{{{}}}", parts.join(", "))
}

pub(crate) fn raises_fault_table(name: &str) -> bool {
    matches!(
        name,
        "fs.read"
            | "fs.write"
            | "fs.list"
            | "fs.exists"
            | "shell.run"
            | "http.request"
            | "judge"
            | "agent.run"
            | "workflow.run"
    )
}

struct RaiseSentinel;

impl UserData for RaiseSentinel {}

impl Fault {
    pub(crate) fn bare(kind: &'static str, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            target: None,
            span_id: None,
            run_id: None,
            detail: None,
            stop_reason: None,
            steps: None,
            usage: None,
            artifact: None,
            token_budget: None,
        }
    }

    pub(crate) fn from_permission(
        err: &PermissionError,
        action: &Action,
        span_id: &str,
        run_id: &str,
    ) -> Self {
        let kind = match err {
            PermissionError::Denied { .. } | PermissionError::ApprovalRejected { .. } => {
                KIND_DENIED
            }
            PermissionError::Limit(LimitError::Timeout(_)) => KIND_TIMEOUT,
            PermissionError::Limit(_) => KIND_LIMIT,
        };
        Self {
            target: Some(action.target_summary()),
            span_id: Some(span_id.to_string()),
            run_id: Some(run_id.to_string()),
            ..Self::bare(kind, err.to_string())
        }
    }

    fn fallback(raw: &str, run_id: &str) -> Self {
        Self {
            run_id: Some(run_id.to_string()),
            ..Self::bare(KIND_CAPABILITY, plain_message(raw))
        }
    }

    fn into_table(self, lua: &Lua) -> mlua::Result<Table> {
        let table = lua.create_table()?;
        table.set("kind", self.kind)?;
        table.set("message", self.message.clone())?;
        set_opt(&table, "target", self.target)?;
        set_opt(&table, "span_id", self.span_id)?;
        set_opt(&table, "run_id", self.run_id)?;
        set_opt(&table, "stop_reason", self.stop_reason)?;
        set_json(lua, &table, "steps", self.steps)?;
        set_json(lua, &table, "usage", self.usage)?;
        set_json(lua, &table, "artifact", self.artifact)?;
        set_json(lua, &table, "token_budget", self.token_budget)?;
        if self.kind == KIND_DRIFT {
            if let Some(detail) = self.detail.as_ref().and_then(JsonValue::as_object) {
                for (key, value) in detail {
                    table.set(key.as_str(), lua.to_value(value)?)?;
                }
            }
        } else {
            set_json(lua, &table, "detail", self.detail)?;
        }
        let meta = lua.create_table()?;
        let message = self.message;
        meta.set(
            "__tostring",
            lua.create_function(move |_, _: LuaValue| Ok(message.clone()))?,
        )?;
        table.set_metatable(Some(meta))?;
        Ok(table)
    }
}

impl CapabilityCx {
    pub(crate) fn fail(&self, fault: Fault) -> mlua::Error {
        let message = fault.message.clone();
        *self.raised_detail.lock().unwrap() = fault.detail.clone();
        *self.pending_fault.lock().unwrap() = Some(fault);
        mlua::Error::RuntimeError(message)
    }

    fn take_fault(&self, text: &str) -> Option<Fault> {
        let fault = self.pending_fault.lock().unwrap().take()?;
        text.contains(&fault.message).then_some(fault)
    }
}

pub(crate) fn install_fault_guards(lua: &Lua, cx: &Arc<CapabilityCx>) -> mlua::Result<()> {
    let sentinel = lua.create_userdata(RaiseSentinel)?;
    for global in ["fs", "shell", "http"] {
        wrap_table(lua, cx, &sentinel, global, None)?;
    }
    wrap_table(lua, cx, &sentinel, "agent", Some("run"))?;
    wrap_table(lua, cx, &sentinel, "workflow", Some("run"))?;
    wrap_table(lua, cx, &sentinel, "mcp", Some("call"))?;
    if let Some(judge) = lua.globals().get::<Option<Function>>("judge")? {
        lua.globals().set(
            "judge",
            guard_function(lua, Arc::clone(cx), &sentinel, judge)?,
        )?;
    }
    Ok(())
}

fn wrap_table(
    lua: &Lua,
    cx: &Arc<CapabilityCx>,
    sentinel: &AnyUserData,
    global: &str,
    only: Option<&str>,
) -> mlua::Result<()> {
    let Some(table) = lua.globals().get::<Option<Table>>(global)? else {
        return Ok(());
    };
    let mut keys = Vec::new();
    for pair in table.pairs::<String, LuaValue>() {
        let (key, value) = pair?;
        if matches!(value, LuaValue::Function(_)) && only.is_none_or(|name| name == key) {
            keys.push(key);
        }
    }
    for key in keys {
        let func: Function = table.get(key.as_str())?;
        table.set(key, guard_function(lua, Arc::clone(cx), sentinel, func)?)?;
    }
    Ok(())
}

fn guard_function(
    lua: &Lua,
    cx: Arc<CapabilityCx>,
    sentinel: &AnyUserData,
    func: Function,
) -> mlua::Result<Function> {
    let sentinel_for_call = sentinel.clone();
    let guarded = lua.create_async_function(move |lua, args: MultiValue| {
        let func = func.clone();
        let cx = Arc::clone(&cx);
        let sentinel = sentinel_for_call.clone();
        async move {
            match func.call_async::<MultiValue>(args).await {
                Ok(values) => Ok(values),
                Err(err) => {
                    let text = err.to_string();
                    let fault = cx
                        .take_fault(&text)
                        .unwrap_or_else(|| Fault::fallback(&text, &cx.run_id));
                    let table = fault.into_table(&lua)?;
                    Ok(MultiValue::from_vec(vec![
                        LuaValue::UserData(sentinel),
                        LuaValue::Table(table),
                    ]))
                }
            }
        }
    })?;
    lua.load(
        r#"
local fn, sentinel = ...
return function(...)
    local packed = table.pack(fn(...))
    if rawequal(packed[1], sentinel) then
        error(packed[2])
    end
    return table.unpack(packed, 1, packed.n)
end
"#,
    )
    .set_name("=lazyhand.error")
    .call((guarded, sentinel.clone()))
}

fn set_opt(table: &Table, key: &str, value: Option<String>) -> mlua::Result<()> {
    if let Some(value) = value {
        table.set(key, value)?;
    }
    Ok(())
}

fn set_json(lua: &Lua, table: &Table, key: &str, value: Option<JsonValue>) -> mlua::Result<()> {
    if let Some(value) = value {
        table.set(key, lua.to_value(&value)?)?;
    }
    Ok(())
}

fn plain_message(raw: &str) -> String {
    raw.split("\nstack traceback:")
        .next()
        .unwrap_or(raw)
        .trim()
        .to_string()
}
