use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Result;
use clap::Args;
use lazyhand_format::generate_manifest_schema;
use lazyhand_runtime::LAZYHAND_D_LUA;

use crate::commands::resolve_workflow_dir;

#[derive(Args)]
pub(crate) struct InitLspArgs {
    /// Path to the workflow folder (defaults to the current directory if it is a workflow).
    pub(crate) dir: Option<PathBuf>,

    /// Write typings and schemas into the workflow directory.
    #[arg(long)]
    pub(crate) local: bool,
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
            "globals": ["workflow", "fs", "shell", "http", "json", "judge", "permissions", "input", "secrets", "log", "check", "step", "sensitive", "agent", "introspect", "drafts", "mcp"]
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

#[cfg_attr(not(feature = "setup"), allow(dead_code))]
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
    let dir = if args.local {
        resolve_workflow_dir(args.dir)?
    } else {
        lazyhand_format::user_share_dir()
            .ok_or_else(|| anyhow::anyhow!("no user data directory is available"))?
    };
    if !args.local {
        write_shared_assets(&dir)?;
        println!("Wrote shared editor assets to {}", dir.display());
        return Ok(ExitCode::SUCCESS);
    }
    let written = write_lsp_files(&dir)?;
    println!("Wrote:");
    for path in written {
        println!("  {}", path.display());
    }
    Ok(ExitCode::SUCCESS)
}

pub(crate) fn write_shared_assets(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir.join("lua").join("lazyhand"))?;
    std::fs::create_dir_all(dir.join("schemas"))?;
    std::fs::write(dir.join("lua").join("lazyhand.d.lua"), LAZYHAND_D_LUA)?;
    std::fs::write(
        dir.join("schemas").join("manifest.schema.json"),
        serde_json::to_string_pretty(&generate_manifest_schema())? + "\n",
    )?;
    std::fs::write(
        dir.join("schemas").join("lazyhand.toml.schema.json"),
        crate::setup::schema::toml_schema_text(),
    )?;
    Ok(())
}
