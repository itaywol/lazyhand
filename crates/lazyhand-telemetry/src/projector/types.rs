use lazyhand_format::{GraphEdge, GraphNode};
use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeStatus {
    #[default]
    Pending,
    Running,
    WaitingInput,
    WaitingApproval,
    Ok,
    Error,
    Skipped,
}

impl NodeStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::WaitingInput => "waiting_input",
            Self::WaitingApproval => "waiting_approval",
            Self::Ok => "ok",
            Self::Error => "error",
            Self::Skipped => "skipped",
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Serialize)]
pub struct GraphUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    pub cost: Option<f64>,
}

impl GraphUsage {
    pub fn tokens(&self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NodeSnapshot {
    #[serde(flatten)]
    pub node: GraphNode,
    pub status: NodeStatus,
    pub started_at_ms: Option<u64>,
    pub duration_ms: u64,
    pub usage: GraphUsage,
    pub active_detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subgraph: Option<Box<GraphSnapshot>>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GraphSnapshot {
    pub schema: &'static str,
    pub workflow: String,
    pub version: String,
    pub nodes: Vec<NodeSnapshot>,
    pub edges: Vec<GraphEdge>,
    pub usage: GraphUsage,
}

#[derive(Default)]
pub(super) struct UsageTotal {
    pub(super) value: GraphUsage,
    reported: bool,
}

impl UsageTotal {
    pub(super) fn add(&mut self, usage: &Value) {
        let count = |key: &str| usage[key].as_u64().unwrap_or_default();
        let value = &mut self.value;
        value.input_tokens = value.input_tokens.saturating_add(count("input_tokens"));
        value.output_tokens = value.output_tokens.saturating_add(count("output_tokens"));
        value.reasoning_tokens = value
            .reasoning_tokens
            .saturating_add(count("reasoning_tokens"));
        let cost = usage["cost"].as_f64();
        value.cost = if self.reported {
            value.cost.zip(cost).map(|(total, delta)| total + delta)
        } else {
            cost
        };
        self.reported = true;
    }
}

#[derive(Default)]
pub(super) struct State {
    pub(super) status: NodeStatus,
    pub(super) prompt: Option<String>,
    pub(super) started_at_ms: Option<u64>,
    pub(super) duration_ms: u64,
    pub(super) usage: UsageTotal,
    pub(super) source: Option<String>,
}
