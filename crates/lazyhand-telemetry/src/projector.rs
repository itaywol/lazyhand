use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use lazyhand_format::{
    EdgeKind, GraphEdge, GraphNode, GraphView, NodeKind, WORKFLOW_GRAPH_VERSION, WorkflowGraph,
};
use serde_json::{Map, Value};

use crate::{EventKind, GraphEffect, NodeRef, WorkflowEvent};

#[cfg(test)]
mod tests;
mod types;

pub use types::{GraphSnapshot, GraphUsage, NodeSnapshot, NodeStatus};
use types::{State, UsageTotal};

struct Frame {
    graph: WorkflowGraph,
    steps: OnceLock<WorkflowGraph>,
    states: HashMap<String, State>,
    children: HashMap<String, usize>,
    usage: UsageTotal,
    location: Option<(String, usize)>,
    runtime: bool,
    pending_call: Option<String>,
    last_call: Option<String>,
}

struct Span {
    kind: EventKind,
    parent: Option<String>,
    frame: Option<usize>,
    node: Option<String>,
    detail: Option<String>,
    waiting: Option<NodeStatus>,
    reported: bool,
    started: u64,
}

/// Incremental projection shared by live event sinks and replay. Static node IDs
/// are local to each frame; runtime span IDs link callers across run boundaries.
pub struct GraphProjector {
    frames: Vec<Frame>,
    active: HashMap<String, Span>,
    order: Vec<String>,
    now: u64,
    static_frames: usize,
}

impl GraphProjector {
    pub fn new(graph: WorkflowGraph) -> Self {
        let mut projector = Self {
            frames: Vec::new(),
            active: HashMap::new(),
            order: Vec::new(),
            now: 0,
            static_frames: 0,
        };
        projector.add_frame(graph, false);
        projector.static_frames = projector.frames.len();
        projector
    }

    fn add_frame(&mut self, mut graph: WorkflowGraph, runtime: bool) -> usize {
        let index = self.frames.len();
        let mut children = Vec::new();
        let mut states = HashMap::new();
        for node in &mut graph.nodes {
            if let Some(child) = node.subgraph.take() {
                children.push((node.id.clone(), *child));
            }
            states.insert(node.id.clone(), State::default());
        }
        self.frames.push(Frame {
            graph,
            steps: OnceLock::new(),
            states,
            children: HashMap::new(),
            usage: UsageTotal::default(),
            location: None,
            runtime,
            pending_call: None,
            last_call: None,
        });
        for (id, child) in children {
            let child_index = self.add_frame(child, false);
            self.frames[index].children.insert(id, child_index);
        }
        index
    }

    pub fn apply(&mut self, event: &WorkflowEvent) {
        use GraphEffect::*;
        self.now = event.ts_ms;
        match event.graph_effect() {
            None => {}
            SpanStart(reference) => self.start(event, reference, false),
            SpanWait(reference) => self.start(event, reference, true),
            SpanEnd(reference) => self.finish(event, reference),
            SpanProgress(reference) => self.progress(event, reference),
            UsageDelta(reference) => {
                let owner = self.owner(reference);
                let usage = event.data.get("usage").unwrap_or(&event.data);
                self.usage(owner, usage);
            }
        }
    }

