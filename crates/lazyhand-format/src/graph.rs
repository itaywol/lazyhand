//! Static control-flow graph of `harness.main`.

mod ast;
mod build;
mod builder;
mod calls;
mod model;

#[cfg(test)]
mod tests;

pub use build::{build_expanded_workflow_graph, build_workflow_graph};
pub use model::{
    EdgeKind, GraphEdge, GraphNode, GraphView, NodeKind, WORKFLOW_GRAPH_VERSION, WorkflowGraph,
};
