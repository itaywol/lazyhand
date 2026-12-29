mod canvas;
mod layout;
mod navigation;

use lazyhand_format::{EdgeKind, Graph, GraphView, NodeKind};
use lazyhand_telemetry::{GraphEvent, GraphProjector, GraphSnapshot, NodeSnapshot, NodeStatus};
use ratatui::prelude::*;

use self::layout::Scene;
use self::navigation::Navigation;
use super::super::layout::Focus;
use super::super::modals::Sheet;
use super::super::mouse::{HitMap, Target};
use super::super::theme::*;
use super::{Viewport, shorten};

pub(in super::super) struct GraphPane {
    projector: Option<GraphProjector>,
    view: GraphView,
    collapsed: bool,
    scroll: Viewport,
    nav: Navigation,
    cached: Option<(GraphView, GraphSnapshot)>,
    root: Option<(String, String, String)>,
    frozen: bool,
}

impl Default for GraphPane {
    fn default() -> Self {
        Self {
            projector: None,
            view: GraphView::Steps,
            collapsed: false,
            scroll: Viewport::default(),
            nav: Navigation::default(),
            cached: None,
            root: None,
            frozen: false,
        }
    }
}

impl GraphPane {
    pub fn loaded(&self) -> bool {
        self.projector.is_some()
    }

    pub fn reset(&mut self, graph: Option<Graph>) {
        self.projector = graph.map(GraphProjector::new);
        self.reset_view();
    }

    fn reset_view(&mut self) {
        self.scroll = Viewport::default();
        self.nav.reset();
        self.cached = None;
        self.root = None;
        self.frozen = false;
    }

    #[cfg(feature = "remote")]
    pub fn freeze(&mut self) {
        self.frozen = true;
    }

    pub fn frozen(&self) -> bool {
        self.frozen
    }

    #[cfg(feature = "remote")]
    pub fn replay(&mut self) {
        if let Some(projector) = &mut self.projector {
            projector.reset(None);
        }
        self.reset_view();
    }

    pub fn apply(&mut self, event: &GraphEvent) {
        if event.is_root_run() && event.event == lazyhand_telemetry::EventKind::RunStarted {
            self.root = Some((
                event.run_id.clone(),
                event.span_id.clone(),
                event.trace_id.clone(),
            ));
        } else if event.is_root_finished() {
            self.root = None;
        }
        if let Some(projector) = &mut self.projector {
            projector.apply(event);
            self.cached = None;
        }
    }

    pub fn finish_root(&mut self, status: &str) {
        let Some((run_id, span_id, trace_id)) = self.root.clone() else {
            return;
        };
        self.apply(&GraphEvent {
            v: lazyhand_telemetry::EVENT_PROTOCOL_VERSION,
            seq: 0,
            ts_ms: 0,
            trace_id,
            run_id,
            span_id,
            parent_span_id: None,
            event: lazyhand_telemetry::EventKind::RunFinished,
            data: serde_json::json!({ "status": status }),
        });
    }

    pub fn snapshot(&mut self) -> Option<GraphSnapshot> {
        if self
            .cached
            .as_ref()
            .is_none_or(|(view, _)| *view != self.view)
        {
            let snap = self.projector.as_ref()?.snapshot(self.view);
            self.cached = Some((self.view, snap));
        }
        self.cached.as_ref().map(|(_, snap)| snap.clone())
    }

    pub fn toggle_view(&mut self) {
        self.view = match self.view {
            GraphView::Steps => GraphView::Detailed,
            GraphView::Detailed => GraphView::Steps,
        };
        self.nav.reset();
        self.scroll.follow();
        self.cached = None;
    }

