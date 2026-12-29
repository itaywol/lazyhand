//! Static control-flow graph types.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const GRAPH_VERSION: u32 = 1;

pub(super) const LABEL_MAX: usize = 80;

/// Static control-flow graph of `workflow.main`.
///
/// `file` plus `line_start`/`line_end` use the same path and 1-based lines as `flow.line`
/// events, so a visualizer can overlay a live stream without rewriting paths.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Graph {
    pub v: u32,
    pub workflow: String,
    pub version: String,
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
}

/// One node in a [`Graph`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GraphNode {
    pub id: String,
    pub kind: NodeKind,
    pub label: String,
    /// Workflow-relative source path. Matches `flow.line` `file`.
    pub file: String,
    /// First source line, 1-based inclusive. Matches `flow.line` `line`.
    pub line_start: usize,
    /// Last source line, 1-based inclusive.
    pub line_end: usize,
    pub meta: Map<String, Value>,
    /// Resolved `workflow.run` target in an expanded graph.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subgraph: Option<Box<Graph>>,
}

impl GraphNode {
    pub fn step_label(id: &str) -> String {
        truncate(humanize(id))
    }
}

/// How control enters or leaves a node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Entry,
    Branch,
    Loop,
    Capability,
    Judge,
    Permission,
    /// `step(id, fn)`. `meta.id` is present only for a literal ID.
    /// `meta.label`, `meta.description` and `meta.group` come from LuaDoc.
    Step,
    Check,
    Return,
    Exit,
    /// A `workflow.run` call. `meta.target` is the child path.
    Subworkflow,
    /// An `agent.run` call. `meta.prompt_id` is the prompt, and `meta.allow` when it is a static list.
    Agent,
}

/// Detail level for workflow nodes.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphView {
    Steps,
    #[default]
    Detailed,
}

impl NodeKind {
    pub fn visible_in(self, view: GraphView) -> bool {
        match self {
            Self::Entry | Self::Exit | Self::Step | Self::Subworkflow => true,
            Self::Branch
            | Self::Loop
            | Self::Return
            | Self::Check
            | Self::Capability
            | Self::Judge
            | Self::Permission
            | Self::Agent => view == GraphView::Detailed,
        }
    }
}

/// Directed edge between two nodes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphEdge {
    pub from: String,
    pub to: String,
    pub kind: EdgeKind,
}

/// Why control follows an edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EdgeKind {
    Next,
    True,
    False,
    LoopBody,
    LoopExit,
    LoopBack,
}

impl EdgeKind {
    fn as_str(self) -> &'static str {
        match self {
            EdgeKind::Next => "next",
            EdgeKind::True => "true",
            EdgeKind::False => "false",
            EdgeKind::LoopBody => "loop_body",
            EdgeKind::LoopExit => "loop_exit",
            EdgeKind::LoopBack => "loop_back",
        }
    }
}

impl Graph {
    /// Keep source IDs and reconnect visible nodes across hidden paths.
    pub fn filtered(&self, view: GraphView) -> Self {
        let mut graph = self.clone();
        if view == GraphView::Steps {
            graph.filter_steps();
        }
        graph
    }

