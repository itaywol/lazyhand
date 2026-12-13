use std::path::{Path, PathBuf};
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

pub(crate) fn lsp_files() -> Result<[(&'static str, String); 3]> {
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
    let schema = generate_manifest_schema();
    Ok([
        ("lazyhand.d.lua", LAZYHAND_D_LUA.to_string()),
        (".luarc.json", serde_json::to_string_pretty(&luarc)? + "\n"),
        (
            "manifest.schema.json",
            serde_json::to_string_pretty(&schema)? + "\n",
        ),
    ])
}

pub(crate) fn write_lsp_files(dir: &Path) -> Result<Vec<PathBuf>> {
    std::fs::create_dir_all(dir)?;
    let mut written = Vec::with_capacity(3);
    for (rel, content) in lsp_files()? {
        let path = dir.join(rel);
        std::fs::write(&path, content)?;
        written.push(path);
    }
    Ok(written)
}

pub(crate) fn execute(args: InitLspArgs) -> Result<ExitCode> {
    let written = write_lsp_files(&args.dir)?;
    println!("Wrote:");
    for path in written {
        println!("  {}", path.display());
    }
    Ok(ExitCode::SUCCESS)
}