    pub fn toggle_children(&mut self) {
        if self.canvas()
            && let Some(graph) = self.snapshot()
        {
            let scene = Scene::topology(&graph, false);
            let roots = scene.cards.iter().enumerate().filter(|(_, c)| c.depth == 0);
            let selected = if self.collapsed {
                roots
                    .map(|(index, _)| index)
                    .nth(self.nav.selected)
                    .unwrap_or_default()
            } else {
                roots
                    .take_while(|(index, _)| *index <= self.nav.selected)
                    .count()
                    .saturating_sub(1)
            };
            self.nav.reanchor(selected);
        } else {
            self.nav.reset();
        }
        self.collapsed = !self.collapsed;
        self.scroll.follow();
    }

    pub fn canvas(&self) -> bool {
        self.nav.visible && !self.nav.list
    }

    pub fn fits_canvas(&self) -> bool {
        self.nav.visible
    }

    pub fn toggle_canvas(&mut self) {
        self.nav.list = !self.nav.list;
        self.follow();
    }

    pub fn follow(&mut self) {
        self.nav.follow();
        self.scroll.follow();
    }

    pub fn select(&mut self, dx: i16, dy: i16) {
        if self.canvas() {
            self.nav.select(dx, dy);
        } else {
            self.scroll.lines(dx + dy);
        }
    }

    pub fn pan(&mut self, dx: i16, dy: i16) {
        self.nav.pan(dx, dy);
    }

    pub fn zoom(&mut self, more: bool) {
        self.nav.zoom(more);
    }

    pub fn page(&mut self, delta: i16) {
        if self.canvas() {
            self.nav.page(delta);
        } else {
            self.scroll.pages(delta);
        }
    }

    pub fn pick(&mut self, index: usize) -> bool {
        let shown = self.canvas() || !self.nav.following;
        if !self.canvas() {
            self.scroll.hold();
        }
        self.nav.pick(index) && shown
    }

    pub fn inspect(&mut self) {
        self.nav.pan(0, 0);
    }

    pub fn sheet(&self, graph: &GraphSnapshot) -> Option<Sheet> {
        let scene = Scene::topology(graph, self.collapsed);
        let card = scene.cards.get(self.nav.selected)?;
        let n = card.node;
        let node = &n.node;
        let mut rows = vec![Line::from(node.label.clone()).bold()];
        if node.kind == NodeKind::Step
            && let Some(id) = node.meta.get("id").and_then(|value| value.as_str())
            && id != node.label
        {
            rows.push(Line::from(format!("Step · {id}")).fg(MUTED));
        }
        if let Some(desc) = node.meta.get("description").and_then(|v| v.as_str()) {
            rows.push(Line::from(desc.to_owned()));
        }
        if let Some(detail) = &n.active_detail {
            rows.push(Line::from(detail.clone()).fg(ATTENTION));
        }
        rows.push(Line::from(metrics(n)).fg(ACCENT));
        let source = if node.meta.get("runtime").and_then(|v| v.as_bool()) == Some(true) {
            format!("{} · observed at runtime", card.workflow)
        } else {
            format!("{} · {}:{}", card.workflow, node.file, node.line_start)
        };
        rows.push(Line::from(source).fg(MUTED));
        let title = node
            .meta
            .get("group")
            .and_then(|v| v.as_str())
            .unwrap_or("Node details");
        Some(Sheet::new(title, rows, 0, ACCENT))
    }

