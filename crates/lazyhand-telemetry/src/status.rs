use serde::{Deserialize, Serialize};

use crate::events::GraphEvent;
use crate::kind::EventKind;

/// Finished-run status shared by runtime JSONL, daemon SSE, and CLI/TUI.
///
/// Runtime historically emitted `ok` / `error` / `cancelled`. Daemon records and
/// older SSE frames used `succeeded` / `failed`. Both deserialize; emission uses
/// the runtime vocabulary plus `interrupted`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunFinishedStatus {
    #[serde(alias = "succeeded")]
    Ok,
    #[serde(alias = "failed")]
    Error,
    Cancelled,
    Interrupted,
}

impl RunFinishedStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Error => "error",
            Self::Cancelled => "cancelled",
            Self::Interrupted => "interrupted",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "ok" | "succeeded" => Some(Self::Ok),
            "error" | "failed" => Some(Self::Error),
            "cancelled" => Some(Self::Cancelled),
            "interrupted" => Some(Self::Interrupted),
            _ => None,
        }
    }

    pub fn is_ok(self) -> bool {
        matches!(self, Self::Ok)
    }
}

impl GraphEvent {
    pub fn is_root_run(&self) -> bool {
        self.parent_span_id.is_none()
            && matches!(self.event, EventKind::RunStarted | EventKind::RunFinished)
    }

    pub fn is_root_finished(&self) -> bool {
        self.event == EventKind::RunFinished && self.parent_span_id.is_none()
    }

    pub fn root_finished_status(&self) -> Option<RunFinishedStatus> {
        if !self.is_root_finished() {
            return None;
        }
        self.data
            .get("status")
            .and_then(|value| value.as_str())
            .and_then(RunFinishedStatus::parse)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn finished(status: &str, parent: Option<&str>) -> GraphEvent {
        GraphEvent {
            v: 1,
            seq: 2,
            ts_ms: 1,
            trace_id: "t".into(),
            run_id: "r".into(),
            span_id: "s".into(),
            parent_span_id: parent.map(str::to_string),
            event: EventKind::RunFinished,
            data: json!({ "status": status }),
        }
    }

    #[test]
    fn finished_status_accepts_runtime_and_daemon_vocabularies() {
        assert_eq!(
            finished("ok", None).root_finished_status(),
            Some(RunFinishedStatus::Ok)
        );
        assert_eq!(
            finished("succeeded", None).root_finished_status(),
            Some(RunFinishedStatus::Ok)
        );
        assert_eq!(
            finished("failed", None).root_finished_status(),
            Some(RunFinishedStatus::Error)
        );
        assert_eq!(
            finished("interrupted", None).root_finished_status(),
            Some(RunFinishedStatus::Interrupted)
        );
        assert!(
            finished("ok", Some("parent"))
                .root_finished_status()
                .is_none()
        );
        assert!(finished("ok", None).is_root_run());
        assert_eq!(
            serde_json::to_value(RunFinishedStatus::Error).unwrap(),
            json!("error")
        );
        assert_eq!(
            serde_json::from_value::<RunFinishedStatus>(json!("failed")).unwrap(),
            RunFinishedStatus::Error
        );
    }
}
