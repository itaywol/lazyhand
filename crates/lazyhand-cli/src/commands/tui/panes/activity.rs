use lazyhand_format::HarnessPackage;
use lazyhand_telemetry::{EventKind, WorkflowEvent};
use ratatui::prelude::*;

use super::super::theme::*;
use super::Viewport;

#[derive(Default)]
pub(in super::super) struct Activity {
    pub scroll: Viewport,
    lines: Vec<String>,
}

impl Activity {
    pub fn push(&mut self, line: String) {
        self.lines.push(line);
    }

    pub fn event(&mut self, event: &WorkflowEvent) {
        let d = &event.data;
        let line = match event.event {
            EventKind::OutputMessage | EventKind::LogEmitted => {
                d["message"].as_str().map(str::to_owned)
            }
            EventKind::RunStarted if event.parent_span_id.is_none() => {
                Some(format!("› {}", d["inputs"]))
            }
            EventKind::RunFinished if event.parent_span_id.is_none() => (!d["outputs"].is_null())
                .then(|| serde_json::to_string_pretty(&d["outputs"]).unwrap_or_default()),
            EventKind::GrantPersisted => Some(format!("Saved grant · {}", d["path"])),
            EventKind::CheckRecorded => Some(format!(
                "{}  {}",
                if d["passed"] == true { "✓" } else { "✗" },
                d["name"]
            )),
            EventKind::ApprovalResolved => Some(format!("Approval · {}", d["outcome"])),
            _ => None,
        };
        if let Some(line) = line {
            self.push(line);
        }
    }

    pub fn draw(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        pkg: Option<&HarnessPackage>,
        focused: bool,
    ) {
        let mut lines = vec![];
        if self.lines.is_empty() {
            if let Some(pkg) = pkg {
                lines.push(Line::from(pkg.manifest.name.as_str()).fg(ACCENT).bold());
                if let Some(desc) = &pkg.manifest.description {
                    lines.push(Line::from(desc.as_str()));
                }
                if area.height >= 9 {
                    lines.push(Line::default());
                    lines.push(Line::from("Enter  Start a run").fg(MUTED));
                    lines.push(Line::from("    i  Inspect permissions").fg(MUTED));
                    lines.push(Line::from("    h  Replay a past run").fg(MUTED));
                }
            } else {
                lines.push(Line::from("No harness loaded").fg(ATTENTION));
            }
        } else {
            for line in &self.lines {
                let color = if line.starts_with('›') {
                    ACCENT
                } else {
                    Color::Reset
                };
                lines.extend(line.lines().map(|s| Line::from(s).fg(color)));
            }
        }
        let border = if focused { ACCENT } else { BORDER };
        self.scroll
            .draw(frame, area, panel("Activity", border), lines, usize::MAX);
    }
}
