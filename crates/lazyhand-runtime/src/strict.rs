use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use camino::Utf8Path;
use lazyhand_format::{Diagnostic, HarnessPackage, SourceLocation};
use lazyhand_telemetry::TraceRecorder;
use mlua::chunk::ChunkMode;
use mlua::{Function, Lua, Table, Value as LuaValue};
use serde_json::Value as JsonValue;

/// Apply Lazyhand strict mode to a Lua 5.5/5.4 state (section 3.9, on by default):
/// - Removes `io`, `debug`
/// - Removes `os.execute`, `os.remove`, `os.rename`, `os.exit`, `os.getenv`, `os.tmpname`
/// - Removes `package.loadlib`, empties `package.cpath`
/// - Sets `package.path` inside harness root only
/// - Replaces `package.searchers` with preload + safe text-only in-folder Lua searcher
/// - Reimplements `dofile` and `loadfile` to text-only `.lua` files inside harness root
/// - Restricts `load` to text mode (`"t"`) only (rejects bytecode)
pub fn apply_strict_mode(
    lua: &Lua,
    harness_root: &Path,
    trace: Option<TraceRecorder>,
) -> mlua::Result<()> {
    let globals = lua.globals();
    let canon_root = dunce::canonicalize(harness_root)
        .unwrap_or_else(|_| harness_root.to_path_buf());

    // Remove `io` and `debug` completely
    globals.set("io", LuaValue::Nil)?;
    globals.set("debug", LuaValue::Nil)?;

    // Restrict `os` table: keep time, date, clock, difftime; remove dangerous functions
    if let Ok(os_tbl) = globals.get::<Table>("os") {
        for key in [
            "execute", "remove", "rename", "exit", "getenv", "tmpname", "setlocale",
        ] {
            os_tbl.set(key, LuaValue::Nil)?;
        }
    }

    // Restrict `load` to text mode only (reject bytecode)
    if let Ok(orig_load) = globals.get::<Function>("load") {
        let safe_load = lua.create_function(
            move |_,
                  (chunk, chunkname, mode, env): (
                LuaValue,
                Option<String>,
                Option<String>,
                Option<LuaValue>,
            )| {
                if let Some(m) = &mode {
                    if m.contains('b') {
                        return Err(mlua::Error::RuntimeError(
                            "strict mode forbids loading precompiled Lua bytecode".into(),
                        ));
                    }
                }
                if let LuaValue::String(s) = &chunk {
                    if s.as_bytes().starts_with(b"\x1bLua") {
                        return Err(mlua::Error::RuntimeError(
                            "strict mode forbids loading precompiled Lua bytecode".into(),
                        ));
                    }
                }
                let text_mode = Some("t".to_string());
                match env {
                    Some(e) => orig_load.call::<mlua::MultiValue>((chunk, chunkname, text_mode, e)),
                    None => orig_load.call::<mlua::MultiValue>((chunk, chunkname, text_mode)),
                }
            },
        )?;
        globals.set("load", safe_load)?;
    }

    // Reimplement `loadfile` and `dofile` to load only text `.lua` files inside harness root
    let root_for_loadfile = canon_root.clone();
    let trace_for_loadfile = trace.clone();
    let safe_loadfile = lua.create_function(
        move |lua, (path, mode, env): (String, Option<String>, Option<Table>)| {
            if let Some(m) = &mode {
                if m.contains('b') {
                    return Err(mlua::Error::RuntimeError(
                        "strict mode forbids loading precompiled Lua bytecode".into(),
                    ));
                }
            }
            let resolved = resolve_safe_lua_file(&root_for_loadfile, &path)?;
            let src = std::fs::read_to_string(&resolved).map_err(|e| {
                mlua::Error::RuntimeError(format!("failed to read `{}`: {e}", resolved.display()))
            })?;
            if let Some(t) = &trace_for_loadfile {
                let s = t.start_span(
                    "lazyhand.module",
                    BTreeMap::from([
                        ("module.name".into(), JsonValue::String(path.clone())),
                        (
                            "module.path".into(),
                            JsonValue::String(resolved.display().to_string()),
                        ),
                    ]),
                );
                s.finish();
            }
            let mut chunk = lua
                .load(&src)
                .set_name(resolved.display().to_string())
                .set_mode(ChunkMode::Text);
            if let Some(e) = env {
                chunk = chunk.set_environment(e);
            }
            chunk.into_function()
        },
    )?;
    globals.set("loadfile", safe_loadfile.clone())?;

    let safe_dofile = lua.create_function(move |_, path: String| {
        let func: Function = safe_loadfile.call((path, Option::<String>::None, Option::<Table>::None))?;
        func.call::<mlua::MultiValue>(())
    })?;
    globals.set("dofile", safe_dofile)?;

    // Restrict `package`: remove loadlib, clear cpath, set path inside harness root,
    // replace `package.searchers` with preload + safe in-folder Lua searcher.
    if let Ok(pkg_tbl) = globals.get::<Table>("package") {
        pkg_tbl.set("loadlib", LuaValue::Nil)?;
        pkg_tbl.set("cpath", "")?;
        let r = canon_root.display();
        pkg_tbl.set(
            "path",
            format!("{r}/?.lua;{r}/?/init.lua;{r}/lib/?.lua;{r}/lib/?/init.lua"),
        )?;

        let searchers = lua.create_table()?;

        // Searcher 1: package.preload (allows runtime-provided built-ins like `lazyhand.test`)
        let preload_searcher = lua.create_function(|lua, modname: String| {
            let pkg: Table = lua.globals().get("package")?;
            let preload: Table = pkg.get("preload")?;
            let loader: LuaValue = preload.get(modname.as_str())?;
            if matches!(loader, LuaValue::Function(_)) {
                Ok(mlua::MultiValue::from_vec(vec![
                    loader,
                    LuaValue::String(lua.create_string(":preload:")?),
                ]))
            } else {
                Ok(mlua::MultiValue::from_vec(vec![LuaValue::String(
                    lua.create_string(format!("\n\tno field package.preload['{modname}']"))?,
                )]))
            }
        })?;
        searchers.set(1, preload_searcher)?;

        // Searcher 2: safe text-only Lua file loader restricted to harness_root
        let root_for_searcher = canon_root.clone();
        let trace_for_searcher = trace;
        let lua_file_searcher = lua.create_function(move |lua, modname: String| {
            if modname.is_empty()
                || modname.contains('/')
                || modname.contains('\\')
                || modname.contains("..")
                || modname.contains('\0')
            {
                return Err(mlua::Error::RuntimeError(format!(
                    "strict mode forbids require('{modname}'): module names must not contain path separators or '..'"
                )));
            }

            let rel = modname.replace('.', "/");
            let candidates = [
                root_for_searcher.join(format!("{rel}.lua")),
                root_for_searcher.join(format!("{rel}/init.lua")),
                root_for_searcher.join(format!("lib/{rel}.lua")),
                root_for_searcher.join(format!("lib/{rel}/init.lua")),
            ];

            for cand in &candidates {
                if cand.exists() {
                    let resolved = dunce::canonicalize(cand).map_err(|e| {
                        mlua::Error::RuntimeError(format!(
                            "failed to resolve module '{modname}': {e}"
                        ))
                    })?;
                    if !resolved.starts_with(&root_for_searcher) {
                        return Err(mlua::Error::RuntimeError(format!(
                            "strict mode forbids require('{modname}'): resolved path '{}' is outside harness folder",
                            resolved.display()
                        )));
                    }
                    let src = std::fs::read_to_string(&resolved).map_err(|e| {
                        mlua::Error::RuntimeError(format!(
                            "failed to read module '{modname}': {e}"
                        ))
                    })?;
                    if let Some(t) = &trace_for_searcher {
                        let s = t.start_span(
                            "lazyhand.module",
                            BTreeMap::from([
                                ("module.name".into(), JsonValue::String(modname.clone())),
                                (
                                    "module.path".into(),
                                    JsonValue::String(resolved.display().to_string()),
                                ),
                            ]),
                        );
                        s.finish();
                    }
                    let func = lua
                        .load(&src)
                        .set_name(resolved.display().to_string())
                        .set_mode(ChunkMode::Text)
                        .into_function()?;
                    return Ok(mlua::MultiValue::from_vec(vec![
                        LuaValue::Function(func),
                        LuaValue::String(lua.create_string(resolved.display().to_string())?),
                    ]));
                }
            }

            let tried: Vec<String> = candidates
                .iter()
                .map(|c| format!("\n\tno file '{}'", c.display()))
                .collect();
            Ok(mlua::MultiValue::from_vec(vec![LuaValue::String(
                lua.create_string(tried.concat())?,
            )]))
        })?;
        searchers.set(2, lua_file_searcher)?;

        pkg_tbl.set("searchers", searchers)?;
    }

    Ok(())
}

