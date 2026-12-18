use lazyhand_format::{EdgeKind, GraphView, NodeKind, WorkflowGraph};
use lazyhand_telemetry::{GraphProjector, GraphSnapshot, NodeStatus, WorkflowEvent};
use ratatui::prelude::*;

use super::super::theme::*;
use super::Viewport;

pub(in super::super) struct Workflow {
    projector: Option<GraphProjector>,
    view: GraphView,
    collapsed: bool,
    pub scroll: Viewport,
}

impl Default for Workflow {
    fn default() -> Self {
        Self {
            projector: None,
            view: GraphView::Steps,
            collapsed: false,
            scroll: Viewport::default(),
        }
    }
}

impl Workflow {
    pub fn reset(&mut self, graph: Option<WorkflowGraph>) {
        self.projector = graph.map(GraphProjector::new);
        self.scroll = Viewport::default();
    }

    pub fn apply(&mut self, event: &WorkflowEvent) {
        if let Some(projector) = &mut self.projector {
            projector.apply(event);
        }
    }

    pub fn snapshot(&self) -> Option<GraphSnapshot> {
        self.projector.as_ref().map(|g| g.snapshot(self.view))
    }

    pub fn toggle_view(&mut self) {
        self.view = match self.view {
            GraphView::Steps => GraphView::Detailed,
            GraphView::Detailed => GraphView::Steps,
        };
        self.scroll.follow();
    }

    pub fn toggle_children(&mut self) {
        self.collapsed = !self.collapsed;
        self.scroll.follow();
    }

    pub fn draw(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        graph: Option<&GraphSnapshot>,
        spin: char,
        focused: bool,
    ) {
        let mut lines = vec![];
        let mut focus = 0;
        if let Some(graph) = graph {
            nodes(
                graph,
                &mut lines,
                &mut focus,
                0,
                self.collapsed,
                spin,
                self.view,
            );
        }
        let title = format!(
            "Workflow · {:?} {}",
            self.view,
            if self.collapsed { "▸" } else { "▾" }
        );
        let border = if focused { ACCENT } else { BORDER };
        self.scroll
            .draw(frame, area, panel(title, border), lines, focus);
    }
}

fn nodes(
    graph: &GraphSnapshot,
    lines: &mut Vec<Line<'static>>,
    focus: &mut usize,
    depth: usize,
    collapsed: bool,
    spin: char,
    view: GraphView,
) {
    use NodeStatus::*;
    let indent = "  │".repeat(depth);
    let mut group = None;
    for n in &graph.nodes {
        if view == GraphView::Steps
            && depth > 0
            && matches!(n.node.kind, NodeKind::Entry | NodeKind::Exit)
            && !matches!(n.status, Error | WaitingApproval | WaitingInput)
        {
            continue;
        }
        let new_group = n.node.meta.get("group").and_then(|g| g.as_str());
        if new_group.is_some() && group != new_group {
            lines.push(
                Line::from(format!("{indent}  {}", new_group.unwrap_or_default()))
                    .fg(MUTED)
                    .bold(),
            );
            group = new_group;
        }
        let (icon, color) = match n.status {
            Pending => ('○', MUTED),
            Running => (spin, ACCENT),
            WaitingInput | WaitingApproval => ('?', ATTENTION),
            Ok => ('✓', SUCCESS),
            Error => ('✗', ERROR),
            Skipped => ('·', BORDER),
        };
        if matches!(n.status, Running | WaitingInput | WaitingApproval | Error)
            && n.node.kind != NodeKind::Exit
        {
            *focus = lines.len();
        }
        let branch = match n.node.kind {
            NodeKind::Entry => "╭─",
            NodeKind::Exit => "╰─",
            _ => match graph
                .edges
                .iter()
                .find(|edge| edge.to == n.node.id)
                .map(|e| e.kind)
            {
                Some(EdgeKind::True) => "├─ yes",
                Some(EdgeKind::False) => "├─ no",
                Some(EdgeKind::LoopBody) => "├─ ↻",
                Some(EdgeKind::LoopExit) => "├─ ↳",
                _ => "├─",
            },
        };
        let mut label = match (view, n.node.kind) {
            (GraphView::Steps, NodeKind::Entry) => "Start".to_owned(),
            (GraphView::Steps, NodeKind::Exit) => "Finish".to_owned(),
            (GraphView::Steps, NodeKind::Subharness) => n
                .subgraph
                .as_ref()
                .map_or_else(|| n.node.label.clone(), |child| child.harness.clone()),
            (_, NodeKind::Entry) if depth > 0 => graph.harness.clone(),
            _ => n.node.label.clone(),
        };
        if n.subgraph.is_some() {
            label.push_str(if collapsed { " ▸" } else { " ▾" });
        }
        let mut suffix = match n.status {
            Pending => String::new(),
            Skipped
                if matches!(
                    n.node.kind,
                    NodeKind::Branch | NodeKind::Return | NodeKind::Loop
                ) =>
            {
                String::new()
            }
            Skipped => "  skipped".into(),
            WaitingApproval => "  approval".into(),
            WaitingInput => "  input".into(),
            Running => format!(
                "  {:.1}s",
                (chrono::Utc::now().timestamp_millis() as u64)
                    .saturating_sub(n.started_at_ms.unwrap_or_default()) as f64
                    / 1000.0
            ),
            _ if view == GraphView::Steps || n.duration_ms == 0 => String::new(),
            _ => format!("  {}ms", n.duration_ms),
        };
        if view == GraphView::Detailed && n.usage.tokens() > 0 {
            suffix.push_str(&format!("  {} tok", n.usage.tokens()));
        }
        lines.push(Line::from(vec![
            format!("{indent}{branch} ").fg(BORDER),
            format!("{icon} ").fg(color),
            label.fg(if n.status == Pending {
                Color::Reset
            } else {
                color
            }),
            suffix.fg(MUTED),
        ]));
        if let Some(detail) = &n.active_detail
            && !matches!(n.status, WaitingInput | WaitingApproval)
            && (collapsed || n.subgraph.is_none())
            && detail != &n.node.label
        {
            lines.push(Line::from(format!("{indent}│   ↳ {detail}")).fg(ATTENTION));
        }
        if !collapsed && let Some(child) = &n.subgraph {
            nodes(child, lines, focus, depth + 1, collapsed, spin, view);
        }
    }
}
