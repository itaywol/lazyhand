use lazyhand_format::{
    EdgeKind, GraphEdge, GraphNode, GraphView, NodeKind, WORKFLOW_GRAPH_VERSION, WorkflowGraph,
};
use serde_json::{Map, Value};

use super::{GraphProjector, NodeSnapshot, NodeStatus};
use crate::{EventKind, WorkflowEvent};

impl GraphProjector {
    pub(super) fn start_agent_tool(
        &mut self,
        event: &WorkflowEvent,
        parent_frame: Option<usize>,
        agent_id: Option<String>,
        wait: bool,
    ) -> (Option<usize>, Option<String>) {
        let Some(parent_frame) = parent_frame else {
            return (None, None);
        };
        let Some(agent_id) = agent_id else {
            return (None, None);
        };
        let child = self.ensure_agent_frame(parent_frame, &agent_id);
        let action = tool_action(event);
        let reuse = (!wait)
            .then(|| self.frames[child].pending_call.clone())
            .flatten()
            .filter(|id| {
                self.frames[child]
                    .graph
                    .nodes
                    .iter()
                    .find(|node| &node.id == id)
                    .and_then(|node| node.meta.get("action"))
                    .and_then(Value::as_str)
                    == Some(action.as_str())
            });
        let id = if let Some(id) = reuse {
            self.frames[child].pending_call = None;
            id
        } else {
            self.push_agent_call(child, parent_frame, &agent_id, event, &action)
        };
        let state = self.frames[child].states.get_mut(&id).unwrap();
        state.started_at_ms.get_or_insert(event.ts_ms);
        state.status = if wait {
            NodeStatus::WaitingApproval
        } else {
            NodeStatus::Running
        };
        if wait {
            self.frames[child].pending_call = Some(id.clone());
        }
        (Some(child), Some(id))
    }

    fn ensure_agent_frame(&mut self, parent_frame: usize, agent_id: &str) -> usize {
        if let Some(&index) = self.frames[parent_frame].children.get(agent_id) {
            return index;
        }
        let parent = &self.frames[parent_frame].graph;
        let graph = WorkflowGraph {
            v: WORKFLOW_GRAPH_VERSION,
            harness: parent.harness.clone(),
            version: parent.version.clone(),
            nodes: Vec::new(),
            edges: Vec::new(),
        };
        let index = self.add_frame(graph, true);
        self.frames[parent_frame]
            .children
            .insert(agent_id.to_string(), index);
        index
    }

    fn push_agent_call(
        &mut self,
        child: usize,
        parent_frame: usize,
        agent_id: &str,
        event: &WorkflowEvent,
        action: &str,
    ) -> String {
        let agent = self.frames[parent_frame]
            .graph
            .nodes
            .iter()
            .find(|node| node.id == agent_id);
        let file = agent
            .map(|node| node.file.clone())
            .unwrap_or_else(|| "harness.lua".into());
        let line = agent.map(|node| node.line_start).unwrap_or(1);
        let target = event.data["target"]
            .as_str()
            .or_else(|| event.data["tool"].as_str())
            .or_else(|| event.data["prompt"].as_str())
            .unwrap_or("");
        let label = if target.is_empty() {
            action.to_string()
        } else {
            format!("{action} {target}")
        };
        let frame = &mut self.frames[child];
        let id = format!("t{}", frame.graph.nodes.len());
        let mut meta = Map::new();
        meta.insert("action".into(), Value::String(action.to_string()));
        if !target.is_empty() {
            meta.insert("target".into(), Value::String(target.to_string()));
        }
        if let Some(previous) = frame.last_call.clone() {
            frame.graph.edges.push(GraphEdge {
                from: previous,
                to: id.clone(),
                kind: EdgeKind::Next,
            });
        }
        frame.graph.nodes.push(GraphNode {
            id: id.clone(),
            kind: if event.event == EventKind::ApprovalRequested {
                NodeKind::Permission
            } else {
                NodeKind::Capability
            },
            label,
            file,
            line_start: line,
            line_end: line,
            meta,
            subgraph: None,
        });
        frame.states.insert(id.clone(), super::State::default());
        frame.last_call = Some(id.clone());
        id
    }

    pub(super) fn attach_hidden_agent_calls(&self, index: usize, nodes: &mut [NodeSnapshot]) {
        let frame = &self.frames[index];
        for agent in &frame.graph.nodes {
            if agent.kind != NodeKind::Agent {
                continue;
            }
            let Some(&child) = frame.children.get(&agent.id) else {
                continue;
            };
            if self.frames[child].graph.nodes.is_empty() {
                continue;
            }
            if nodes.iter().any(|node| node.node.id == agent.id) {
                continue;
            }
            let subgraph = Box::new(self.snapshot_frame(child, GraphView::Detailed));
            if let Some(step) = nodes.iter_mut().find(|node| {
                node.node.kind == NodeKind::Step
                    && node.node.file == agent.file
                    && node.node.line_start <= agent.line_start
                    && agent.line_end <= node.node.line_end
                    && node.subgraph.is_none()
            }) {
                step.subgraph = Some(subgraph);
            }
        }
    }
}

pub(super) fn agent_tool_event(event: &WorkflowEvent) -> bool {
    matches!(
        event.event,
        EventKind::CapabilityStarted
            | EventKind::McpCall
            | EventKind::McpList
            | EventKind::McpSearch
            | EventKind::JudgeStarted
            | EventKind::ApprovalRequested
    )
}

fn tool_action(event: &WorkflowEvent) -> String {
    event.data["action"]
        .as_str()
        .or_else(|| event.data["capability"].as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| event.event.as_str().to_string())
}