/// Configure `package.path` when strict mode is explicitly disabled (after approval).
pub fn setup_non_strict_package_path(lua: &Lua, harness_root: &Path) -> mlua::Result<()> {
    let canon_root = dunce::canonicalize(harness_root)
        .unwrap_or_else(|_| harness_root.to_path_buf());
    if let Ok(pkg_tbl) = lua.globals().get::<Table>("package") {
        let existing: String = pkg_tbl.get("path").unwrap_or_default();
        let r = canon_root.display();
        let prefix = format!("{r}/?.lua;{r}/?/init.lua;{r}/lib/?.lua;{r}/lib/?/init.lua");
        let combined = if existing.is_empty() {
            prefix
        } else {
            format!("{prefix};{existing}")
        };
        pkg_tbl.set("path", combined)?;
    }
    Ok(())
}

fn resolve_safe_lua_file(canon_root: &Path, raw_path: &str) -> mlua::Result<PathBuf> {
    let p = Path::new(raw_path);
    let candidate = if p.is_absolute() {
        p.to_path_buf()
    } else {
        canon_root.join(p)
    };
    let resolved = dunce::canonicalize(&candidate).map_err(|e| {
        mlua::Error::RuntimeError(format!("cannot resolve Lua file '{raw_path}': {e}"))
    })?;
    if !resolved.starts_with(canon_root) {
        return Err(mlua::Error::RuntimeError(format!(
            "strict mode forbids loading '{}' outside harness folder",
            resolved.display()
        )));
    }
    if resolved.extension().and_then(|e| e.to_str()) != Some("lua") {
        return Err(mlua::Error::RuntimeError(format!(
            "strict mode only allows loading .lua files (got '{}')",
            resolved.display()
        )));
    }
    Ok(resolved)
}

