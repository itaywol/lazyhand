use clap::{Parser, Subcommand};

use crate::commands::check::CheckArgs;
use crate::commands::completions::CompletionsArgs;
#[cfg(feature = "daemon")]
use crate::commands::daemon::DaemonArgs;
use crate::commands::grants::GrantsArgs;
use crate::commands::graph::GraphArgs;
use crate::commands::harness::HarnessArgs;
#[cfg(feature = "setup")]
use crate::commands::init::InitArgs;
use crate::commands::init_lsp::InitLspArgs;
use crate::commands::mcp::McpArgs;
use crate::commands::new::NewArgs;
use crate::commands::providers::ProvidersArgs;
#[cfg(feature = "remote")]
use crate::commands::remote::RemoteArgs;
#[cfg(feature = "repl")]
use crate::commands::repl::ReplArgs;
use crate::commands::run::RunArgs;
#[cfg(feature = "setup")]
use crate::commands::setup::SetupArgs;
use crate::commands::spec::SpecArgs;
use crate::commands::test::TestArgs;
use crate::commands::trace::TraceArgs;
#[cfg(feature = "tui")]
use crate::commands::tui::TuiArgs;

#[derive(Parser)]
#[command(
    name = "lazyhand",
    version,
    about = "Agentic workflows that get shit done."
)]
pub struct Cli {
    #[command(subcommand)]
    pub(crate) command: Commands,
}

#[derive(Subcommand)]
pub(crate) enum Commands {
    /// Configure the model provider, API key, and editor hints for this machine.
    #[cfg(feature = "setup")]
    Init(InitArgs),

    /// Serve harness roots over HTTP.
    #[cfg(feature = "daemon")]
    Daemon(DaemonArgs),

    /// Create a project from a built-in template.
    New(NewArgs),

    /// Print or install shell completions.
    Completions(CompletionsArgs),

    /// Install editor support, or report what is already set up.
    #[cfg(feature = "setup")]
    Setup(SetupArgs),

    /// Validate manifest.yaml, prompts, require() modules, and Lua syntax without executing the harness.
    Check(CheckArgs),

    /// Explore workspace harnesses, run workflows, and review drafts and traces.
    #[cfg(feature = "tui")]
    Tui(TuiArgs),

    /// Write a workflow graph, optionally projected from a recorded run.
    Graph(GraphArgs),

    /// Run a harness package.
    Run(RunArgs),

    /// Call a running `lazyhand daemon`.
    #[cfg(feature = "remote")]
    Remote(RemoteArgs),

    /// Run tests/*.test.lua inside the embedded runtime with mocked capabilities.
    Test(TestArgs),

    /// Pretty-print a recorded trace file (or `last` for the most recent run).
    Trace(TraceArgs),

    /// Interactive Lua REPL loaded with the harness environment in dry-run mode.
    #[cfg(feature = "repl")]
    Repl(ReplArgs),

    /// Inspect and diagnose configured model providers.
    Providers(ProvidersArgs),

    /// Write LuaLS typings (lazyhand.d.lua, .luarc.json), manifest.schema.json, and lazyhand.toml.schema.json into a harness directory.
    InitLsp(InitLspArgs),

    /// Print the JSON Schema for manifest.yaml.
    Schema,

    /// Promote grants recorded during a run.
    Grants(GrantsArgs),

    /// Print the version-locked manifest, overlay, prompt, and Lua API spec.
    Spec(SpecArgs),

    /// List, check, and promote workspace harnesses.
    Harness(HarnessArgs),

    /// Pin or inspect MCP tool contracts.
    Mcp(McpArgs),
}

/// Feature that must be enabled to include `command`, when this build left it out.
pub(crate) fn excluded_feature(command: &str) -> Option<&'static str> {
    match command {
        #[cfg(not(feature = "setup"))]
        "init" | "setup" => Some("setup"),
        #[cfg(not(feature = "tui"))]
        "tui" => Some("tui"),
        #[cfg(not(feature = "repl"))]
        "repl" => Some("repl"),
        #[cfg(not(feature = "daemon"))]
        "daemon" => Some("daemon"),
        #[cfg(not(feature = "remote"))]
        "remote" => Some("remote"),
        _ => None,
    }
}

pub fn excluded_command_message(command: &str) -> Option<String> {
    excluded_feature(command)
        .map(|feature| crate::commands::feature_excluded(command, feature).to_string())
}
