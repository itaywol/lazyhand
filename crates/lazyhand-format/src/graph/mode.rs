use std::collections::{HashMap, HashSet};

use super::{EdgeKind, Graph, NodeKind};

impl Graph {
    pub fn for_authoring(mut self, authoring: bool) -> Self {
        for node in &mut self.nodes {
            if let Some(child) = node.subgraph.take() {
                node.subgraph = Some(Box::new(child.for_authoring(false)));
            }
        }
        let guards: HashMap<_, _> = self
            .nodes
            .iter()
            .filter(|n| n.kind == NodeKind::Branch)
            .filter_map(|n| Some((n.id.as_str(), n.meta.get("authoring_when")?.as_bool()?)))
            .collect();
        if guards.is_empty() {
            return self;
        }
        let Some(entry) = self.nodes.iter().find(|n| n.kind == NodeKind::Entry) else {
            return self;
        };
        self.edges.retain_mut(|edge| {
            let Some(&when) = guards.get(edge.from.as_str()) else {
                return true;
            };
            let taken = match edge.kind {
                EdgeKind::True => when == authoring,
                EdgeKind::False => when != authoring,
                _ => return true,
            };
            edge.kind = EdgeKind::Next;
            taken
        });
        let mut outgoing: HashMap<&str, Vec<&str>> = HashMap::new();
        for edge in &self.edges {
            outgoing.entry(&edge.from).or_default().push(&edge.to);
        }
        let mut pending = vec![entry.id.as_str()];
        let mut reachable = HashSet::new();
        while let Some(id) = pending.pop() {
            if reachable.insert(id.to_owned())
                && let Some(next) = outgoing.get(id)
            {
                pending.extend(next.iter().copied());
            }
        }
        self.nodes
            .retain(|n| reachable.contains(&n.id) || n.kind == NodeKind::Exit);
        self.edges
            .retain(|edge| reachable.contains(&edge.from) && reachable.contains(&edge.to));
        self
    }
}
