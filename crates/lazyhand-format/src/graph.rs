//! Static control-flow graph of `workflow.main`.

mod ast;
mod build;
mod builder;
mod calls;
mod mode;
mod model;

#[cfg(test)]
mod tests;

pub use build::{build_expanded_graph, build_graph};
pub use model::{EdgeKind, GRAPH_VERSION, Graph, GraphEdge, GraphNode, GraphView, NodeKind};
