use std::collections::HashMap;

use serde_json::Map;
use tree_sitter::Node;

use super::ast::{MainFn, compact, field_nodes, line_span, named_children, statement_row, text};
use super::calls::{callback_body, collect_calls, describe_call, for_calls};
use super::model::{EdgeKind, GraphEdge, GraphNode, NodeKind, truncate};

struct EdgeEnd {
    from: String,
    kind: EdgeKind,
}

#[derive(Default)]
struct Exits {
    fall: Vec<EdgeEnd>,
    returns: Vec<EdgeEnd>,
    breaks: Vec<EdgeEnd>,
}

struct Chain {
    entry: Option<String>,
    exits: Exits,
}

pub(super) struct Builder<'a> {
    pub(super) src: &'a str,
    pub(super) file: String,
    pub(super) docs: HashMap<usize, Vec<&'a str>>,
    pub(super) nodes: Vec<GraphNode>,
    pub(super) edges: Vec<GraphEdge>,
}

impl<'a> Builder<'a> {
    pub(super) fn lower_main(&mut self, main: MainFn<'a>) {
        let (fn_start, fn_end) = line_span(main.span);
        let entry = self.add(NodeKind::Entry, "workflow.main".into(), fn_start, fn_start);
        let body = self.lower_optional_block(
            main.body,
            vec![EdgeEnd {
                from: entry,
                kind: EdgeKind::Next,
            }],
        );
        let exit = self.add(NodeKind::Exit, "exit".into(), fn_end, fn_end);
        self.link(&body.fall, &exit);
        self.link(&body.returns, &exit);
        self.cover_gaps(fn_start, fn_end);
    }

    fn lower_optional_block(&mut self, body: Option<Node<'a>>, incoming: Vec<EdgeEnd>) -> Exits {
        match body {
            Some(body) if body.kind() == "block" => self.lower_block(body, incoming),
            _ => Exits {
                fall: incoming,
                ..Exits::default()
            },
        }
    }

    fn lower_block(&mut self, block: Node<'a>, mut fall: Vec<EdgeEnd>) -> Exits {
        let mut returns = Vec::new();
        let mut breaks = Vec::new();
        let stmts = named_children(block);
        for stmt in stmts {
            let part = self.lower_stmt(stmt, fall);
            fall = part.fall;
            returns.extend(part.returns);
            breaks.extend(part.breaks);
        }
        Exits {
            fall,
            returns,
            breaks,
        }
    }

    fn lower_stmt(&mut self, stmt: Node<'a>, incoming: Vec<EdgeEnd>) -> Exits {
        match stmt.kind() {
            "if_statement" => self.lower_if(stmt, incoming),
            "while_statement" => self.lower_while(stmt, incoming),
            "for_statement" => self.lower_for(stmt, incoming),
            "repeat_statement" => self.lower_repeat(stmt, incoming),
            "do_statement" => self.lower_optional_block(stmt.child_by_field_name("body"), incoming),
            "return_statement" => self.lower_return(stmt, incoming),
            "break_statement" => Exits {
                breaks: incoming
                    .into_iter()
                    .map(|end| EdgeEnd {
                        from: end.from,
                        kind: EdgeKind::LoopExit,
                    })
                    .collect(),
                ..Exits::default()
            },
            "goto_statement" => Exits::default(),
            "empty_statement" | "label_statement" | "function_declaration" => Exits {
                fall: incoming,
                ..Exits::default()
            },
            _ => self.lower_plain(stmt, incoming),
        }
    }

    fn lower_if(&mut self, stmt: Node<'a>, incoming: Vec<EdgeEnd>) -> Exits {
        let Some(cond) = stmt.child_by_field_name("condition") else {
            return Exits {
                fall: incoming,
                ..Exits::default()
            };
        };
        let pre = self.chain(&collect_calls(cond, self.src), incoming);
        let id = self.add(
            NodeKind::Branch,
            self.opened_label(stmt, "condition"),
            line_span(stmt).0,
            line_span(stmt).1,
        );
        self.link(&pre.exits.fall, &id);
        let mut returns = pre.exits.returns;
        let mut breaks = pre.exits.breaks;

        let body = self.lower_optional_block(
            stmt.child_by_field_name("consequence"),
            vec![EdgeEnd {
                from: id.clone(),
                kind: EdgeKind::True,
            }],
        );
        returns.extend(body.returns);
        breaks.extend(body.breaks);
        let mut join = body.fall;
        let mut false_from = Some(id);

        for alt in field_nodes(stmt, "alternative") {
            let Some(from) = false_from.clone() else {
                break;
            };
            if alt.kind() == "elseif_statement" {
                let (next_false, part) = self.lower_elseif(alt, from);
                returns.extend(part.returns);
                breaks.extend(part.breaks);
                join.extend(part.fall);
                false_from = Some(next_false);
            } else {
                let else_flow = self.lower_optional_block(
                    alt.child_by_field_name("body"),
                    vec![EdgeEnd {
                        from,
                        kind: EdgeKind::False,
                    }],
                );
                returns.extend(else_flow.returns);
                breaks.extend(else_flow.breaks);
                join.extend(else_flow.fall);
                false_from = None;
            }
        }
        if let Some(from) = false_from {
            join.push(EdgeEnd {
                from,
                kind: EdgeKind::False,
            });
        }
        Exits {
            fall: join,
            returns,
            breaks,
        }
    }

