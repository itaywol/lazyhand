use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use lazyhand_telemetry::{EventKind, TraceRecorder};
use mlua::debug::{Debug as LuaDebug, DebugEvent};
use mlua::{Function, HookTriggers, Lua, Table, Value as LuaValue, VmState};
use serde_json::{Map, Value as JsonValue};
use tokio_util::sync::CancellationToken;

use crate::capabilities::{SecretHandle, SensitiveValue};
use crate::step::{StepAction, StepController};

pub(crate) const DEFAULT_FLOW_LINE_CAP: u32 = 10_000;
const MAX_LOCALS: i32 = 24;
const LOCAL_CHARS: usize = 120;

/// Cached workflow source lines for `flow.line` snippets.
#[derive(Clone, Default)]
pub(crate) struct SourceCache {
    lines: Arc<Mutex<HashMap<String, Vec<String>>>>,
}

impl SourceCache {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn insert_text(&self, key: &str, text: &str) {
        let lines: Vec<String> = text.lines().map(str::to_string).collect();
        let mut guard = self.lines.lock().unwrap();
        guard.insert(key.to_string(), lines.clone());
        if let Some(name) = Path::new(key).file_name().and_then(|s| s.to_str()) {
            guard.entry(name.to_string()).or_insert(lines);
        }
    }

    fn line(&self, file: &str, line: usize) -> String {
        if line == 0 {
            return String::new();
        }
        if let Some(text) = self
            .lines
            .lock()
            .unwrap()
            .get(file)
            .and_then(|ls| ls.get(line - 1))
        {
            return text.trim().to_string();
        }
        let Ok(text) = std::fs::read_to_string(file) else {
            return String::new();
        };
        let lines: Vec<String> = text.lines().map(str::to_string).collect();
        let snippet = lines
            .get(line - 1)
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        self.lines.lock().unwrap().insert(file.to_string(), lines);
        snippet
    }
}

pub(crate) struct FlowTracing {
    locals: bool,
    line_cap: u32,
    lines_emitted: AtomicU32,
    cache: SourceCache,
    getinfo: Option<Function>,
    getlocal: Option<Function>,
    trace: TraceRecorder,
}

impl FlowTracing {
    pub(crate) fn new(
        locals: bool,
        line_cap: u32,
        cache: SourceCache,
        debug_locals: Option<(Function, Function)>,
        trace: TraceRecorder,
    ) -> Self {
        let (getinfo, getlocal) = match debug_locals {
            Some((info, local)) => (Some(info), Some(local)),
            None => (None, None),
        };
        Self {
            locals,
            line_cap: if line_cap == 0 {
                DEFAULT_FLOW_LINE_CAP
            } else {
                line_cap
            },
            lines_emitted: AtomicU32::new(0),
            cache,
            getinfo,
            getlocal,
            trace,
        }
    }

    fn emit_line(&self, frame: &Frame) {
        let n = self.lines_emitted.fetch_add(1, Ordering::Relaxed);
        if n >= self.line_cap {
            return;
        }
        let mut data = serde_json::json!({
            "file": frame.file,
            "line": frame.line,
            "source": self.cache.line(&frame.file, frame.line),
        });
        if self.locals
            && let (Some(info), Some(local)) = (&self.getinfo, &self.getlocal)
        {
            let locals = collect_locals(info, local, &frame.file, self.trace.redactor());
            if locals.as_object().is_some_and(|m| !m.is_empty()) {
                data["locals"] = locals;
            }
        }
        self.trace.emit(EventKind::FlowLine, data);
    }

    fn emit_call(&self, event: EventKind, frame: &Frame) {
        self.trace.emit(
            event,
            serde_json::json!({
                "file": frame.file,
                "line": frame.line,
                "func": frame.func,
            }),
        );
    }
}

struct Frame {
    file: String,
    line: usize,
    func: String,
}

/// Open Lua's debug library only long enough to keep `getinfo` and `getlocal`.
///
/// The safe Lua state refuses `StdLib::DEBUG`. The global is removed before workflow code runs
/// so strict mode's sandbox is unchanged.
pub(crate) fn install_debug_locals(lua: &Lua) -> mlua::Result<(Function, Function)> {
    unsafe extern "C-unwind" fn load_debug(state: *mut mlua::lua_State) -> std::os::raw::c_int {
        unsafe {
            let top = mlua::ffi::lua_gettop(state);
            mlua::ffi::luaL_requiref(state, mlua::ffi::LUA_DBLIBNAME, mlua::ffi::luaopen_debug, 1);
            mlua::ffi::lua_settop(state, top);
        }
        0
    }
    // `load_debug` only calls `luaopen_debug` and restores the stack.
    let opener = unsafe { lua.create_c_function(load_debug)? };
    opener.call::<()>(())?;
    let debug: Table = lua.globals().get("debug")?;
    let getinfo: Function = debug.get("getinfo")?;
    let getlocal: Function = debug.get("getlocal")?;
    lua.globals().set("debug", LuaValue::Nil)?;
    Ok((getinfo, getlocal))
}

