use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use lazyhand_format::{Graph, GraphNode, GraphView, NodeKind};
use serde_json::Value;

use crate::{EventKind, GraphEffect, GraphEvent, NodeRef};

mod agent_calls;
mod execution;
#[cfg(test)]
mod tests;
mod types;

pub use types::{GraphSnapshot, GraphUsage, NodeSnapshot, NodeStatus};
use types::{State, UsageTotal};

struct Frame {
    graph: Graph,
    steps: OnceLock<Graph>,
    states: HashMap<String, State>,
    children: HashMap<String, usize>,
    usage: UsageTotal,
    location: Option<(String, usize)>,
    runtime: bool,
    pending_call: Option<String>,
    last_call: Option<String>,
    last_step: Option<String>,
    members: HashMap<String, Vec<String>>,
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
    template: Graph,
}

impl GraphProjector {
    pub fn new(graph: Graph) -> Self {
        let mut projector = Self {
            frames: Vec::new(),
            active: HashMap::new(),
            order: Vec::new(),
            now: 0,
            template: graph.clone(),
        };
        projector.add_frame(graph, false);
        projector
    }

    fn add_frame(&mut self, mut graph: Graph, runtime: bool) -> usize {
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
            last_step: None,
            members: HashMap::new(),
        });
        for (id, child) in children {
            let child_index = self.add_frame(child, false);
            self.frames[index].children.insert(id, child_index);
        }
        index
    }

    pub fn apply(&mut self, event: &GraphEvent) {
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

    fn start(&mut self, event: &GraphEvent, reference: NodeRef<'_>, wait: bool) {
        if self.active.contains_key(reference.span_id) {
            return;
        }
        let is_run = event.event == EventKind::RunStarted;
        if is_run && reference.parent_span_id.is_none() {
            self.reset(event.data["authoring"].as_bool());
        }
        let parent_is_approval = reference
            .parent_span_id
            .and_then(|id| self.active.get(id))
            .is_some_and(|span| span.kind == EventKind::ApprovalRequested);
        let agent_tool = reference.parent_span_id.and_then(|id| {
            let span = self.active.get(id)?;
            (span.kind == EventKind::AgentStart && agent_calls::agent_tool_event(event))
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
                let owner = ancestors(&self.active, reference.parent_span_id)
                    .find(|span| span.frame == Some(index) && span.kind == EventKind::StepStarted)
                    .and_then(|span| span.node.as_deref());
                let matched = frame
                    .match_node(event, reference, parent_node)
                    .map(|n| n.id.clone());
                let id = frame.observe(event, reference, owner, matched)?;
                let state = frame.states.get_mut(&id)?;
                if matches!(event.event, EventKind::AgentStart | EventKind::JudgeStarted) {
                    state.prompt = event.data["prompt"].as_str().map(str::to_owned);
                }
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
        let detail = if is_run || wait {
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

    pub fn reset(&mut self, authoring: Option<bool>) {
        self.active.clear();
        self.order.clear();
        self.frames.clear();
        let graph = self.template.clone();
        let graph = match authoring {
            Some(mode) => graph.for_authoring(mode),
            None => graph,
        };
        self.add_frame(graph, false);
    }

    fn finish(&mut self, event: &GraphEvent, reference: NodeRef<'_>) {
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
            Some("error" | "cancelled" | "failed" | "interrupted") => NodeStatus::Error,
            _ if event.data["outcome"] == "denied" => NodeStatus::Error,
            _ => NodeStatus::Ok,
        };
        if span.kind == EventKind::RunStarted {
            let unsuccessful = status == NodeStatus::Error;
            frame.close_observed_path();
            for node in &frame.graph.nodes {
                let state = frame.states.get_mut(&node.id).unwrap();
                if node.kind == NodeKind::Exit {
                    state.status = status;
                    state.started_at_ms = Some(event.ts_ms);
                } else if state.status == NodeStatus::Pending {
                    state.status = NodeStatus::Skipped;
                } else if unsuccessful
                    && matches!(
                        state.status,
                        NodeStatus::Running
                            | NodeStatus::WaitingApproval
                            | NodeStatus::WaitingInput
                    )
                {
                    state.status = NodeStatus::Error;
                }
            }
        } else if let Some(id) = span.node.clone() {
            let state = frame.states.get_mut(&id).unwrap();
            state.status = status;
            let elapsed = event.data["duration_ms"]
                .as_u64()
                .unwrap_or_else(|| event.ts_ms.saturating_sub(span.started));
            state.duration_ms = state.duration_ms.saturating_add(elapsed);
            if let Some(source) = event.data["source"].as_str()
                && !source.is_empty()
            {
                state.source = Some(source.to_owned());
            }
            if span.kind == EventKind::ApprovalRequested
                && frame.pending_call.as_deref() == Some(id.as_str())
                && status == NodeStatus::Error
            {
                frame.pending_call = None;
            }
        }
        if span.kind == EventKind::ApprovalRequested
            && let Some(source) = event.data["source"].as_str()
            && !source.is_empty()
        {
            self.attach_approval_source(&span, source);
        }
    }

    fn attach_approval_source(&mut self, span: &Span, source: &str) {
        let mut targets = Vec::new();
        if let (Some(frame), Some(node)) = (span.frame, span.node.clone()) {
            targets.push((frame, node));
        }
        if let Some(capability) =
            ancestors(&self.active, span.parent.as_deref()).find_map(|parent| {
                (parent.kind == EventKind::CapabilityStarted)
                    .then(|| Some((parent.frame?, parent.node.clone()?)))
                    .flatten()
            })
            && !targets.iter().any(|target| target == &capability)
        {
            targets.push(capability);
        }
        let mut frames = HashSet::new();
        for (frame, node) in targets {
            if let Some(state) = self.frames[frame].states.get_mut(&node) {
                state.source = Some(source.to_owned());
            }
            frames.insert(frame);
        }
        for frame in frames {
            self.refresh_step_sources(frame);
        }
    }

    fn refresh_step_sources(&mut self, index: usize) {
        let steps: Vec<_> = self.frames[index]
            .graph
            .nodes
            .iter()
            .filter(|node| node.kind == lazyhand_format::NodeKind::Step)
            .map(|node| (node.id.clone(), node.line_start, node.line_end))
            .collect();
        for (step_id, start, end) in steps {
            let mut found: Option<String> = None;
            let mut mixed = false;
            for node in &self.frames[index].graph.nodes {
                if node.id == step_id
                    || !node
                        .meta
                        .get("step_owner")
                        .and_then(Value::as_str)
                        .map_or_else(
                            || (start..=end).contains(&node.line_start),
                            |owner| owner == step_id,
                        )
                {
                    continue;
                }
                let Some(source) = self.frames[index].states[&node.id].source.as_deref() else {
                    continue;
                };
                match &found {
                    None => found = Some(source.to_owned()),
                    Some(seen) if seen != source => mixed = true,
                    _ => {}
                }
            }
            self.frames[index].states.get_mut(&step_id).unwrap().source =
                if mixed { None } else { found };
        }
    }

    fn progress(&mut self, event: &GraphEvent, reference: NodeRef<'_>) {
        if matches!(
            event.event,
            EventKind::InteractionResolved | EventKind::ApprovalResolved
        ) {
            self.finish(event, reference);
            return;
        }
        let id = self.owner(reference);
        let span = id.and_then(|id| self.active.get_mut(id));
        if event.event == EventKind::AgentProgress && event.data["kind"] == "generation" {
            if let Some(span) = span
                && let Some(bytes) = event.data["bytes"].as_u64()
            {
                span.detail = Some(format!("receiving response · {bytes} bytes"));
            }
            return;
        }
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
        let nodes = graph
            .nodes
            .iter()
            .cloned()
            .map(|node| {
                let mut snapshot = self.snapshot_node(index, view, node);
                if view == GraphView::Steps
                    && snapshot.node.kind == NodeKind::Step
                    && matches!(
                        snapshot.status,
                        NodeStatus::Running
                            | NodeStatus::WaitingApproval
                            | NodeStatus::WaitingInput
                            | NodeStatus::Error
                    )
                {
                    snapshot.subgraph = self.step_activity(index, &snapshot.node.id).map(Box::new);
                }
                snapshot
            })
            .collect();
        GraphSnapshot {
            schema: "lazyhand.graph/1",
            workflow: graph.workflow.clone(),
            version: graph.version.clone(),
            nodes,
            edges: graph.edges.clone(),
            usage: frame.usage.value.clone(),
        }
    }
    fn snapshot_node(&self, index: usize, view: GraphView, mut node: GraphNode) -> NodeSnapshot {
        let frame = &self.frames[index];
        let state = &frame.states[&node.id];
        if let Some(prompt) = &state.prompt {
            let (key, prefix) = if node.kind == NodeKind::Agent {
                ("prompt_id", "agent.run")
            } else {
                ("prompt", "judge")
            };
            if !node.meta.contains_key(key) {
                node.label = format!("{prefix} {prompt}");
                node.meta.insert(key.into(), Value::String(prompt.clone()));
            }
        }
        let mut status = state.status;
        let mut duration_ms = state.duration_ms;
        let mut active_detail = None;
        if status == NodeStatus::Running {
            for id in &self.order {
                let span = &self.active[id];
                let matches =
                    |s: &Span| s.frame == Some(index) && s.node.as_ref() == Some(&node.id);
                if matches(span) {
                    duration_ms = duration_ms.saturating_add(self.now.saturating_sub(span.started));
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
            source: state.source.clone(),
            subgraph,
        }
    }
}

impl Frame {
    fn view(&self, view: GraphView) -> &Graph {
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
        event: &GraphEvent,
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
            if let Some(parent) = parent {
                if parent.kind == Agent {
                    return false;
                }
                if parent.kind == Step
                    && !meta("step_owner").map_or_else(
                        || (parent.line_start..=parent.line_end).contains(&node.line_start),
                        |owner| owner == parent.id,
                    )
                {
                    return false;
                }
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
                CapabilityStarted if data["action"] == "workflow.run" => {
                    node.kind == Subworkflow && equal("target", &data["target"])
                }
                CapabilityStarted => node.kind == Capability && equal("action", &data["action"]),
                McpCall | McpList | McpSearch => {
                    node.kind == Capability
                        && meta("action") == Some(event.event.as_str())
                        && equal("tool", &data["tool"])
                        && equal("server", &data["server"])
                }
                CheckRecorded => node.kind == Check && equal("check", &data["name"]),
                InteractionRequested
                    if data["action"]
                        .as_str()
                        .is_some_and(|s| s.starts_with("drafts.")) =>
                {
                    node.kind == Capability && meta("action") == data["action"].as_str()
                }
                InteractionRequested if data["kind"] == "user_input" => {
                    node.kind == Capability
                        && meta("action") == Some("input.ask")
                        && equal("prompt", &data["prompt"])
                }
                InteractionRequested if data["kind"] == "plan_review" => {
                    node.kind == Capability && meta("action") == Some("input.plan")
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
