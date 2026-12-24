use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

macro_rules! event_kinds {
    ($($kind:ident => $name:literal),+ $(,)?) => {
        /// Wire names are stable, including unknown names read from newer traces.
        #[derive(Debug, Clone, PartialEq, Eq, Hash)]
        pub enum EventKind {
            $($kind,)+
            Unknown(String),
        }

        impl EventKind {
            pub fn as_str(&self) -> &str {
                match self {
                    $(Self::$kind => $name,)+
                    Self::Unknown(name) => name,
                }
            }
        }

        impl From<&str> for EventKind {
            fn from(name: &str) -> Self {
                match name {
                    $($name => Self::$kind,)+
                    _ => Self::Unknown(name.into()),
                }
            }
        }
    };
}

event_kinds! {
    RunStarted => "run.started",
    RunFinished => "run.finished",
    StepStarted => "step.started",
    StepFinished => "step.finished",
    CapabilityStarted => "capability.started",
    CapabilityFinished => "capability.finished",
    JudgeStarted => "judge.started",
    JudgeFinished => "judge.finished",
    AgentStart => "agent.start",
    AgentEnd => "agent.end",
    AgentTurn => "agent.turn",
    AgentProgress => "agent.progress",
    UsageUpdated => "usage.updated",
    OutputMessage => "output.message",
    InteractionRequested => "interaction.requested",
    InteractionResolved => "interaction.resolved",
    McpCall => "mcp.call",
    McpList => "mcp.list",
    McpSearch => "mcp.search",
    McpFinished => "mcp.finished",
    McpDrift => "mcp.drift",
    McpDriftWarning => "mcp.drift.warning",
    ApprovalRequested => "approval.requested",
    ApprovalResolved => "approval.resolved",
    GrantProposed => "grant.proposed",
    GrantPersisted => "grant.persisted",
    CheckRecorded => "check.recorded",
    LogEmitted => "log.emitted",
    FlowLine => "flow.line",
    FlowCall => "flow.call",
    FlowReturn => "flow.return",
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NodeRef<'a> {
    pub span_id: &'a str,
    pub parent_span_id: Option<&'a str>,
    pub step_id: Option<&'a str>,
    pub source_loc: Option<(&'a str, usize)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphEffect<'a> {
    None,
    SpanStart(NodeRef<'a>),
    SpanProgress(NodeRef<'a>),
    SpanWait(NodeRef<'a>),
    SpanEnd(NodeRef<'a>),
    UsageDelta(NodeRef<'a>),
}

impl crate::GraphEvent {
    pub fn graph_effect(&self) -> GraphEffect<'_> {
        use EventKind::*;
        let node = NodeRef {
            span_id: &self.span_id,
            parent_span_id: self.parent_span_id.as_deref(),
            step_id: self.data["step_id"].as_str().or_else(|| match self.event {
                StepStarted | StepFinished => self.data["name"].as_str(),
                _ => None,
            }),
            source_loc: self.data["file"].as_str().zip(
                self.data["line"]
                    .as_u64()
                    .and_then(|line| line.try_into().ok()),
            ),
        };
        match self.event {
            RunStarted | StepStarted | JudgeStarted | AgentStart | CapabilityStarted | McpCall
            | McpList | McpSearch => GraphEffect::SpanStart(node),
            RunFinished | StepFinished | CapabilityFinished | McpFinished | JudgeFinished
            | AgentEnd => GraphEffect::SpanEnd(node),
            ApprovalRequested | InteractionRequested => GraphEffect::SpanWait(node),
            ApprovalResolved | InteractionResolved | CheckRecorded | FlowLine | AgentTurn
            | AgentProgress => GraphEffect::SpanProgress(node),
            UsageUpdated => GraphEffect::UsageDelta(node),
            OutputMessage | GrantProposed | GrantPersisted | LogEmitted | McpDrift
            | McpDriftWarning | FlowCall | FlowReturn | Unknown(_) => GraphEffect::None,
        }
    }
}

impl Serialize for EventKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for EventKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(|name| name.as_str().into())
    }
}

impl fmt::Display for EventKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl PartialEq<&str> for EventKind {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}