    pub fn draw(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        graph: Option<&GraphSnapshot>,
        spin: char,
        focused: bool,
        hits: &mut HitMap,
    ) {
        hits.add(area, Target::Pane(Focus::Graph));
        self.nav.visible = area.width >= 50 && area.height >= 12 && graph.is_some();
        if self.canvas()
            && let Some(graph) = graph
        {
            let mut block = panel(format!("Graph · {:?} · Canvas", self.view), focused);
            let inner = block.inner(area);
            let scene = Scene::new(
                graph,
                self.view,
                self.collapsed,
                self.nav.scale,
                inner.width.into(),
                inner.height.into(),
            );
            self.nav.position(&scene, inner);
            let range = (scene.size.y > inner.height as usize
                || scene.size.x > inner.width as usize)
                .then(|| format!(" {} / {} ", self.nav.selected + 1, scene.cards.len()));
            if let Some(card) = scene.cards.get(self.nav.selected) {
                let n = card.node;
                let (note, color) = match n.status {
                    NodeStatus::Running if card.notes.is_empty() => (
                        [metrics(n), n.active_detail.clone().unwrap_or_default()]
                            .join("  ")
                            .trim_end()
                            .to_owned(),
                        ACCENT,
                    ),
                    NodeStatus::WaitingApproval => ("Waiting for approval".into(), ATTENTION),
                    NodeStatus::WaitingInput => ("Waiting for input".into(), ATTENTION),
                    _ if focused && inner.width >= 58 => {
                        ("Enter inspect · +/- scale · c list".into(), MUTED)
                    }
                    _ if focused => ("Enter inspect".into(), MUTED),
                    _ => (String::new(), MUTED),
                };
                let taken = range.as_ref().map_or(0, |range| range.len() + 1);
                let note = shorten(&note, (inner.width as usize).saturating_sub(taken + 2));
                if !note.is_empty() {
                    block = block.title_bottom(Line::from(format!(" {note} ")).fg(color));
                }
            }
            if let Some(range) = range {
                block = block.title_bottom(Line::from(range).right_aligned().fg(MUTED));
            }
            frame.render_widget(block, area);
            canvas::paint(
                frame,
                inner,
                &scene,
                self.nav.offset,
                focused.then_some(self.nav.selected),
                spin,
                hits,
            );
            return;
        }
        let mut lines = vec![];
        let mut targets = vec![];
        let mut focus = 0;
        if let Some(graph) = graph {
            let mut rows = vec![];
            nodes(
                graph,
                &mut rows,
                &mut focus,
                0,
                self.collapsed,
                spin,
                self.view,
            );
            let scene = Scene::topology(graph, self.collapsed);
            let marked = (focused && !self.nav.following).then_some(self.nav.selected);
            for (line, node) in rows {
                let card = node.and_then(|node| {
                    scene
                        .cards
                        .iter()
                        .position(|card| std::ptr::eq(card.node, node))
                });
                targets.push(card.map(Target::Node));
                lines.push(if card.is_some() && card == marked {
                    line.bg(SELECTION).bold()
                } else {
                    line
                });
            }
        }
        let title = format!(
            "Graph · {:?} {}",
            self.view,
            if self.collapsed { "▸" } else { "▾" }
        );
        let mut block = panel(title, focused);
        if focused && self.fits_canvas() {
            block = block.title_bottom(Line::from(" ↑↓ scroll · c canvas ").fg(MUTED));
        }
        self.scroll.draw(frame, area, block, lines, focus);
        self.scroll.record(hits, targets);
    }
}

fn status_icon(status: NodeStatus, spin: char) -> (char, Color) {
    use NodeStatus::*;
    match status {
        Pending => ('○', MUTED),
        Running => (spin, ACCENT),
        WaitingApproval => ('!', ATTENTION),
        WaitingInput => ('?', ATTENTION),
        Ok => ('✓', SUCCESS),
        Error => ('✗', ERROR),
        Skipped => ('⊘', MUTED),
    }
}

fn metrics(n: &NodeSnapshot) -> String {
    let mut line = n.status.as_str().replace('_', " ");
    if n.status == NodeStatus::Running {
        if let Some(start) = n.started_at_ms {
            let elapsed = (chrono::Utc::now().timestamp_millis() as u64).saturating_sub(start);
            line.push_str(&format!("  {:.1}s", elapsed as f64 / 1000.0));
        }
    } else if n.started_at_ms.is_some() {
        line.push_str(&format!("  {}ms", n.duration_ms));
    }
    if n.usage.tokens() > 0 {
        line.push_str(&format!("  {} tok", n.usage.tokens()));
    }
    if let Some(cost) = n.usage.cost {
        line.push_str(&format!("  ${cost:.4}"));
    }
    line
}

