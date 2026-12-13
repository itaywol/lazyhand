pub(crate) mod check;
pub(crate) mod grants;
pub(crate) mod graph;
pub(crate) mod harness;
pub(crate) mod init;
pub(crate) mod init_lsp;
pub(crate) mod mcp;
pub(crate) mod providers;
pub(crate) mod repl;
pub(crate) mod run;
pub(crate) mod spec;
pub(crate) mod test;
pub(crate) mod trace;

use std::process::ExitCode;

use anyhow::Result;
use lazyhand_format::generate_manifest_schema;

use crate::cli::Commands;

pub(crate) async fn dispatch(command: Commands) -> Result<ExitCode> {
    match command {
        Commands::Init(args) => init::execute(args),
        Commands::Check(args) => check::execute(args).await,
        Commands::Graph(args) => graph::execute(args),
        Commands::Run(args) => run::execute(args).await,
        Commands::Test(args) => test::execute(args).await,
        Commands::Trace(args) => trace::execute(args),
        Commands::Repl(args) => repl::execute(args).await,
        Commands::Providers(args) => providers::execute(args).await,
        Commands::InitLsp(args) => init_lsp::execute(args),
        Commands::Schema => {
            let schema = generate_manifest_schema();
            println!("{}", serde_json::to_string_pretty(&schema)?);
            Ok(ExitCode::SUCCESS)
        }
        Commands::Grants(args) => grants::execute(args),
        Commands::Spec(args) => spec::execute(args),
        Commands::Harness(args) => harness::execute(args).await,
        Commands::Mcp(args) => mcp::execute(args).await,
    }
}
