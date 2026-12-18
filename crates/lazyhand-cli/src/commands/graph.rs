use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result};
use camino::Utf8Path;
use clap::{Args, ValueEnum};
use lazyhand_format::{
    GraphView, HarnessPackage, WORKFLOW_GRAPH_VERSION, WorkflowGraph,
    build_expanded_workflow_graph, build_workflow_graph,
};
use lazyhand_telemetry::{GraphProjector, GraphSnapshot, read_events};

use crate::commands::resolve_harness_dir;
use crate::trace_io::default_last_trace_path;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, ValueEnum)]
pub(crate) enum GraphFormat {
    #[default]
    Json,
    Mermaid,
}

#[derive(Copy, Clone, Debug, ValueEnum)]
enum View {
    Steps,
    Detailed,
}

#[derive(Args)]
pub(crate) struct GraphArgs {
    /// Path to the harness folder (defaults to the current directory if it is a harness).
    pub(crate) dir: Option<PathBuf>,

    /// Graph output format.
    #[arg(long, value_enum, default_value = "json")]
    pub(crate) format: GraphFormat,

    /// Show steps and subharnesses, or the detailed control flow.
    #[arg(long, value_enum, default_value = "detailed")]
    view: View,

    /// Inline statically resolvable child harnesses.
    #[arg(long)]
    expand: bool,

    /// Overlay a workflow event stream, span trace, or the last saved run.
    #[arg(long, value_name = "JSONL|last")]
    from_trace: Option<PathBuf>,

    /// Write the graph to this path instead of stdout.
    #[arg(long)]
    pub(crate) output: Option<PathBuf>,
}

pub(crate) fn load_graph(pkg: &HarnessPackage, expand: bool) -> Result<WorkflowGraph> {
    Ok(if expand {
        build_expanded_workflow_graph(pkg)?
    } else {
        build_workflow_graph(pkg)?
    })
}

pub(crate) fn execute(args: GraphArgs) -> Result<ExitCode> {
    let dir = resolve_harness_dir(args.dir)?;
    let utf8 = Utf8Path::from_path(&dir).context("harness path is not valid UTF-8")?;
    let pkg = HarnessPackage::load(utf8)?;
    let graph = load_graph(&pkg, args.expand)?;
    let view = match args.view {
        View::Steps => GraphView::Steps,
        View::Detailed => GraphView::Detailed,
    };
    let body = if let Some(mut path) = args.from_trace {
        if path == Path::new("last") {
            path = default_last_trace_path();
        }
        let mut projector = GraphProjector::new(graph);
        for event in read_events(&path).with_context(|| format!("reading {}", path.display()))? {
            projector.apply(&event);
        }
        let snapshot = projector.snapshot(view);
        match args.format {
            GraphFormat::Json => serde_json::to_string_pretty(&snapshot)?,
            GraphFormat::Mermaid => annotated_graph(snapshot).to_mermaid(),
        }
    } else {
        let graph = graph.filtered(view);
        match args.format {
            GraphFormat::Json => serde_json::to_string_pretty(&graph)?,
            GraphFormat::Mermaid => graph.to_mermaid(),
        }
    };
    let text = if body.ends_with('\n') {
        body
    } else {
        format!("{body}\n")
    };
    if let Some(path) = &args.output {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, text)?;
    } else {
        print!("{text}");
    }
    Ok(ExitCode::SUCCESS)
}

fn annotated_graph(snapshot: GraphSnapshot) -> WorkflowGraph {
    let nodes = snapshot
        .nodes
        .into_iter()
        .map(|state| {
            let mut node = state.node;
            node.label.push_str(&format!(
                " · {} · {}ms",
                state.status.as_str(),
                state.duration_ms
            ));
            if state.usage.tokens() != 0 {
                node.label
                    .push_str(&format!(" · {} tokens", state.usage.tokens()));
            }
            if let Some(cost) = state.usage.cost {
                node.label.push_str(&format!(" · cost {cost}"));
            }
            node.subgraph = state
                .subgraph
                .map(|child| Box::new(annotated_graph(*child)));
            node
        })
        .collect();
    WorkflowGraph {
        v: WORKFLOW_GRAPH_VERSION,
        harness: snapshot.harness,
        version: snapshot.version,
        nodes,
        edges: snapshot.edges,
    }
}
