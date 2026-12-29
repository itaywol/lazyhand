use std::collections::HashMap;

use lazyhand_format::{EdgeKind, GraphView, NodeKind};
use lazyhand_telemetry::{GraphSnapshot, NodeSnapshot, NodeStatus};
use ratatui::text::Line;

use super::{card_label, fold_mark, hidden_count, metrics};

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Scale {
    Compact,
    #[default]
    Normal,
    Expanded,
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Point {
    pub x: usize,
    pub y: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NoteTone {
    Attention,
    Error,
    Muted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CardNote {
    pub text: String,
    pub tone: NoteTone,
}

pub(super) struct Card<'a> {
    pub node: &'a NodeSnapshot,
    pub workflow: &'a str,
    pub depth: usize,
    pub center: Point,
    pub width: usize,
    pub height: usize,
    pub indent_top: usize,
    pub text: Vec<String>,
    pub notes: Vec<CardNote>,
    pub cascade: usize,
    pub badge: String,
}

impl Card<'_> {
    pub fn top(&self) -> usize {
        self.center.y - self.height / 2
    }

    pub fn bottom(&self) -> usize {
        self.top() + self.height - 1 + self.cascade
    }
}

pub(super) struct Link {
    pub from: usize,
    pub to: usize,
    pub kind: EdgeKind,
    pub lane: Option<usize>,
    pub bend: usize,
    pub arrival: usize,
    pub highlighted: bool,
}

#[derive(Default)]
pub(super) struct Scene<'a> {
    pub cards: Vec<Card<'a>>,
    pub links: Vec<Link>,
    pub size: Point,
}

impl<'a> Scene<'a> {
    pub fn topology(graph: &'a GraphSnapshot, folded: bool) -> Self {
        let mut scene = Self::default();
        scene.append(graph, None, 0, folded);
        scene
    }

    pub fn new(
        graph: &'a GraphSnapshot,
        view: GraphView,
        folded: bool,
        scale: Scale,
        width: usize,
        height: usize,
    ) -> Self {
        let mut scene = Self::topology(graph, folded);
        scene.place(view, folded, scale, width, height);
        scene
    }

    // IDs are local to a workflow. An expanded call shares its card with the child's entry.
    fn append(
        &mut self,
        graph: &'a GraphSnapshot,
        caller: Option<usize>,
        depth: usize,
        folded: bool,
    ) -> Option<usize> {
        let mut ports = HashMap::new();
        let mut exit = None;
        for node in &graph.nodes {
            if node.node.kind == NodeKind::Entry
                && let Some(index) = caller
            {
                ports.insert(&node.node.id, (index, index));
                continue;
            }
            let index = self.cards.len();
            self.cards.push(Card {
                node,
                workflow: &graph.workflow,
                depth,
                center: Point::default(),
                width: 0,
                height: 0,
                indent_top: 0,
                text: vec![],
                notes: vec![],
                cascade: 0,
                badge: String::new(),
            });
            if node.node.kind == NodeKind::Exit {
                exit = Some(index);
            }
            let mut end = index;
            if !folded && let Some(child) = &node.subgraph {
                let nested = !child.nodes.is_empty()
                    && !child
                        .nodes
                        .iter()
                        .any(|child_node| child_node.node.kind == NodeKind::Entry);
                if nested {
                    let first = self.cards.len();
                    self.append(child, None, depth + 1, folded);
                    let last = self.cards.len().saturating_sub(1);
                    if first <= last {
                        self.links.push(Link {
                            from: index,
                            to: first,
                            kind: EdgeKind::Next,
                            lane: None,
                            bend: 1,
                            arrival: 2,
                            highlighted: false,
                        });
                        end = last;
                    }
                } else {
                    end = self
                        .append(child, Some(index), depth + 1, folded)
                        .unwrap_or(index);
                }
            }
            ports.insert(&node.node.id, (index, end));
        }
        let mut routes = HashMap::new();
        for edge in &graph.edges {
            if let (Some(&(_, from)), Some(&(to, _))) = (ports.get(&edge.from), ports.get(&edge.to))
            {
                if let Some(&index) = routes.get(&(from, to)) {
                    let existing: &mut Link = &mut self.links[index];
                    if existing.kind != edge.kind {
                        existing.kind = EdgeKind::Next;
                    }
                    continue;
                }
                routes.insert((from, to), self.links.len());
                self.links.push(Link {
                    from,
                    to,
                    kind: edge.kind,
                    lane: None,
                    bend: 1,
                    arrival: 2,
                    highlighted: false,
                });
            }
        }
        exit
    }

