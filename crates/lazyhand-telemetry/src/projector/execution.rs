use lazyhand_format::{EdgeKind, GraphEdge, GraphNode, GraphView, NodeKind};
use serde_json::{Map, Value, json};

use super::{Frame, GraphProjector, GraphSnapshot, NodeStatus, State};
use crate::{EventKind, GraphEvent, NodeRef};

fn next(from: &str, to: &str) -> GraphEdge {
    GraphEdge {
        from: from.into(),
        to: to.into(),
        kind: EdgeKind::Next,
    }
}

impl Frame {
    pub(super) fn observe(
        &mut self,
        event: &GraphEvent,
        reference: NodeRef<'_>,
        owner: Option<&str>,
        matched: Option<String>,
    ) -> Option<String> {
        let id = matched.or_else(|| self.add_observed(event, reference, owner))?;
        if event.event == EventKind::StepStarted {
            let previous = self.last_step.take().or_else(|| {
                self.graph
                    .nodes
                    .iter()
                    .find(|n| n.kind == NodeKind::Entry)
                    .map(|n| n.id.clone())
            });
            if let Some(from) = previous {
                self.link_observed_step(&from, &id);
            }
            self.last_step = Some(id.clone());
            self.members.remove(&id);
        } else if let Some(owner) = owner
            && self.graph.nodes.iter().any(|n| {
                n.id == id
                    && matches!(
                        n.kind,
                        NodeKind::Agent
                            | NodeKind::Judge
                            | NodeKind::Capability
                            | NodeKind::Permission
                    )
            })
        {
            let calls = self.members.entry(owner.to_owned()).or_default();
            calls.retain(|call| call != &id);
            calls.push(id.clone());
        }
        Some(id)
    }

    fn link_observed_step(&mut self, from: &str, to: &str) {
        if from != to
            && self.graph.nodes.iter().any(|n| {
                (n.id == from || n.id == to) && n.meta.get("runtime") == Some(&Value::Bool(true))
            })
            && !self
                .graph
                .edges
                .iter()
                .any(|e| e.from == from && e.to == to)
        {
            self.graph.edges.push(next(from, to));
            self.steps.take();
        }
    }

    pub(super) fn close_observed_path(&mut self) {
        if let Some(from) = self.last_step.take()
            && let Some(exit) = self
                .graph
                .nodes
                .iter()
                .find(|n| n.kind == NodeKind::Exit)
                .map(|n| n.id.clone())
        {
            self.link_observed_step(&from, &exit);
        }
    }

