use clap::{Args, Parser, Subcommand};

use crate::commands::check::CheckArgs;
use crate::commands::completions::CompletionsArgs;
use crate::commands::grants::GrantsArgs;
use crate::commands::graph::GraphArgs;
use crate::commands::harness::HarnessArgs;
#[cfg(feature = "init")]
use crate::commands::init::InitArgs;
use crate::commands::init_lsp::InitLspArgs;
use crate::commands::mcp::McpArgs;
use crate::commands::new::NewArgs;
use crate::commands::providers::ProvidersArgs;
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

/// Arguments swallowed by a subcommand that this binary was built without.
#[derive(Args, Default)]
pub(crate) struct ExcludedArgs {
    #[arg(trailing_var_arg = true, allow_hyphen_values = true, hide = true)]
    _args: Vec<std::ffi::OsString>,
}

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
    #[cfg(feature = "init")]
    Init(InitArgs),
    /// Configure the model provider, API key, and editor hints for this machine.
    #[cfg(not(feature = "init"))]
    #[command(hide = true, disable_help_flag = true)]
    Init(ExcludedArgs),

    /// Create a project from a built-in template.
    New(NewArgs),

    /// Print or install shell completions.
    Completions(CompletionsArgs),

    /// Install editor support, or report what is already set up.
    #[cfg(feature = "setup")]
    Setup(SetupArgs),
    /// Install editor support, or report what is already set up.
    #[cfg(not(feature = "setup"))]
    #[command(hide = true, disable_help_flag = true)]
    Setup(ExcludedArgs),

    /// Validate manifest.yaml, prompts, require() modules, and Lua syntax without executing the harness.
    Check(CheckArgs),

    /// Explore workspace harnesses, run workflows, and review drafts and traces.
    #[cfg(feature = "tui")]
    Tui(TuiArgs),
    /// Explore workspace harnesses, run workflows, and review drafts and traces.
    #[cfg(not(feature = "tui"))]
    #[command(hide = true, disable_help_flag = true)]
    Tui(ExcludedArgs),

    /// Write a workflow graph, optionally projected from a recorded run.
    Graph(GraphArgs),

    /// Run a harness package.
    Run(RunArgs),

    /// Run tests/*.test.lua inside the embedded runtime with mocked capabilities.
    Test(TestArgs),

    /// Pretty-print a recorded trace file (or `last` for the most recent run).
    Trace(TraceArgs),

    /// Interactive Lua REPL loaded with the harness environment in dry-run mode.
    #[cfg(feature = "repl")]
    Repl(ReplArgs),
    /// Interactive Lua REPL loaded with the harness environment in dry-run mode.
    #[cfg(not(feature = "repl"))]
    #[command(hide = true, disable_help_flag = true)]
    Repl(ExcludedArgs),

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