    fn layers(&mut self) -> (Vec<usize>, Vec<Vec<usize>>) {
        let n = self.cards.len();
        let mut rank = vec![0; n];
        let mut incoming = vec![vec![]; n];
        let mut taken = vec![0; n];
        let seen = |i: usize| {
            !matches!(
                self.cards[i].node.status,
                NodeStatus::Pending | NodeStatus::Skipped
            )
        };
        for link in &self.links {
            if link.from < link.to {
                incoming[link.to].push(link.from);
                if seen(link.to) {
                    taken[link.from] += 1;
                }
            }
        }
        // The format emits nodes in source order, with back edges returning to earlier nodes.
        let mut rows: Vec<Vec<usize>> = vec![];
        for (i, parents) in incoming.iter().enumerate() {
            let level = parents.iter().map(|&p| rank[p] + 1).max().unwrap_or(0);
            rank[i] = level;
            if level == rows.len() {
                rows.push(vec![]);
            }
            rows[level].push(i);
        }
        for link in &mut self.links {
            link.highlighted =
                seen(link.from) && seen(link.to) && taken[link.from] == 1 && link.from < link.to;
        }
        (rank, rows)
    }

    fn allocate_lanes(&mut self, rank: &[usize], rows: &[Vec<usize>]) -> (usize, Vec<bool>) {
        let mut left = Vec::new();
        let mut right = Vec::new();
        let mut sides = vec![false; self.cards.len()];
        for row in rows {
            for &index in row.iter().take(row.len() / 2) {
                sides[index] = true;
            }
        }
        for link in &mut self.links {
            let (a, b) = (rank[link.from], rank[link.to]);
            if b != a + 1 {
                let tracks = if b <= a || sides[link.from] {
                    &mut left
                } else {
                    &mut right
                };
                let track = tracks
                    .iter()
                    .position(|&(last, dest)| last < a.min(b) || dest == link.to)
                    .unwrap_or(tracks.len());
                if track == tracks.len() {
                    tracks.push((0, link.to));
                }
                tracks[track] = (tracks[track].0.max(a.max(b)), link.to);
                link.lane = Some(track);
            }
        }
        let lanes = left.len().max(right.len());
        let margin = if lanes == 0 { 1 } else { 2 + 2 * lanes };
        (margin, sides)
    }