fn label(n: &NodeSnapshot, workflow: &str, depth: usize, view: GraphView) -> String {
    with_source(label_text(n, workflow, depth, view), n)
}

fn label_text(n: &NodeSnapshot, workflow: &str, depth: usize, view: GraphView) -> String {
    match (view, n.node.kind) {
        (GraphView::Steps, NodeKind::Entry) => "Start".to_owned(),
        (GraphView::Steps, NodeKind::Exit) if depth > 0 => format!("Return · {workflow}"),
        (GraphView::Steps, NodeKind::Exit) => "Finish".to_owned(),
        (GraphView::Steps, NodeKind::Subworkflow) => n
            .subgraph
            .as_ref()
            .map_or_else(|| n.node.label.clone(), |child| child.workflow.clone()),
        (_, NodeKind::Entry) if depth > 0 => workflow.to_owned(),
        (_, NodeKind::Capability | NodeKind::Permission | NodeKind::Judge) if depth > 0 => n
            .node
            .meta
            .get("target")
            .and_then(|value| value.as_str())
            .filter(|target| !target.is_empty())
            .map(|target| {
                format!(
                    "{} {target}",
                    n.node
                        .meta
                        .get("action")
                        .and_then(|value| value.as_str())
                        .unwrap_or(&n.node.label)
                )
            })
            .unwrap_or_else(|| n.node.label.clone()),
        _ => n.node.label.clone(),
    }
}

fn with_source(mut label: String, n: &NodeSnapshot) -> String {
    if let Some(source) = n.source.as_deref()
        && !source.is_empty()
    {
        label.push_str(" via ");
        label.push_str(source);
    }
    label
}

fn card_label(n: &NodeSnapshot, workflow: &str, depth: usize, view: GraphView) -> String {
    with_source(card_label_text(n, workflow, depth, view), n)
}

fn card_label_text(n: &NodeSnapshot, workflow: &str, depth: usize, view: GraphView) -> String {
    match n.node.meta.get("action").and_then(|v| v.as_str()) {
        Some("input.plan") => return "Review plan".into(),
        Some("input.ask") => return "Answer question".into(),
        Some("drafts.destination") => return "Choose draft destination".into(),
        Some("drafts.confirm") => return "Confirm draft writes".into(),
        _ => {}
    }
    match n.node.kind {
        NodeKind::Agent => n
            .node
            .meta
            .get("prompt_id")
            .and_then(|value| value.as_str())
            .map(str::to_owned)
            .or_else(|| n.node.label.strip_prefix("agent.run ").map(str::to_owned))
            .unwrap_or_else(|| n.node.label.clone()),
        NodeKind::Capability | NodeKind::Permission | NodeKind::Judge => {
            let action = n
                .node
                .meta
                .get("action")
                .and_then(|value| value.as_str())
                .unwrap_or(n.node.label.as_str());
            let target = n
                .node
                .meta
                .get("target")
                .and_then(|value| value.as_str())
                .filter(|target| !target.is_empty());
            if let Some(target) = target {
                let method = action.rsplit('.').next().unwrap_or(action);
                if matches!(method, "run" | "call" | "request" | "ask") {
                    target.to_owned()
                } else {
                    format!("{method} {target}")
                }
            } else if let Some((_, rest)) = action.split_once('.') {
                rest.to_owned()
            } else {
                n.node
                    .label
                    .strip_prefix("judge ")
                    .unwrap_or(n.node.label.as_str())
                    .to_owned()
            }
        }
        _ => label(n, workflow, depth, view),
    }
}