    fn owner<'a>(&self, reference: NodeRef<'a>) -> Option<&'a str> {
        if self.active.contains_key(reference.span_id) {
            Some(reference.span_id)
        } else {
            reference.parent_span_id
        }
    }

    fn start(&mut self, event: &WorkflowEvent, reference: NodeRef<'_>, wait: bool) {
        if self.active.contains_key(reference.span_id) {
            return;
        }
        let is_run = event.event == EventKind::RunStarted;
        if is_run && reference.parent_span_id.is_none() {
            self.reset();
        }
        let parent_is_approval = reference
            .parent_span_id
            .and_then(|id| self.active.get(id))
            .is_some_and(|span| span.kind == EventKind::ApprovalRequested);
        let agent_tool = reference.parent_span_id.and_then(|id| {
            let span = self.active.get(id)?;
            (span.kind == EventKind::AgentStart && agent_tool_event(event))
                .then(|| (span.frame, span.node.clone()))
        });
        let (frame, node) = if let Some((agent_frame, agent_node)) = agent_tool {
            self.start_agent_tool(event, agent_frame, agent_node, wait)
        } else {
            let parent = reference.parent_span_id.and_then(|id| self.active.get(id));
            let frame = if is_run && reference.parent_span_id.is_some() {
                parent.and_then(|span| {
                    self.frames[span.frame?]
                        .children
                        .get(span.node.as_ref()?)
                        .copied()
                })
            } else {
                parent.map_or(Some(0), |span| span.frame)
            };
            let node = frame.and_then(|index| {
                if parent_is_approval {
                    return None;
                }
                let frame = &mut self.frames[index];
                let parent_node = parent
                    .filter(|_| !is_run)
                    .and_then(|p| p.node.as_ref())
                    .and_then(|id| frame.graph.nodes.iter().find(|n| &n.id == id));
                let node = frame.match_node(event, reference, parent_node)?;
                let id = node.id.clone();
                let state = frame.states.get_mut(&id)?;
                state.started_at_ms.get_or_insert(event.ts_ms);
                state.status = if is_run {
                    NodeStatus::Ok
                } else {
                    NodeStatus::Running
                };
                (!is_run).then_some(id)
            });
            (frame, node)
        };
        let waiting = wait.then(|| {
            if event.event == EventKind::ApprovalRequested || event.data["kind"] == "approval" {
                NodeStatus::WaitingApproval
            } else {
                NodeStatus::WaitingInput
            }
        });
        let detail = if is_run || (wait && event.data["kind"] != "user_input") {
            None
        } else {
            node.as_ref()
                .and_then(|id| {
                    self.frames[frame?]
                        .graph
                        .nodes
                        .iter()
                        .find(|n| &n.id == id)
                        .map(|n| n.label.clone())
                })
                .or_else(|| event.data["action"].as_str().map(str::to_owned))
        };
        self.order.push(event.span_id.clone());
        self.active.insert(
            event.span_id.clone(),
            Span {
                kind: event.event.clone(),
                parent: event.parent_span_id.clone(),
                frame,
                node,
                detail,
                waiting,
                reported: false,
                started: event.ts_ms,
            },
        );
    }

    fn reset(&mut self) {
        self.active.clear();
        self.order.clear();
        self.frames.truncate(self.static_frames);
        let static_frames = self.static_frames;
        for frame in &mut self.frames {
            frame.location = None;
            frame.usage = UsageTotal::default();
            frame.pending_call = None;
            frame.last_call = None;
            frame.children.retain(|_, child| *child < static_frames);
            for state in frame.states.values_mut() {
                *state = State::default();
            }
        }
    }

    fn start_agent_tool(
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
        frame.states.insert(id.clone(), State::default());
        frame.last_call = Some(id.clone());
        id
    }

    fn finish(&mut self, event: &WorkflowEvent, reference: NodeRef<'_>) {
        if matches!(event.event, EventKind::AgentEnd | EventKind::JudgeFinished)
            && self
                .active
                .get(reference.span_id)
                .is_some_and(|span| !span.reported)
            && event.data["usage"].is_object()
        {
            self.usage(Some(reference.span_id), &event.data["usage"]);
        }
        let Some(span) = self.active.remove(reference.span_id) else {
            return;
        };
        self.order.retain(|id| id != reference.span_id);
        let Some(frame) = span.frame.map(|i| &mut self.frames[i]) else {
            return;
        };
        let status = match event.data["status"].as_str() {
            Some("error" | "cancelled" | "failed") => NodeStatus::Error,
            _ if event.data["outcome"] == "denied" => NodeStatus::Error,
            _ => NodeStatus::Ok,
        };
        if span.kind == EventKind::RunStarted {
            for node in &frame.graph.nodes {
                let state = frame.states.get_mut(&node.id).unwrap();
                if node.kind == NodeKind::Exit {
                    state.status = status;
                    state.started_at_ms = Some(event.ts_ms);
                } else if state.status == NodeStatus::Pending {
                    state.status = NodeStatus::Skipped;
                }
            }
        } else if let Some(id) = span.node {
            let state = frame.states.get_mut(&id).unwrap();
            state.status = status;
            let elapsed = event.data["duration_ms"]
                .as_u64()
                .unwrap_or_else(|| event.ts_ms.saturating_sub(span.started));
            state.duration_ms = state.duration_ms.saturating_add(elapsed);
            if span.kind == EventKind::ApprovalRequested
                && frame.pending_call.as_deref() == Some(id.as_str())
                && status == NodeStatus::Error
            {
                frame.pending_call = None;
            }
        }
    }

    fn progress(&mut self, event: &WorkflowEvent, reference: NodeRef<'_>) {
        if matches!(
            event.event,
            EventKind::InteractionResolved | EventKind::ApprovalResolved
        ) {
            self.finish(event, reference);
            return;
        }
        let id = self.owner(reference);
        let span = id.and_then(|id| self.active.get_mut(id));
        if event.event == EventKind::AgentTurn {
            if let Some(span) = span
                && let Some(turn) = event.data["turn"].as_u64()
            {
                span.detail = Some(format!("agent turn {turn}"));
            }
            return;
        }
        let Some(index) = span.map_or(Some(0), |span| span.frame) else {
            return;
        };
        let frame = &mut self.frames[index];
        if let Some((file, line)) = reference.source_loc {
            frame.location = Some((file.into(), line));
        }
        if let Some(id) = frame
            .match_node(event, reference, None)
            .map(|n| n.id.clone())
        {
            let state = frame.states.get_mut(&id).unwrap();
            state.started_at_ms.get_or_insert(event.ts_ms);
            state.status = if event.data["passed"] == false {
                NodeStatus::Error
            } else {
                NodeStatus::Ok
            };
        }
    }

    fn usage(&mut self, owner: Option<&str>, usage: &Value) {
        if let Some(span) = owner.and_then(|id| self.active.get_mut(id)) {
            span.reported = true;
        }
        let mut frames = HashSet::from([0]);
        for span in ancestors(&self.active, owner) {
            if let Some(i) = span.frame {
                frames.insert(i);
                if let Some(id) = &span.node {
                    self.frames[i].states.get_mut(id).unwrap().usage.add(usage);
                }
            }
        }
        for i in frames {
            self.frames[i].usage.add(usage);
        }
    }

    pub fn snapshot(&self, view: GraphView) -> GraphSnapshot {
        self.snapshot_frame(0, view)
    }

    fn snapshot_frame(&self, index: usize, view: GraphView) -> GraphSnapshot {
        let frame = &self.frames[index];
        let graph = frame.view(view);
        let mut nodes: Vec<_> = graph
            .nodes
            .iter()
            .cloned()
            .map(|node| {
                let state = &frame.states[&node.id];
                let mut status = state.status;
                let mut duration_ms = state.duration_ms;
                let mut active_detail = None;
                if status == NodeStatus::Running {
                    for id in &self.order {
                        let span = &self.active[id];
                        let matches =
                            |s: &Span| s.frame == Some(index) && s.node.as_ref() == Some(&node.id);
                        if matches(span) {
                            duration_ms =
                                duration_ms.saturating_add(self.now.saturating_sub(span.started));
                            if span.kind == EventKind::AgentStart {
                                active_detail.clone_from(&span.detail);
                            }
                        } else if !ancestors(&self.active, span.parent.as_deref()).any(matches) {
                            continue;
                        } else if span.detail.is_some() {
                            active_detail.clone_from(&span.detail);
                        }
                        if let Some(waiting) = span.waiting {
                            status = waiting;
                        }
                    }
                }
                let subgraph = frame.children.get(&node.id).map(|i| {
                    let child_view = if self.frames[*i].runtime {
                        GraphView::Detailed
                    } else {
                        view
                    };
                    Box::new(self.snapshot_frame(*i, child_view))
                });
                NodeSnapshot {
                    node,
                    status,
                    started_at_ms: state.started_at_ms,
                    duration_ms,
                    usage: state.usage.value.clone(),
                    active_detail,
                    subgraph,
                }
            })
            .collect();
        if view == GraphView::Steps && !frame.runtime {
            self.attach_hidden_agent_calls(index, &mut nodes);
        }
        GraphSnapshot {
            schema: "lazyhand.graph/1",
            harness: graph.harness.clone(),
            version: graph.version.clone(),
            nodes,
            edges: graph.edges.clone(),
            usage: frame.usage.value.clone(),
        }
    }

    fn attach_hidden_agent_calls(&self, index: usize, nodes: &mut [NodeSnapshot]) {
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

impl Frame {
    fn view(&self, view: GraphView) -> &WorkflowGraph {
        if self.runtime {
            return &self.graph;
        }
        match view {
            GraphView::Detailed => &self.graph,
            GraphView::Steps => self
                .steps
                .get_or_init(|| self.graph.filtered(GraphView::Steps)),
        }
    }
}

fn agent_tool_event(event: &WorkflowEvent) -> bool {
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

fn ancestors<'a>(
    active: &'a HashMap<String, Span>,
    id: Option<&str>,
) -> impl Iterator<Item = &'a Span> {
    std::iter::successors(id.and_then(|id| active.get(id)), |span| {
        span.parent.as_ref().and_then(|id| active.get(id))
    })
    .take(active.len())
}