    fn place(&mut self, view: GraphView, folded: bool, scale: Scale, width: usize, height: usize) {
        let (rank, rows) = self.layers();
        let (margin, sides) = self.allocate_lanes(&rank, &rows);
        let columns = rows.iter().map(Vec::len).max().unwrap_or(1);
        let usable = width.saturating_sub(2 * margin + 2);
        let gap = column_gap(scale, columns, usable);
        let card_width = resolve_card_width(scale, columns, usable, gap, rows.len(), height);
        let pitch = card_width + gap;
        let total = (columns - 1) * pitch + card_width + 2 * margin;
        for row in &rows {
            let first = (total - (row.len() - 1) * pitch) / 2;
            for (column, &index) in row.iter().enumerate() {
                self.cards[index].center.x = first + column * pitch;
            }
        }
        let mut rails = vec![Rails::default(); rows.len() + 1];
        for link in &mut self.links {
            if let Some(lane) = &mut link.lane {
                let offset = 1 + *lane * 2;
                *lane = if rank[link.to] <= rank[link.from] || sides[link.from] {
                    offset
                } else {
                    total - 1 - offset
                };
            }
            let (x, dest) = (self.cards[link.from].center.x, self.cards[link.to].center.x);
            let bend = link.lane.unwrap_or(dest);
            if x != bend {
                link.bend = 1 + rails[rank[link.from] + 1].outgoing(x, bend);
            }
            if let Some(lane) = link.lane {
                link.arrival = 2 + rails[rank[link.to]].incoming(dest, lane);
            }
        }
        let mut row_fronts = Vec::with_capacity(rows.len());
        let mut row_heights = Vec::with_capacity(rows.len());
        for row in &rows {
            let mut front = 1;
            let mut max_cascade = 0;
            for &index in row {
                let card = &mut self.cards[index];
                let terminal = matches!(card.node.node.kind, NodeKind::Entry | NodeKind::Exit);
                let name = card_label(card.node, card.workflow, card.depth, view);
                card.badge = fold_mark(card.node, folded).unwrap_or_default();
                card.cascade = 0;
                let collapsed_stack = folded
                    .then(|| hidden_count(card.node))
                    .flatten()
                    .map(|count| if count >= 2 { 2 } else { 1 })
                    .unwrap_or(0);
                let indent = card.depth.min(3).min(card_width.saturating_sub(15) / 4);
                card.width = card_width - 4 * indent;
                let chrome = if terminal || scale == Scale::Compact {
                    2 + if card.badge.is_empty() {
                        0
                    } else {
                        card.badge.len() + 1
                    }
                } else {
                    6
                };
                let text_width = card.width.saturating_sub(chrome).max(4);
                let max_lines = if terminal || scale == Scale::Compact {
                    1
                } else if card.width < 21 {
                    3
                } else {
                    2
                };
                card.text = wrap(&name, text_width, max_lines);
                card.notes = if terminal || scale == Scale::Compact {
                    vec![]
                } else {
                    card_notes(card.node, &name, folded, scale, text_width, height)
                };
                card.height = if terminal || scale == Scale::Compact {
                    1
                } else {
                    2 + card.text.len() + card.notes.len()
                };
                if card.height > 1 {
                    card.cascade = collapsed_stack;
                }
                front = front.max(card.height);
                max_cascade = max_cascade.max(card.cascade);
            }
            row_fronts.push(front);
            row_heights.push(front + max_cascade);
        }
        let base_y: usize =
            row_heights.iter().sum::<usize>() + rails.iter().map(Rails::height).sum::<usize>();
        let min_gap = vertical_gap(scale, &rails, rows.len(), base_y, height);
        let mut y = 0;
        for (level, row) in rows.iter().enumerate() {
            let rail_top = y;
            let rail_h = if level > 0 && level < rows.len() {
                rails[level].height().max(min_gap)
            } else {
                rails[level].height()
            };
            y += rail_h;
            let front = row_fronts[level];
            for &index in row {
                let card = &mut self.cards[index];
                card.height = front;
                card.center.y = y + front / 2;
                card.indent_top = if card.depth > 0 && level > 0 {
                    rail_top
                } else {
                    y
                };
            }
            y += row_heights[level];
        }
        self.size = Point {
            x: total + 2,
            y: y + rails[rows.len()].height(),
        };
    }
}

fn odd(n: usize) -> usize {
    if n <= 1 { 1 } else { (n - 1) | 1 }
}

fn column_gap(scale: Scale, columns: usize, usable: usize) -> usize {
    if columns <= 1 {
        return 3;
    }
    match scale {
        Scale::Compact => 3,
        Scale::Normal => {
            if usable >= columns * 36 {
                5
            } else {
                3
            }
        }
        Scale::Expanded => {
            if usable >= columns * 48 {
                7
            } else if usable >= columns * 34 {
                5
            } else {
                3
            }
        }
    }
}