/// Compile `harness.lua` and all statically required local `.lua` modules without executing them.
pub fn check_lua_syntax(pkg: &HarnessPackage) -> Vec<Diagnostic> {
    let mut diags = Vec::new();
    let lua = Lua::new();
    for file in pkg.required_lua_files() {
        check_single_lua_file(&lua, &file, &mut diags);
    }
    diags
}

fn check_single_lua_file(lua: &Lua, path: &Utf8Path, diags: &mut Vec<Diagnostic>) {
    let Ok(src) = std::fs::read_to_string(path) else {
        return;
    };
    if let Err(err) = lua
        .load(&src)
        .set_name(path.as_str())
        .set_mode(ChunkMode::Text)
        .into_function()
    {
        let msg = err.to_string();
        let line = parse_lua_error_line(&msg);
        let loc = match line {
            Some(l) => SourceLocation::with_pos(path.to_path_buf(), l, 1),
            None => SourceLocation::file(path.to_path_buf()),
        };
        diags.push(Diagnostic::error(loc, "lua.syntax_error", msg));
    }
}

fn parse_lua_error_line(msg: &str) -> Option<usize> {
    // Lua syntax errors look like: `syntax error: [string "..."]:12: ...`
    for part in msg.split(':') {
        let trimmed = part.trim();
        if !trimmed.is_empty() && trimmed.chars().all(|c| c.is_ascii_digit()) {
            if let Ok(n) = trimmed.parse::<usize>() {
                return Some(n);
            }
        }
    }
    None
}