pub(super) fn kind_tag(n: &NodeSnapshot) -> Option<&'static str> {
    match n.node.kind {
        NodeKind::Entry | NodeKind::Exit => None,
        NodeKind::Agent => Some("agent"),
        NodeKind::Judge => Some("judge"),
        NodeKind::Branch => Some("if"),
        NodeKind::Loop => Some("loop"),
        NodeKind::Permission => Some("grant"),
        NodeKind::Check => Some("check"),
        NodeKind::Subworkflow => Some("sub"),
        NodeKind::Step => Some("step"),
        NodeKind::Return => Some("return"),
        NodeKind::Capability => Some(capability_family(n)),
    }
}

fn capability_family(n: &NodeSnapshot) -> &'static str {
    let action = n
        .node
        .meta
        .get("action")
        .or_else(|| n.node.meta.get("capability"))
        .and_then(|value| value.as_str())
        .unwrap_or(n.node.label.as_str());
    let family = action.split(['.', ' ']).next().unwrap_or(action);
    match family {
        "fs" => "fs",
        "shell" => "shell",
        "http" => "http",
        "mcp" => "mcp",
        "introspect" => "introspect",
        "drafts" => "drafts",
        "judge" => "judge",
        "workflow" => "sub",
        "input" => "input",
        _ => "tool",
    }
}

pub(super) fn hidden_count(n: &NodeSnapshot) -> Option<usize> {
    let child = n.subgraph.as_ref()?;
    Some(
        child
            .nodes
            .iter()
            .filter(|node| !matches!(node.node.kind, NodeKind::Entry | NodeKind::Exit))
            .count(),
    )
}

fn fold_mark(n: &NodeSnapshot, collapsed: bool) -> Option<String> {
    let count = hidden_count(n)?;
    if collapsed {
        Some(if count == 0 {
            "[+]".into()
        } else {
            format!("[+{count}]")
        })
    } else {
        Some("[-]".into())
    }
}

fn nodes<'a>(
    graph: &'a GraphSnapshot,
    lines: &mut Vec<(Line<'static>, Option<&'a NodeSnapshot>)>,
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
            let heading = Line::from(format!("{indent}  {}", new_group.unwrap_or_default()));
            lines.push((heading.fg(MUTED).bold(), None));
            group = new_group;
        }
        let (icon, color) = status_icon(n.status, spin);
        if matches!(n.status, Running | WaitingInput | WaitingApproval | Error)
            && n.node.kind != NodeKind::Exit
        {
            *focus = lines.len();
        }
        let branch = match n.node.kind {
            NodeKind::Entry => "╭─",
            NodeKind::Exit => "╰─",
            _ if view == GraphView::Steps => "├─",
            _ => match graph
                .edges
                .iter()
                .find(|edge| edge.to == n.node.id)
                .map(|e| e.kind)
            {
                Some(EdgeKind::True) => "├─ [yes]",
                Some(EdgeKind::False) => "├─ [no]",
                Some(EdgeKind::LoopBody) => "├─ ↻",
                Some(EdgeKind::LoopExit) => "├─ ↳",
                _ => "├─",
            },
        };
        let mut label = label(n, &graph.workflow, depth, view);
        if let Some(mark) = fold_mark(n, collapsed) {
            label.push(' ');
            label.push_str(&mark);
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
        let row = Line::from(vec![
            format!("{indent}{branch} ").fg(BORDER),
            format!("{icon} ").fg(color),
            label.fg(if n.status == Pending {
                Color::Reset
            } else {
                color
            }),
            suffix.fg(MUTED),
        ]);
        lines.push((row, Some(n)));
        if let Some(detail) = &n.active_detail
            && !matches!(n.status, WaitingInput | WaitingApproval)
            && (collapsed || n.subgraph.is_none())
            && detail != &n.node.label
        {
            let detail = Line::from(format!("{indent}│   ↳ {detail}")).fg(ATTENTION);
            lines.push((detail, Some(n)));
        }
        if !collapsed && let Some(child) = &n.subgraph {
            nodes(child, lines, focus, depth + 1, collapsed, spin, view);
        }
    }
}