    fn filter_steps(&mut self) {
        let node_count = self.nodes.len();
        let fallback = !self.nodes.iter().any(|node| node.kind == NodeKind::Step);
        self.nodes.retain_mut(|node| {
            if let Some(child) = &mut node.subgraph {
                child.filter_steps();
            }
            if fallback && let Some(label) = fallback_label(node) {
                node.label = label;
                return true;
            }
            node.kind.visible_in(GraphView::Steps)
        });
        if self.nodes.len() == node_count {
            return;
        }
        let visible: HashSet<_> = self.nodes.iter().map(|node| node.id.as_str()).collect();
        let edges = std::mem::take(&mut self.edges);
        let mut outgoing: HashMap<_, Vec<_>> = HashMap::new();
        for edge in &edges {
            outgoing.entry(&edge.from).or_default().push(edge);
        }
        let mut visited = HashSet::new();
        let mut connections = HashMap::new();
        for edge in &edges {
            if !visible.contains(edge.from.as_str()) {
                continue;
            }
            let mut pending = vec![(&edge.to, edge.kind)];
            while let Some((to, kind)) = pending.pop() {
                if !visited.insert((&edge.from, to, kind)) {
                    continue;
                }
                if visible.contains(to.as_str()) {
                    let index = *connections.entry((&edge.from, to)).or_insert_with(|| {
                        self.edges.push(GraphEdge {
                            from: edge.from.clone(),
                            to: to.clone(),
                            kind,
                        });
                        self.edges.len() - 1
                    });
                    if self.edges[index].kind != kind {
                        self.edges[index].kind = EdgeKind::Next;
                    }
                } else if let Some(next) = outgoing.get(to) {
                    pending.extend(next.iter().rev().map(|e| {
                        let projected = match (kind, e.kind) {
                            (_, EdgeKind::Next) | (EdgeKind::LoopBack, EdgeKind::LoopBody) => kind,
                            (_, other) => other,
                        };
                        (&e.to, projected)
                    }));
                }
            }
        }
        // Only a two-way split has a single decision to which yes/no can refer.
        let mut choices = HashMap::new();
        for edge in &self.edges {
            let entry = choices
                .entry(edge.from.clone())
                .or_insert((0, false, false));
            entry.0 += 1;
            entry.1 |= edge.kind == EdgeKind::True;
            entry.2 |= edge.kind == EdgeKind::False;
        }
        for edge in &mut self.edges {
            let split = choices[&edge.from];
            if (matches!(edge.kind, EdgeKind::True | EdgeKind::False) && split != (2, true, true))
                || (matches!(edge.kind, EdgeKind::LoopExit | EdgeKind::LoopBody) && split.0 == 1)
            {
                edge.kind = EdgeKind::Next;
            }
        }
    }

    /// Render a Mermaid `flowchart TD` diagram.
    ///
    /// Branches are diamonds, loops are stadiums, and `true` / `false` / loop edges are labeled.
    pub fn to_mermaid(&self) -> String {
        let mut out = String::from("flowchart TD\n");
        self.write_mermaid(&mut out, "");
        out
    }

    fn write_mermaid(&self, out: &mut String, prefix: &str) {
        for node in &self.nodes {
            let id = format!("{prefix}{}", node.id);
            if let Some(child) = &node.subgraph {
                out.push_str(&format!(
                    "  subgraph {id}[\"{}\"]\n",
                    mermaid_label(&node.label)
                ));
                child.write_mermaid(out, &format!("{id}_"));
                out.push_str("  end\n");
            } else {
                out.push_str(&mermaid_node(node, &id));
                out.push('\n');
            }
        }
        for edge in &self.edges {
            if edge.kind == EdgeKind::Next {
                out.push_str(&format!(
                    "  {prefix}{} --> {prefix}{}\n",
                    edge.from, edge.to
                ));
            } else {
                out.push_str(&format!(
                    "  {prefix}{} -->|{}| {prefix}{}\n",
                    edge.from,
                    edge.kind.as_str(),
                    edge.to
                ));
            }
        }
    }
}

fn fallback_label(node: &GraphNode) -> Option<String> {
    let key = match node.kind {
        NodeKind::Agent => "prompt_id",
        NodeKind::Judge => "prompt",
        NodeKind::Subworkflow => "target",
        NodeKind::Permission | NodeKind::Capability => "action",
        _ => return None,
    };
    let id = node
        .meta
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or(&node.label);
    Some(truncate(humanize(id.trim_start_matches("./"))))
}

pub(super) fn humanize(id: &str) -> String {
    let label = id.replace(['_', '-', '.'], " ");
    let mut chars = label.trim().chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => id.to_owned(),
    }
}

fn mermaid_node(node: &GraphNode, id: &str) -> String {
    let label = mermaid_label(&node.label);
    match node.kind {
        NodeKind::Branch => format!("  {id}{{\"{label}\"}}"),
        NodeKind::Loop => format!("  {id}([\"{label}\"])"),
        NodeKind::Exit => format!("  {id}((\"{label}\"))"),
        NodeKind::Subworkflow => format!("  {id}[[\"{label}\"]]"),
        NodeKind::Agent => format!("  {id}{{{{\"{label}\"}}}}"),
        _ => format!("  {id}[\"{label}\"]"),
    }
}

fn mermaid_label(label: &str) -> String {
    label.replace(['"', '\\', '|', '#'], "'")
}

pub(super) fn truncate(label: String) -> String {
    if label.chars().count() <= LABEL_MAX {
        return label;
    }
    let mut out: String = label.chars().take(LABEL_MAX - 3).collect();
    out.push_str("...");
    out
}