    fn lower_elseif(&mut self, alt: Node<'a>, false_from: String) -> (String, Exits) {
        let calls = alt
            .child_by_field_name("condition")
            .map(|cond| collect_calls(cond, self.src))
            .unwrap_or_default();
        let pre = self.chain(
            &calls,
            vec![EdgeEnd {
                from: false_from,
                kind: EdgeKind::False,
            }],
        );
        let (start, end) = line_span(alt);
        let id = self.add(
            NodeKind::Branch,
            self.opened_label(alt, "condition"),
            start,
            end,
        );
        self.link(&pre.exits.fall, &id);
        let body = self.lower_optional_block(
            alt.child_by_field_name("consequence"),
            vec![EdgeEnd {
                from: id.clone(),
                kind: EdgeKind::True,
            }],
        );
        let mut exits = body;
        exits.returns.extend(pre.exits.returns);
        exits.breaks.extend(pre.exits.breaks);
        (id, exits)
    }

    fn lower_while(&mut self, stmt: Node<'a>, incoming: Vec<EdgeEnd>) -> Exits {
        let calls = stmt
            .child_by_field_name("condition")
            .map(|cond| collect_calls(cond, self.src))
            .unwrap_or_default();
        let pre = self.chain(&calls, incoming);
        let (start, end) = line_span(stmt);
        let loop_id = self.add(
            NodeKind::Loop,
            self.opened_label(stmt, "condition"),
            start,
            end,
        );
        self.link(&pre.exits.fall, &loop_id);
        let back = pre.entry.unwrap_or_else(|| loop_id.clone());
        let body = self.lower_optional_block(
            stmt.child_by_field_name("body"),
            vec![EdgeEnd {
                from: loop_id.clone(),
                kind: EdgeKind::LoopBody,
            }],
        );
        self.finish_loop(&loop_id, &back, &body);
        self.loop_exits(loop_id, pre.exits, body)
    }

    fn lower_for(&mut self, stmt: Node<'a>, incoming: Vec<EdgeEnd>) -> Exits {
        let calls = stmt
            .child_by_field_name("clause")
            .map(|clause| for_calls(clause, self.src))
            .unwrap_or_default();
        let pre = self.chain(&calls, incoming);
        let (start, end) = line_span(stmt);
        let loop_id = self.add(
            NodeKind::Loop,
            self.opened_label(stmt, "clause"),
            start,
            end,
        );
        self.link(&pre.exits.fall, &loop_id);
        let body = self.lower_optional_block(
            stmt.child_by_field_name("body"),
            vec![EdgeEnd {
                from: loop_id.clone(),
                kind: EdgeKind::LoopBody,
            }],
        );
        self.finish_loop(&loop_id, &loop_id, &body);
        self.loop_exits(loop_id, pre.exits, body)
    }

    fn lower_repeat(&mut self, stmt: Node<'a>, incoming: Vec<EdgeEnd>) -> Exits {
        let cond = stmt.child_by_field_name("condition");
        let label = cond
            .map(|cond| format!("repeat until {}", compact(text(cond, self.src))))
            .unwrap_or_else(|| "repeat".to_string());
        let (start, end) = line_span(stmt);
        let loop_id = self.add(NodeKind::Loop, label, start, end);
        self.link(&incoming, &loop_id);
        let body = self.lower_optional_block(
            stmt.child_by_field_name("body"),
            vec![EdgeEnd {
                from: loop_id.clone(),
                kind: EdgeKind::LoopBody,
            }],
        );
        let calls = cond
            .map(|cond| collect_calls(cond, self.src))
            .unwrap_or_default();
        let after = self.chain(&calls, body.fall);
        self.finish_loop(&loop_id, &loop_id, &after.exits);
        let mut fall = vec![EdgeEnd {
            from: loop_id,
            kind: EdgeKind::LoopExit,
        }];
        fall.extend(body.breaks);
        fall.extend(after.exits.breaks);
        let mut returns = body.returns;
        returns.extend(after.exits.returns);
        Exits {
            fall,
            returns,
            breaks: Vec::new(),
        }
    }

    fn loop_exits(&mut self, loop_id: String, pre: Exits, body: Exits) -> Exits {
        let mut fall = vec![EdgeEnd {
            from: loop_id,
            kind: EdgeKind::LoopExit,
        }];
        fall.extend(body.breaks);
        let mut returns = pre.returns;
        returns.extend(body.returns);
        Exits {
            fall,
            returns,
            breaks: pre.breaks,
        }
    }