pub(crate) fn install_runtime_hook(
    lua: &Lua,
    cancel: CancellationToken,
    step_ctrl: Option<Arc<StepController>>,
    flow: Option<FlowTracing>,
) -> mlua::Result<()> {
    let step_lines = step_ctrl.as_ref().is_some_and(|s| s.step_lines());
    if flow.is_none() && !step_lines {
        // Periodic instruction hook so timeouts and cancellations abort pure-Lua loops.
        return lua.set_global_hook(
            HookTriggers::new().every_nth_instruction(10_000),
            move |_lua, _debug| {
                if cancel.is_cancelled() {
                    return Err(mlua::Error::RuntimeError("run cancelled".into()));
                }
                Ok(VmState::Continue)
            },
        );
    }

    let mut triggers = HookTriggers::new().every_line();
    if flow.is_some() {
        triggers = triggers.on_calls().on_returns();
    }

    lua.set_global_hook(triggers, move |_lua, debug| {
        if cancel.is_cancelled() {
            return Err(mlua::Error::RuntimeError("run cancelled".into()));
        }
        match debug.event() {
            DebugEvent::Line => {
                if step_lines && let Some(sc) = &step_ctrl {
                    let line = debug.current_line().unwrap_or(0);
                    let src = debug
                        .source()
                        .short_src
                        .map(|s| s.into_owned())
                        .unwrap_or_default();
                    if sc.pause("lua.line", &format!("{src}:{line}")) == StepAction::Quit {
                        cancel.cancel();
                        return Err(mlua::Error::RuntimeError("aborted in --step mode".into()));
                    }
                }
                if let Some(flow) = &flow
                    && let Some(frame) = frame_from_debug(debug)
                    && frame.line > 0
                {
                    flow.emit_line(&frame);
                }
            }
            DebugEvent::Call | DebugEvent::TailCall => {
                if let Some(flow) = &flow
                    && let Some(frame) = frame_from_debug(debug)
                {
                    flow.emit_call(EventKind::FlowCall, &frame);
                }
            }
            DebugEvent::Ret => {
                if let Some(flow) = &flow
                    && let Some(frame) = frame_from_debug(debug)
                {
                    flow.emit_call(EventKind::FlowReturn, &frame);
                }
            }
            _ => {}
        }
        Ok(VmState::Continue)
    })
}

fn frame_from_debug(debug: &LuaDebug) -> Option<Frame> {
    let source = debug.source();
    if source.what == "C" {
        return None;
    }
    let raw = source.source.as_deref().unwrap_or("");
    let short = source.short_src.as_deref().unwrap_or("");
    if raw.contains("__mlua") || short.contains("__mlua") {
        return None;
    }
    let file = raw.strip_prefix('@').unwrap_or(raw);
    if file.is_empty() || file.starts_with('=') || file == "[C]" {
        return None;
    }
    let func = debug
        .names()
        .name
        .map(|n| n.into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| {
            if source.what == "main" {
                "main".to_string()
            } else {
                "anonymous".to_string()
            }
        });
    if func.contains("__mlua") {
        return None;
    }
    Some(Frame {
        file: file.to_string(),
        line: debug.current_line().unwrap_or(0),
        func,
    })
}

fn collect_locals(
    getinfo: &Function,
    getlocal: &Function,
    file: &str,
    redactor: &lazyhand_secrets::Redactor,
) -> JsonValue {
    for level in 1i32..=16 {
        let Ok(info) = getinfo.call::<LuaValue>((level, "S")) else {
            break;
        };
        let LuaValue::Table(tbl) = info else {
            break;
        };
        let src = tbl.get::<String>("source").unwrap_or_default();
        if src.is_empty() {
            break;
        }
        let norm = src.strip_prefix('@').unwrap_or(src.as_str());
        if norm == file || file.ends_with(norm) || norm.ends_with(file) {
            return locals_at(getlocal, level, redactor);
        }
    }
    JsonValue::Object(Map::new())
}

fn locals_at(getlocal: &Function, level: i32, redactor: &lazyhand_secrets::Redactor) -> JsonValue {
    let mut map = Map::new();
    for index in 1..=MAX_LOCALS {
        let Ok(mv) = getlocal.call::<mlua::MultiValue>((level, index)) else {
            break;
        };
        let values = mv.into_vec();
        let Some(name_val) = values.first() else {
            break;
        };
        if name_val.is_nil() {
            break;
        }
        let LuaValue::String(name_s) = name_val else {
            continue;
        };
        let Ok(name) = name_s.to_str() else {
            continue;
        };
        if name.starts_with('(') {
            continue;
        }
        let value = values.get(1).cloned().unwrap_or(LuaValue::Nil);
        map.insert(name.to_string(), compact_local(&value, redactor));
    }
    JsonValue::Object(map)
}

fn compact_local(val: &LuaValue, redactor: &lazyhand_secrets::Redactor) -> JsonValue {
    match val {
        LuaValue::Nil => JsonValue::Null,
        LuaValue::Boolean(b) => JsonValue::Bool(*b),
        LuaValue::Integer(n) => JsonValue::from(*n),
        LuaValue::Number(n) => serde_json::Number::from_f64(*n)
            .map(JsonValue::Number)
            .unwrap_or(JsonValue::Null),
        LuaValue::String(s) => {
            let raw = s.to_string_lossy();
            JsonValue::String(truncate_chars(&redactor.redact(&raw), LOCAL_CHARS))
        }
        LuaValue::Table(_) => JsonValue::String("[table]".into()),
        LuaValue::Function(_) => JsonValue::String("[function]".into()),
        LuaValue::Thread(_) => JsonValue::String("[thread]".into()),
        LuaValue::UserData(ud) => {
            if ud.borrow::<SensitiveValue>().is_ok() {
                JsonValue::String("[sensitive]".into())
            } else if ud.borrow::<SecretHandle>().is_ok() {
                JsonValue::String("[redacted]".into())
            } else {
                JsonValue::String("[userdata]".into())
            }
        }
        _ => JsonValue::String("[value]".into()),
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(3)).collect();
    out.push_str("...");
    out
}
