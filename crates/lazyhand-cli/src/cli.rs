use std::ffi::OsStr;
use std::fmt::Write as _;

use clap::{CommandFactory, Parser, Subcommand};

use crate::commands::check::CheckArgs;
use crate::commands::completions::CompletionsArgs;
#[cfg(feature = "daemon")]
use crate::commands::daemon::DaemonArgs;
use crate::commands::grants::GrantsArgs;
use crate::commands::graph::GraphArgs;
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
use crate::commands::workflow::WorkflowArgs;
use crate::commands::workspace::WorkspaceArgs;

const HELP_GROUPS: &[(&str, &[&str])] = &[
    (
        "Getting started",
        &["init", "new", "evolve", "config", "setup", "completions"],
    ),
    ("Build and run", &["run", "tui", "test", "check", "repl"]),
    (
        "Inspect",
        &["graph", "trace", "workflow", "workspace", "spec", "schema"],
    ),
    ("Drafts / permissions", &["grants", "approvals"]),
    ("Remote", &["daemon", "remote"]),
    ("Integrations", &["providers", "mcp"]),
];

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

    /// Create a project from a built-in template.
    New(NewArgs),

    /// Collaboratively create or evolve a workflow.
    Evolve(crate::commands::evolve::EvolveArgs),

    /// Edit user or workspace configuration from the shared form spec.
    Config(crate::commands::config::ConfigArgs),

    /// Install editor support, or report what is already set up.
    #[cfg(feature = "setup")]
    Setup(SetupArgs),

    /// Print or install shell completions.
    Completions(CompletionsArgs),

    /// Run a workflow package.
    Run(Box<RunArgs>),

    /// Explore workspace workflows, run workflows, and review drafts and traces.
    #[cfg(feature = "tui")]
    Tui(TuiArgs),

    /// Run tests/*.test.lua inside the embedded runtime with mocked capabilities.
    Test(TestArgs),

    /// Validate manifest.yaml, prompts, require() modules, and Lua syntax without executing the workflow.
    Check(CheckArgs),

    /// Interactive Lua REPL loaded with the workflow environment in dry-run mode.
    #[cfg(feature = "repl")]
    Repl(ReplArgs),

    /// Write a graph, optionally projected from a recorded run.
    Graph(GraphArgs),

    /// Pretty-print a recorded trace file (or `last` for the most recent run).
    Trace(TraceArgs),

    /// List, check, diff, and promote workspace workflows.
    Workflow(WorkflowArgs),

    /// Manage local workflow workspaces.
    Workspace(WorkspaceArgs),

    /// Print the version-locked manifest, overlay, prompt, and Lua API spec.
    Spec(SpecArgs),

    /// Print the JSON Schema for manifest.yaml.
    Schema,

    /// Promote grants recorded during a run.
    Grants(GrantsArgs),

    /// List or revoke remembered personal approvals.
    Approvals(crate::commands::approvals::ApprovalsArgs),

    /// Serve workflow roots over HTTP.
    #[cfg(feature = "daemon")]
    Daemon(DaemonArgs),

    /// Call a running `lazyhand daemon`.
    #[cfg(feature = "remote")]
    Remote(RemoteArgs),

    /// Inspect and diagnose configured model providers.
    Providers(ProvidersArgs),

    /// Pin or inspect MCP tool contracts.
    Mcp(McpArgs),

    /// Write LuaLS typings (lazyhand.d.lua, .luarc.json), manifest.schema.json, and lazyhand.toml.schema.json into a workflow directory.
    #[cfg_attr(feature = "setup", command(hide = true))]
    InitLsp(InitLspArgs),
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

pub fn top_level_help_requested<I, S>(args: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut args = args.into_iter();
    let _ = args.next();
    match (args.next(), args.next()) {
        (Some(flag), None) => {
            let flag = flag.as_ref();
            flag == "-h" || flag == "--help" || flag == "help"
        }
        _ => false,
    }
}

pub fn grouped_help() -> String {
    let mut cmd = Cli::command();
    cmd = cmd.color(clap::ColorChoice::Never);
    cmd.build();
    let mut out = String::new();
    if let Some(about) = cmd.get_about() {
        let _ = writeln!(out, "{about}");
        out.push('\n');
    }
    let _ = writeln!(out, "Usage: {} <COMMAND>", cmd.get_name());
    let visible: Vec<_> = cmd
        .get_subcommands()
        .filter(|sub| !sub.is_hide_set())
        .collect();
    let width = visible
        .iter()
        .map(|sub| sub.get_name().len())
        .max()
        .unwrap_or(0);
    let mut listed = Vec::new();
    for (heading, names) in HELP_GROUPS {
        let rows: Vec<_> = names
            .iter()
            .filter_map(|name| {
                visible
                    .iter()
                    .copied()
                    .find(|sub| sub.get_name() == *name)
                    .map(|sub| (*name, sub))
            })
            .collect();
        if rows.is_empty() {
            continue;
        }
        let _ = writeln!(out, "\n{heading}:");
        for (name, sub) in rows {
            listed.push(name);
            write_help_row(&mut out, name, sub.get_about(), width);
        }
    }
    let leftover: Vec<_> = visible
        .iter()
        .copied()
        .filter(|sub| {
            let name = sub.get_name();
            name != "help" && !listed.contains(&name)
        })
        .collect();
    if !leftover.is_empty() {
        let _ = writeln!(out, "\nCommands:");
        for sub in leftover {
            write_help_row(&mut out, sub.get_name(), sub.get_about(), width);
        }
    }
    if let Some(help) = visible.iter().copied().find(|sub| sub.get_name() == "help") {
        let _ = writeln!(out);
        write_help_row(&mut out, "help", help.get_about(), width);
    }
    out.push_str("\nOptions:\n");
    out.push_str("  -h, --help     Print help\n");
    out.push_str("  -V, --version  Print version\n");
    out
}

fn write_help_row(
    out: &mut String,
    name: &str,
    about: Option<&clap::builder::StyledStr>,
    width: usize,
) {
    let about = about.map(ToString::to_string).unwrap_or_default();
    let about = about.lines().next().unwrap_or("");
    let _ = writeln!(out, "  {name:<width$}  {about}");
}