impl Frame {
    fn match_node(
        &self,
        event: &WorkflowEvent,
        reference: NodeRef<'_>,
        parent: Option<&GraphNode>,
    ) -> Option<&GraphNode> {
        use EventKind::*;
        use NodeKind::*;
        let data = &event.data;
        let location = reference
            .source_loc
            .or_else(|| self.location.as_ref().map(|(f, n)| (f.as_str(), *n)));
        let matches = |node: &GraphNode| {
            let meta = |key: &str| node.meta.get(key).and_then(Value::as_str);
            let equal = |key: &str, value: &Value| meta(key).is_none_or(|v| value == v);
            if let Some(parent) = parent
                && (parent.kind == Agent
                    || (parent.kind == Step
                        && !(parent.line_start..=parent.line_end).contains(&node.line_start)))
            {
                return false;
            }
            match event.event {
                RunStarted => node.kind == Entry,
                StepStarted => {
                    node.kind == Step
                        && reference.step_id.is_some()
                        && meta("id").or_else(|| meta("name")) == reference.step_id
                }
                JudgeStarted => node.kind == Judge && equal("prompt", &data["prompt"]),
                AgentStart => node.kind == Agent && equal("prompt_id", &data["prompt"]),
                CapabilityStarted if data["action"] == "harness.run" => {
                    node.kind == Subharness && equal("target", &data["target"])
                }
                CapabilityStarted => node.kind == Capability && equal("action", &data["action"]),
                McpCall | McpList | McpSearch => {
                    node.kind == Capability
                        && meta("action") == Some(event.event.as_str())
                        && equal("tool", &data["tool"])
                        && equal("server", &data["server"])
                }
                CheckRecorded => node.kind == Check && equal("check", &data["name"]),
                InteractionRequested if data["kind"] == "user_input" => {
                    node.kind == Capability
                        && meta("action") == Some("input.ask")
                        && equal("prompt", &data["prompt"])
                }
                ApprovalRequested | InteractionRequested => {
                    node.kind == Permission
                        && parent.is_none_or(|n| n.kind == Step)
                        && equal("action", &data["action"])
                }
                FlowLine => {
                    matches!(node.kind, Branch | Loop | Return)
                        && location == Some((&node.file, node.line_start))
                }
                _ => false,
            }
        };
        self.graph
            .nodes
            .iter()
            .filter(|node| matches(node))
            .min_by_key(|node| {
                let at_line = location.is_some_and(|(file, line)| {
                    file == node.file && (node.line_start..=node.line_end).contains(&line)
                });
                let target = data["target"].as_str().unwrap_or_default();
                let matches_target = ["program", "path", "url", "target"].iter().any(|key| {
                    node.meta
                        .get(*key)
                        .and_then(Value::as_str)
                        .is_some_and(|value| target.ends_with(value.trim_start_matches("./")))
                });
                (
                    !at_line,
                    !matches_target,
                    self.states[&node.id].started_at_ms.is_some(),
                )
            })
    }
}