fn resolve_card_width(
    scale: Scale,
    columns: usize,
    usable: usize,
    gap: usize,
    row_count: usize,
    height: usize,
) -> usize {
    let per_col = usable.saturating_sub(gap * columns.saturating_sub(1)) / columns.max(1);
    let tight_height = height > 0 && row_count * 4 > height;
    let target = if columns == 1 {
        match scale {
            Scale::Compact => (per_col * 48 / 100).clamp(17, 35).min(per_col.max(15)),
            Scale::Normal => {
                let ratio = if tight_height { 80 } else { 72 };
                (per_col * ratio / 100).clamp(19, 63).min(per_col.max(19))
            }
            Scale::Expanded => (per_col * 88 / 100).clamp(39, 81),
        }
    } else {
        match scale {
            Scale::Compact => (per_col * 68 / 100).clamp(15, 31).min(per_col.max(15)),
            Scale::Normal => {
                let ratio = if tight_height { 94 } else { 90 };
                (per_col * ratio / 100).clamp(19, 53).min(per_col.max(19))
            }
            Scale::Expanded => per_col.clamp(31, 63),
        }
    };
    odd(target).max(15)
}

fn vertical_gap(
    scale: Scale,
    rails: &[Rails],
    row_count: usize,
    base_y: usize,
    height: usize,
) -> usize {
    if scale == Scale::Compact || row_count <= 1 {
        return 1;
    }
    let interior = &rails[1..row_count];
    let gap_delta = |target: usize| -> usize {
        interior
            .iter()
            .map(|rail| target.saturating_sub(rail.height()))
            .sum()
    };
    let mut chosen = 1;
    for candidate in 2..=3 {
        if base_y + gap_delta(candidate) <= height {
            chosen = candidate;
        }
    }
    if scale == Scale::Expanded && chosen == 1 && height >= 18 {
        chosen = 2;
    }
    chosen
}

fn child_shows_detail(graph: &GraphSnapshot, detail: &str) -> bool {
    graph.nodes.iter().any(|item| {
        item.node.label == detail
            || item.active_detail.as_deref().map(str::trim) == Some(detail)
            || item
                .subgraph
                .as_deref()
                .is_some_and(|nested| child_shows_detail(nested, detail))
    })
}

fn active_detail<'a>(node: &'a NodeSnapshot, label: &str, folded: bool) -> Option<&'a str> {
    if !matches!(node.status, NodeStatus::Running | NodeStatus::Error) {
        return None;
    }
    let detail = node
        .active_detail
        .as_deref()
        .map(str::trim)
        .filter(|detail| !detail.is_empty() && *detail != node.node.label && *detail != label)?;
    if !folded
        && node
            .subgraph
            .as_deref()
            .is_some_and(|child| child_shows_detail(child, detail))
    {
        return None;
    }
    Some(detail)
}