    fn finish_loop(&mut self, loop_id: &str, back: &str, body: &Exits) {
        let passthrough = body.fall.len() == 1
            && body.fall[0].from == loop_id
            && body.fall[0].kind == EdgeKind::LoopBody
            && body.breaks.is_empty()
            && body.returns.is_empty();
        if passthrough {
            // No workflow nodes in the body: the back-edge is the cycle.
            let kind = if back == loop_id {
                EdgeKind::LoopBack
            } else {
                EdgeKind::LoopBody
            };
            self.edge(loop_id, back, kind);
        } else {
            for end in &body.fall {
                self.edge(&end.from, back, EdgeKind::LoopBack);
            }
        }
    }

    fn lower_return(&mut self, stmt: Node<'a>, incoming: Vec<EdgeEnd>) -> Exits {
        let pre = self.chain(&collect_calls(stmt, self.src), incoming);
        let (start, end) = line_span(stmt);
        let label = compact(text(stmt, self.src))
            .trim_end_matches(';')
            .to_string();
        let label = if label.is_empty() {
            "return".to_string()
        } else {
            label
        };
        let id = self.add(NodeKind::Return, label, start, end);
        self.link(&pre.exits.fall, &id);
        let mut returns = pre.exits.returns;
        returns.push(EdgeEnd {
            from: id,
            kind: EdgeKind::Next,
        });
        Exits {
            returns,
            breaks: pre.exits.breaks,
            ..Exits::default()
        }
    }

    fn lower_plain(&mut self, stmt: Node<'a>, incoming: Vec<EdgeEnd>) -> Exits {
        self.chain(&collect_calls(stmt, self.src), incoming).exits
    }

    fn chain(&mut self, calls: &[Node<'a>], mut incoming: Vec<EdgeEnd>) -> Chain {
        if calls.is_empty() {
            return Chain {
                entry: None,
                exits: Exits {
                    fall: incoming,
                    ..Exits::default()
                },
            };
        }
        let mut entry = None;
        let mut breaks = Vec::new();
        for call in calls {
            let Some(mut info) = describe_call(*call, self.src) else {
                continue;
            };
            if info.kind == NodeKind::Step {
                let docs = self.docs.remove(&statement_row(*call)).unwrap_or_default();
                info.annotate_step(&docs);
            }
            let (start, end) = line_span(*call);
            let id = self.add(info.kind, info.label, start, end);
            self.nodes.last_mut().unwrap().meta = info.meta;
            if entry.is_none() {
                entry = Some(id.clone());
            }
            self.link(&incoming, &id);
            if info.kind == NodeKind::Step
                && let Some(body) = callback_body(*call)
            {
                let inner = self.lower_block(
                    body,
                    vec![EdgeEnd {
                        from: id,
                        kind: EdgeKind::Next,
                    }],
                );
                breaks.extend(inner.breaks);
                incoming = inner.fall;
                // A callback return resumes the caller of step, not the workflow exit.
                incoming.extend(inner.returns);
                continue;
            }
            incoming = vec![EdgeEnd {
                from: id,
                kind: EdgeKind::Next,
            }];
        }
        Chain {
            entry,
            exits: Exits {
                fall: incoming,
                breaks,
                ..Exits::default()
            },
        }
    }

    fn add(&mut self, kind: NodeKind, label: String, line_start: usize, line_end: usize) -> String {
        let id = format!("n{}", self.nodes.len() + 1);
        self.nodes.push(GraphNode {
            id: id.clone(),
            kind,
            label: truncate(label),
            file: self.file.clone(),
            line_start,
            line_end: line_end.max(line_start),
            meta: Map::new(),
            subgraph: None,
        });
        id
    }

    fn link(&mut self, exits: &[EdgeEnd], to: &str) {
        for end in exits {
            self.edge(&end.from, to, end.kind);
        }
    }

    fn edge(&mut self, from: &str, to: &str, kind: EdgeKind) {
        if self
            .edges
            .iter()
            .any(|edge| edge.from == from && edge.to == to && edge.kind == kind)
        {
            return;
        }
        self.edges.push(GraphEdge {
            from: from.to_string(),
            to: to.to_string(),
            kind,
        });
    }

    fn opened_label(&self, stmt: Node<'_>, field: &str) -> String {
        let Some(header) = stmt.child_by_field_name(field) else {
            return stmt.kind().trim_end_matches("_statement").to_string();
        };
        compact(&self.src[stmt.start_byte()..header.end_byte()])
    }

    fn cover_gaps(&mut self, start: usize, end: usize) {
        if start == 0 || end < start {
            return;
        }
        for line in start..=end {
            if self
                .nodes
                .iter()
                .any(|node| node.line_start <= line && line <= node.line_end)
            {
                continue;
            }
            if let Some(index) = self
                .nodes
                .iter()
                .enumerate()
                .filter(|(_, node)| node.line_end < line)
                .max_by_key(|(_, node)| node.line_end)
                .map(|(index, _)| index)
            {
                self.nodes[index].line_end = line;
            } else if let Some(node) = self.nodes.iter_mut().min_by_key(|node| node.line_start) {
                node.line_start = node.line_start.min(line);
            }
        }
    }
}
