use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Result;
use clap::Args;
use lazyhand_format::generate_manifest_schema;
use lazyhand_runtime::LAZYHAND_D_LUA;

use crate::commands::resolve_harness_dir;

#[derive(Args)]
pub(crate) struct InitLspArgs {
    /// Path to the harness folder (defaults to the current directory if it is a harness).
    pub(crate) dir: Option<PathBuf>,
}

pub(crate) fn lsp_files() -> Result<Vec<(&'static str, String)>> {
    let luarc = serde_json::json!({
        "$schema": "https://raw.githubusercontent.com/LuaLS/vscode-lua/master/setting/schema.json",
        "runtime": {
            "version": "Lua 5.5"
        },
        "workspace": {
            "library": ["./lazyhand.d.lua"],
            "checkThirdParty": false
        },
        "diagnostics": {
            "globals": ["harness", "fs", "shell", "http", "json", "judge", "permissions", "input", "secrets", "log", "check", "step", "sensitive", "agent", "introspect", "drafts", "mcp"]
        }
    });
    let schema = generate_manifest_schema();
    Ok(vec![
        ("lazyhand.d.lua", LAZYHAND_D_LUA.to_string()),
        (".luarc.json", serde_json::to_string_pretty(&luarc)? + "\n"),
        (
            "manifest.schema.json",
            serde_json::to_string_pretty(&schema)? + "\n",
        ),
        (
            "lazyhand.toml.schema.json",
            crate::setup::schema::toml_schema_text(),
        ),
    ])
}

#[cfg_attr(not(any(feature = "setup", feature = "init")), allow(dead_code))]
pub(crate) fn user_editor_files() -> Result<Vec<(&'static str, String)>> {
    Ok(lsp_files()?
        .into_iter()
        .filter(|(name, _)| *name != ".luarc.json")
        .collect())
}

pub(crate) fn write_lsp_files(dir: &Path) -> Result<Vec<PathBuf>> {
    std::fs::create_dir_all(dir)?;
    let mut written = Vec::new();
    for (rel, content) in lsp_files()? {
        let path = dir.join(rel);
        std::fs::write(&path, content)?;
        written.push(path);
    }
    Ok(written)
}

pub(crate) fn execute(args: InitLspArgs) -> Result<ExitCode> {
    let dir = resolve_harness_dir(args.dir)?;
    let written = write_lsp_files(&dir)?;
    println!("Wrote:");
    for path in written {
        println!("  {}", path.display());
    }
    Ok(ExitCode::SUCCESS)
}
