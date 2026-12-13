use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Result;
use clap::Args;
use lazyhand_format::generate_manifest_schema;
use lazyhand_runtime::LAZYHAND_D_LUA;

#[derive(Args)]
pub(crate) struct InitLspArgs {
    /// Path to the harness folder.
    pub(crate) dir: PathBuf,
}

pub(crate) fn execute(args: InitLspArgs) -> Result<ExitCode> {
    std::fs::create_dir_all(&args.dir)?;

    let d_lua_path = args.dir.join("lazyhand.d.lua");
    std::fs::write(&d_lua_path, LAZYHAND_D_LUA)?;

    let luarc_path = args.dir.join(".luarc.json");
    let luarc = serde_json::json!({
        "$schema": "https://raw.githubusercontent.com/LuaLS/vscode-lua/master/setting/schema.json",
        "runtime": {
            "version": "Lua 5.4"
        },
        "workspace": {
            "library": ["./lazyhand.d.lua"],
            "checkThirdParty": false
        },
        "diagnostics": {
            "globals": ["harness", "fs", "shell", "http", "json", "judge", "permissions", "secrets", "log", "check", "step", "sensitive", "agent", "introspect", "drafts", "mcp"]
        }
    });
    std::fs::write(&luarc_path, serde_json::to_string_pretty(&luarc)? + "\n")?;

    let schema_path = args.dir.join("manifest.schema.json");
    let schema = generate_manifest_schema();
    std::fs::write(&schema_path, serde_json::to_string_pretty(&schema)? + "\n")?;

    println!("Wrote:");
    println!("  {}", d_lua_path.display());
    println!("  {}", luarc_path.display());
    println!("  {}", schema_path.display());
    Ok(ExitCode::SUCCESS)
}