fn card_notes(
    node: &NodeSnapshot,
    label: &str,
    folded: bool,
    scale: Scale,
    text_width: usize,
    height: usize,
) -> Vec<CardNote> {
    let detail = active_detail(node, label, folded);
    if !folded
        && matches!(
            node.status,
            NodeStatus::WaitingApproval | NodeStatus::WaitingInput
        )
        && node
            .subgraph
            .as_ref()
            .is_some_and(|child| child.nodes.iter().any(|call| call.status == node.status))
    {
        return Vec::new();
    }
    let active = matches!(
        node.status,
        NodeStatus::Running
            | NodeStatus::WaitingApproval
            | NodeStatus::WaitingInput
            | NodeStatus::Error
    );
    let fit = |text: &str, tone: NoteTone| CardNote {
        text: wrap(text, text_width, 1)
            .into_iter()
            .next()
            .unwrap_or_default(),
        tone,
    };
    match scale {
        Scale::Compact => vec![],
        Scale::Normal => {
            if !active || height < 12 || text_width < 17 {
                return vec![];
            }
            match node.status {
                NodeStatus::WaitingApproval => {
                    vec![fit("waiting for approval", NoteTone::Attention)]
                }
                NodeStatus::WaitingInput => {
                    vec![fit("waiting for input", NoteTone::Attention)]
                }
                NodeStatus::Running => {
                    let summary = metrics(node);
                    if let Some(detail) = detail {
                        let stats = summary.strip_prefix("running").map(str::trim).unwrap_or("");
                        let combined = if !stats.is_empty()
                            && Line::from(detail).width() + 5 + Line::from(stats).width()
                                <= text_width
                        {
                            format!("{detail}  ·  {stats}")
                        } else {
                            detail.to_owned()
                        };
                        vec![fit(&combined, NoteTone::Attention)]
                    } else {
                        vec![fit(&summary, NoteTone::Muted)]
                    }
                }
                NodeStatus::Error => {
                    let text = detail.map(str::to_owned).unwrap_or_else(|| metrics(node));
                    vec![fit(&text, NoteTone::Error)]
                }
                _ => vec![],
            }
        }
        Scale::Expanded => {
            let summary = metrics(node);
            match node.status {
                NodeStatus::WaitingApproval | NodeStatus::WaitingInput => {
                    vec![fit(&summary, NoteTone::Attention)]
                }
                NodeStatus::Running => {
                    let mut notes = Vec::new();
                    if let Some(detail) = detail {
                        notes.push(fit(detail, NoteTone::Attention));
                    }
                    notes.push(fit(&summary, NoteTone::Muted));
                    notes
                }
                NodeStatus::Error => {
                    let mut notes = Vec::new();
                    if let Some(detail) = detail {
                        notes.push(fit(detail, NoteTone::Error));
                    }
                    notes.push(fit(&summary, NoteTone::Error));
                    notes
                }
                _ => vec![fit(&summary, NoteTone::Muted)],
            }
        }
    }
}

#[derive(Default, Clone)]
struct Rails {
    departures: Vec<Vec<(usize, usize)>>,
    arrivals: Vec<Vec<(usize, usize)>>,
}

impl Rails {
    fn outgoing(&mut self, x: usize, end: usize) -> usize {
        Self::reserve(&mut self.departures, x, end)
    }

    fn incoming(&mut self, x: usize, end: usize) -> usize {
        Self::reserve(&mut self.arrivals, x, end)
    }

    fn reserve(tracks: &mut Vec<Vec<(usize, usize)>>, x: usize, end: usize) -> usize {
        let index = tracks
            .iter()
            .position(|track| {
                track.iter().all(|&(a, b)| {
                    x == a || end == b || x.max(end) < a.min(b) || x.min(end) > a.max(b)
                })
            })
            .unwrap_or(tracks.len());
        if index == tracks.len() {
            tracks.push(vec![]);
        }
        tracks[index].push((x, end));
        index
    }

    fn height(&self) -> usize {
        let tracks = self.departures.len() + self.arrivals.len();
        if tracks == 0 { 1 } else { (tracks + 1).max(3) }
    }
}

fn wrap(text: &str, width: usize, lines: usize) -> Vec<String> {
    let width = width.max(1);
    let lines = lines.max(1);
    let mut rest = text.trim();
    let mut result = Vec::new();
    while Line::from(rest).width() > width {
        let last = result.len() + 1 == lines;
        let limit = width.saturating_sub(usize::from(last));
        let mut end = 0;
        for (i, ch) in rest.char_indices() {
            let next = i + ch.len_utf8();
            if Line::from(&rest[..next]).width() > limit {
                break;
            }
            end = next;
        }
        if last {
            result.push(format!("{}…", rest[..end].trim_end()));
            return result;
        }
        if end == 0 {
            let next = rest.chars().next().map_or(0, char::len_utf8);
            result.push(rest[..next].to_owned());
            rest = rest[next..].trim_start();
            continue;
        }
        let split = if rest[end..].starts_with(' ') {
            end
        } else {
            rest[..end].rfind(' ').filter(|&idx| idx > 0).unwrap_or(end)
        };
        result.push(rest[..split].to_owned());
        rest = rest[split..].trim_start();
    }
    result.push(rest.to_owned());
    result
}

#[cfg(test)]
mod tests;
