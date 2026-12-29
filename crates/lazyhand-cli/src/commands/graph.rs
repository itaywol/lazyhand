use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result};
use camino::Utf8Path;
use clap::{Args, ValueEnum};
use lazyhand_format::{
    GRAPH_VERSION, Graph, GraphView, WorkflowPackage, build_expanded_graph, build_graph,
};
use lazyhand_telemetry::{GraphProjector, GraphSnapshot, read_events};

use crate::commands::resolve_workflow_dir;
use crate::trace_io::{resolve_last_trace_path_with_state_dir, resolve_resume_path_with_state_dir};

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
    /// Path to the workflow folder (defaults to the current directory if it is a workflow).
    pub(crate) dir: Option<PathBuf>,

    /// Graph output format.
    #[arg(long, value_enum, default_value = "json")]
    pub(crate) format: GraphFormat,

    /// Show steps and subworkflows, or the detailed control flow.
    #[arg(long, value_enum, default_value = "detailed")]
    view: View,

    /// Inline statically resolvable child workflows.
    #[arg(long)]
    expand: bool,

    /// Overlay a graph event stream, span trace, or the last saved run.
    #[arg(long, value_name = "JSONL|last")]
    from_trace: Option<PathBuf>,

    /// Write the graph to this path instead of stdout.
    #[arg(long)]
    pub(crate) output: Option<PathBuf>,
}

pub(crate) fn load_graph(pkg: &WorkflowPackage, expand: bool) -> Result<Graph> {
    Ok(if expand {
        build_expanded_graph(pkg)?
    } else {
        build_graph(pkg)?
    })
}

pub(crate) fn execute(args: GraphArgs) -> Result<ExitCode> {
    let dir = resolve_workflow_dir(args.dir)?;
    let utf8 = Utf8Path::from_path(&dir).context("workflow path is not valid UTF-8")?;
    let pkg = WorkflowPackage::load(utf8)?;
    let graph = load_graph(&pkg, args.expand)?;
    let view = match args.view {
        View::Steps => GraphView::Steps,
        View::Detailed => GraphView::Detailed,
    };
    let body = if let Some(from_trace) = args.from_trace {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let state = lazyhand_secrets::state_dir();
        let path = resolve_from_trace_path(state.as_deref(), &cwd, &pkg, from_trace);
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
        let graph = if super::evolve::install::is_author(pkg.root.as_std_path()) {
            graph.for_authoring(true)
        } else {
            graph
        };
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

fn annotated_graph(snapshot: GraphSnapshot) -> Graph {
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
    Graph {
        v: GRAPH_VERSION,
        workflow: snapshot.workflow,
        version: snapshot.version,
        nodes,
        edges: snapshot.edges,
    }
}

fn resolve_from_trace_path(
    state_dir: Option<&Path>,
    cwd: &Path,
    pkg: &WorkflowPackage,
    from_trace: PathBuf,
) -> PathBuf {
    if from_trace == Path::new("last") {
        return resolve_last_trace_path_with_state_dir(state_dir, cwd);
    }
    if !from_trace.exists()
        && let Some(raw) = from_trace.to_str()
        && let Ok(found) = resolve_resume_path_with_state_dir(state_dir, cwd, pkg, raw)
    {
        return found;
    }
    from_trace
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_trace_last_uses_project_scoped_history_with_legacy_fallback() {
        let tmp = tempfile::tempdir().unwrap();
        let state = tmp.path().join("state");
        let wf = tmp.path().join("wf");
        let proj = tmp.path().join("proj");
        std::fs::create_dir_all(&wf).unwrap();
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(
            wf.join("manifest.yaml"),
            "schema: lazyhand/1\nname: demo\nversion: 0.1.0\n",
        )
        .unwrap();
        std::fs::write(
            wf.join("workflow.lua"),
            "function workflow.main() return {} end\n",
        )
        .unwrap();
        let pkg = WorkflowPackage::load(Utf8Path::from_path(&wf).unwrap()).unwrap();

        let legacy = proj.join(".lazyhand/last-trace.jsonl");
        std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        std::fs::write(&legacy, "").unwrap();
        assert_eq!(
            resolve_from_trace_path(Some(&state), &proj, &pkg, PathBuf::from("last")),
            legacy
        );
    }
}