    fn add_observed(
        &mut self,
        event: &GraphEvent,
        reference: NodeRef<'_>,
        owner: Option<&str>,
    ) -> Option<String> {
        use EventKind::*;
        let mut meta = Map::new();
        let data = &event.data;
        let (kind, label) = match event.event {
            StepStarted => {
                let name = reference.step_id.filter(|s| !s.is_empty())?;
                meta.insert("id".into(), json!(name));
                meta.insert("name".into(), json!(name));
                let label = GraphNode::step_label(name);
                let mut candidates = self.graph.nodes.iter_mut().filter(|node| {
                    node.kind == NodeKind::Step
                        && !node.meta.contains_key("id")
                        && !node.meta.contains_key("name")
                        && (reference.source_loc.is_some() || node.meta.contains_key("label"))
                        && node.meta.get("step_owner").and_then(Value::as_str) == owner
                        && reference.source_loc.is_none_or(|(file, line)| {
                            file == node.file && (node.line_start..=node.line_end).contains(&line)
                        })
                });
                if let Some(node) = candidates.next()
                    && candidates.next().is_none()
                {
                    node.meta.extend(meta);
                    if node.label == "step" {
                        node.label = label;
                    }
                    self.steps.take();
                    return Some(node.id.clone());
                }
                (NodeKind::Step, label)
            }
            AgentStart | JudgeStarted if owner.is_some() => {
                let prompt = data["prompt"].as_str()?;
                if event.event == AgentStart {
                    meta.insert("prompt_id".into(), json!(prompt));
                    (NodeKind::Agent, format!("agent.run {prompt}"))
                } else {
                    meta.insert("prompt".into(), json!(prompt));
                    (NodeKind::Judge, format!("judge {prompt}"))
                }
            }
            CapabilityStarted | McpCall | McpSearch | McpList | InteractionRequested
            | ApprovalRequested
                if owner.is_some() =>
            {
                let action = match event.event {
                    InteractionRequested if data["kind"] == "plan_review" => "input.plan",
                    InteractionRequested if data["kind"] == "user_input" => {
                        data["action"].as_str().unwrap_or("input.ask")
                    }
                    _ => data["action"].as_str().unwrap_or(event.event.as_str()),
                };
                if action == "workflow.run" {
                    return None;
                }
                meta.insert("action".into(), json!(action));
                if event.event == ApprovalRequested || data["kind"] == "approval" {
                    (NodeKind::Permission, format!("Approve {action}"))
                } else {
                    (NodeKind::Capability, action.to_owned())
                }
            }
            _ => return None,
        };
        meta.insert("runtime".into(), json!(true));
        if let Some(owner) = owner {
            meta.insert("step_owner".into(), json!(owner));
        }
        let mut number = self.graph.nodes.len();
        let mut id = format!("live{number}");
        while self.states.contains_key(&id) {
            number += 1;
            id = format!("live{number}");
        }
        let (file, line) = reference.source_loc.unwrap_or(("workflow.lua", 1));
        let node = GraphNode {
            id: id.clone(),
            kind,
            label,
            file: file.into(),
            line_start: line,
            line_end: line,
            meta,
            subgraph: None,
        };
        let anchor = if kind == NodeKind::Step {
            self.last_step.as_deref()
        } else {
            owner
        };
        let start = anchor
            .and_then(|id| self.graph.nodes.iter().position(|n| n.id == id))
            .map_or(0, |i| i + 1);
        let position = self
            .graph
            .nodes
            .iter()
            .enumerate()
            .skip(start)
            .find(|(_, n)| matches!(n.kind, NodeKind::Step | NodeKind::Exit))
            .map(|(i, _)| i)
            .unwrap_or(self.graph.nodes.len());
        self.graph.nodes.insert(position, node);
        self.states.insert(id.clone(), State::default());
        if kind != NodeKind::Step
            && let Some(owner) = owner
        {
            let previous = self
                .members
                .get(owner)
                .and_then(|ids| ids.last())
                .map_or(owner, String::as_str);
            self.graph.edges.push(next(previous, &id));
        }
        self.steps.take();
        Some(id)
    }
}

impl GraphProjector {
    pub(super) fn step_activity(&self, index: usize, step: &str) -> Option<GraphSnapshot> {
        let frame = &self.frames[index];
        let nodes: Vec<_> = frame
            .members
            .get(step)?
            .iter()
            .filter_map(|id| {
                let node = frame.graph.nodes.iter().find(|node| &node.id == id)?;
                if frame.states[id].status == NodeStatus::Ok
                    && node
                        .meta
                        .get("action")
                        .and_then(Value::as_str)
                        .is_some_and(|s| s.starts_with("introspect."))
                {
                    return None;
                }
                Some(self.snapshot_node(index, GraphView::Detailed, node.clone()))
            })
            .collect();
        if nodes.is_empty() {
            return None;
        }
        let edges = nodes
            .windows(2)
            .map(|pair| next(&pair[0].node.id, &pair[1].node.id))
            .collect();
        Some(GraphSnapshot {
            schema: "lazyhand.graph/1",
            workflow: frame.graph.workflow.clone(),
            version: frame.graph.version.clone(),
            nodes,
            edges,
            usage: frame.states[step].usage.value.clone(),
        })
    }
}
