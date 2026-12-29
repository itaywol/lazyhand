mod helpers;
mod scope;

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};
use tree_sitter::Node;

use self::helpers::HelperIndex;
use self::scope::{ScopeEnv, authoring_guard, for_loop_vars, mutated_outer_vars};
use super::ast::{
    MainFn, compact, field_nodes, is_local_decl, line_span, named_children, param_names,
    starts_line, statement_node, step_docs, text,
};
use super::calls::{
    StepCallback, call_target, collect_calls, describe_target, for_calls, step_callback,
};
use super::model::{EdgeKind, GraphEdge, GraphNode, NodeKind, truncate};

const MAX_HELPER_DEPTH: usize = 8;
const MAX_HELPER_EXPANSIONS: usize = 64;
const MAX_HELPER_NODE_BUDGET: usize = 1024;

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

struct StepScope {
    id: String,
    line_start: usize,
    line_end: usize,
}

pub(super) struct Builder<'a> {
    src: &'a str,
    file: String,
    docs: HashMap<usize, Vec<&'a str>>,
    helpers: HelperIndex<'a>,
    pub(super) nodes: Vec<GraphNode>,
    pub(super) edges: Vec<GraphEdge>,
    step_stack: Vec<StepScope>,
    helper_stack: Vec<usize>,
    used_doc_rows: Vec<HashSet<usize>>,
    helper_expansions: usize,
}

impl<'a> Builder<'a> {
    pub(super) fn new(src: &'a str, file: String, root: Node<'a>, main_stmt_index: usize) -> Self {
        Self {
            src,
            file,
            docs: step_docs(src, root),
            helpers: HelperIndex::collect(root, main_stmt_index, src),
            nodes: Vec::new(),
            edges: Vec::new(),
            step_stack: Vec::new(),
            helper_stack: Vec::new(),
            used_doc_rows: vec![HashSet::new()],
            helper_expansions: 0,
        }
    }

    pub(super) fn lower_main(&mut self, main: MainFn<'a>) {
        let (fn_start, fn_end) = line_span(main.span);
        let entry = self.add(NodeKind::Entry, "workflow.main".into(), fn_start, fn_start);
        let (_, all_params) = param_names(main.params, self.src);
        let mut scope = ScopeEnv::new_with_params(&all_params, Vec::new());
        let body = self.lower_optional_block(
            main.body,
            vec![EdgeEnd {
                from: entry,
                kind: EdgeKind::Next,
            }],
            None,
            &mut scope,
        );
        let exit = self.add(NodeKind::Exit, "exit".into(), fn_end, fn_end);
        self.link(&body.fall, &exit);
        self.link(&body.returns, &exit);
        self.cover_gaps(fn_start, fn_end);
    }

    fn lower_optional_block(
        &mut self,
        body: Option<Node<'a>>,
        incoming: Vec<EdgeEnd>,
        current_helper: Option<usize>,
        scope: &mut ScopeEnv,
    ) -> Exits {
        match body {
            Some(body) if body.kind() == "block" => {
                self.lower_block(body, incoming, current_helper, scope)
            }
            _ => Exits {
                fall: incoming,
                ..Exits::default()
            },
        }
    }

    fn lower_block(
        &mut self,
        block: Node<'a>,
        mut fall: Vec<EdgeEnd>,
        current_helper: Option<usize>,
        scope: &mut ScopeEnv,
    ) -> Exits {
        let mut returns = Vec::new();
        let mut breaks = Vec::new();
        for stmt in named_children(block) {
            let part = self.lower_stmt(stmt, fall, current_helper, scope);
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

    fn lower_stmt(
        &mut self,
        stmt: Node<'a>,
        incoming: Vec<EdgeEnd>,
        current_helper: Option<usize>,
        scope: &mut ScopeEnv,
    ) -> Exits {
        match stmt.kind() {
            "if_statement" => self.lower_if(stmt, incoming, current_helper, scope),
            "while_statement" => self.lower_while(stmt, incoming, current_helper, scope),
            "for_statement" => self.lower_for(stmt, incoming, current_helper, scope),
            "repeat_statement" => self.lower_repeat(stmt, incoming, current_helper, scope),
            "do_statement" => self.lower_do(stmt, incoming, current_helper, scope),
            "return_statement" => self.lower_return(stmt, incoming, current_helper, scope),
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
            "empty_statement" | "label_statement" => Exits {
                fall: incoming,
                ..Exits::default()
            },
            "function_declaration" => {
                if is_local_decl(stmt)
                    && let Some(name) = stmt.child_by_field_name("name")
                    && name.kind() == "identifier"
                {
                    scope.shadow(text(name, self.src));
                }
                Exits {
                    fall: incoming,
                    ..Exits::default()
                }
            }
            _ => self.lower_plain(stmt, incoming, current_helper, scope),
        }
    }

    fn lower_do(
        &mut self,
        stmt: Node<'a>,
        incoming: Vec<EdgeEnd>,
        current_helper: Option<usize>,
        scope: &mut ScopeEnv,
    ) -> Exits {
        let mut inner_scope = scope.clone();
        let exits = self.lower_optional_block(
            stmt.child_by_field_name("body"),
            incoming,
            current_helper,
            &mut inner_scope,
        );
        if let Some(body) = stmt.child_by_field_name("body") {
            let mutated = mutated_outer_vars(body, self.src, scope);
            scope.invalidate_vars(&mutated);
        }
        exits
    }

    fn lower_if(
        &mut self,
        stmt: Node<'a>,
        incoming: Vec<EdgeEnd>,
        current_helper: Option<usize>,
        scope: &mut ScopeEnv,
    ) -> Exits {
        let Some(cond) = stmt.child_by_field_name("condition") else {
            return Exits {
                fall: incoming,
                ..Exits::default()
            };
        };
        let pre = self.chain(&collect_calls(cond), incoming, current_helper, scope);
        let mut meta = Map::new();
        if let Some(expected) = authoring_guard(cond, self.src, scope) {
            meta.insert("authoring_when".into(), Value::Bool(expected));
        }
        let (start, end) = line_span(stmt);
        let id = self.add_with_meta(
            NodeKind::Branch,
            self.opened_label(stmt, "condition"),
            start,
            end,
            meta,
        );
        self.link(&pre.exits.fall, &id);
        let mut returns = pre.exits.returns;
        let mut breaks = pre.exits.breaks;

        let mut then_scope = scope.clone();
        let body = self.lower_optional_block(
            stmt.child_by_field_name("consequence"),
            vec![EdgeEnd {
                from: id.clone(),
                kind: EdgeKind::True,
            }],
            current_helper,
            &mut then_scope,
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
                let (next_false, part) = self.lower_elseif(alt, from, current_helper, scope);
                returns.extend(part.returns);
                breaks.extend(part.breaks);
                join.extend(part.fall);
                false_from = Some(next_false);
            } else {
                let mut else_scope = scope.clone();
                let else_flow = self.lower_optional_block(
                    alt.child_by_field_name("body"),
                    vec![EdgeEnd {
                        from,
                        kind: EdgeKind::False,
                    }],
                    current_helper,
                    &mut else_scope,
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
        let mutated = mutated_outer_vars(stmt, self.src, scope);
        scope.invalidate_vars(&mutated);
        Exits {
            fall: join,
            returns,
            breaks,
        }
    }

    fn lower_elseif(
        &mut self,
        alt: Node<'a>,
        false_from: String,
        current_helper: Option<usize>,
        scope: &ScopeEnv,
    ) -> (String, Exits) {
        let cond = alt.child_by_field_name("condition");
        let calls = cond.map(collect_calls).unwrap_or_default();
        let pre = self.chain(
            &calls,
            vec![EdgeEnd {
                from: false_from,
                kind: EdgeKind::False,
            }],
            current_helper,
            scope,
        );
        let mut meta = Map::new();
        if let Some(cond) = cond
            && let Some(expected) = authoring_guard(cond, self.src, scope)
        {
            meta.insert("authoring_when".into(), Value::Bool(expected));
        }
        let (start, end) = line_span(alt);
        let id = self.add_with_meta(
            NodeKind::Branch,
            self.opened_label(alt, "condition"),
            start,
            end,
            meta,
        );
        self.link(&pre.exits.fall, &id);
        let mut alt_scope = scope.clone();
        let body = self.lower_optional_block(
            alt.child_by_field_name("consequence"),
            vec![EdgeEnd {
                from: id.clone(),
                kind: EdgeKind::True,
            }],
            current_helper,
            &mut alt_scope,
        );
        let mut exits = body;
        exits.returns.extend(pre.exits.returns);
        exits.breaks.extend(pre.exits.breaks);
        (id, exits)
    }

    fn lower_while(
        &mut self,
        stmt: Node<'a>,
        incoming: Vec<EdgeEnd>,
        current_helper: Option<usize>,
        scope: &mut ScopeEnv,
    ) -> Exits {
        if let Some(body) = stmt.child_by_field_name("body") {
            let mutated = mutated_outer_vars(body, self.src, scope);
            scope.invalidate_vars(&mutated);
        }
        let calls = stmt
            .child_by_field_name("condition")
            .map(collect_calls)
            .unwrap_or_default();
        let pre = self.chain(&calls, incoming, current_helper, scope);
        let (start, end) = line_span(stmt);
        let loop_id = self.add(
            NodeKind::Loop,
            self.opened_label(stmt, "condition"),
            start,
            end,
        );
        self.link(&pre.exits.fall, &loop_id);
        let back = pre.entry.unwrap_or_else(|| loop_id.clone());
        let mut body_scope = scope.clone();
        let body = self.lower_optional_block(
            stmt.child_by_field_name("body"),
            vec![EdgeEnd {
                from: loop_id.clone(),
                kind: EdgeKind::LoopBody,
            }],
            current_helper,
            &mut body_scope,
        );
        self.finish_loop(&loop_id, &back, &body);
        self.loop_exits(loop_id, pre.exits, body)
    }

    fn lower_for(
        &mut self,
        stmt: Node<'a>,
        incoming: Vec<EdgeEnd>,
        current_helper: Option<usize>,
        scope: &mut ScopeEnv,
    ) -> Exits {
        let clause = stmt.child_by_field_name("clause");
        let calls = clause.map(for_calls).unwrap_or_default();
        let pre = self.chain(&calls, incoming, current_helper, scope);
        if let Some(body) = stmt.child_by_field_name("body") {
            let mutated = mutated_outer_vars(body, self.src, scope);
            scope.invalidate_vars(&mutated);
        }
        let (start, end) = line_span(stmt);
        let loop_id = self.add(
            NodeKind::Loop,
            self.opened_label(stmt, "clause"),
            start,
            end,
        );
        self.link(&pre.exits.fall, &loop_id);
        let mut body_scope = scope.clone();
        if let Some(clause) = clause {
            for name in for_loop_vars(clause, self.src) {
                body_scope.shadow(&name);
            }
        }
        let body = self.lower_optional_block(
            stmt.child_by_field_name("body"),
            vec![EdgeEnd {
                from: loop_id.clone(),
                kind: EdgeKind::LoopBody,
            }],
            current_helper,
            &mut body_scope,
        );
        self.finish_loop(&loop_id, &loop_id, &body);
        self.loop_exits(loop_id, pre.exits, body)
    }

    fn lower_repeat(
        &mut self,
        stmt: Node<'a>,
        incoming: Vec<EdgeEnd>,
        current_helper: Option<usize>,
        scope: &mut ScopeEnv,
    ) -> Exits {
        if let Some(body) = stmt.child_by_field_name("body") {
            let mutated = mutated_outer_vars(body, self.src, scope);
            scope.invalidate_vars(&mutated);
        }
        let cond = stmt.child_by_field_name("condition");
        let label = cond
            .map(|cond| format!("repeat until {}", compact(text(cond, self.src))))
            .unwrap_or_else(|| "repeat".to_string());
        let (start, end) = line_span(stmt);
        let loop_id = self.add(NodeKind::Loop, label, start, end);
        self.link(&incoming, &loop_id);
        let mut body_scope = scope.clone();
        let body = self.lower_optional_block(
            stmt.child_by_field_name("body"),
            vec![EdgeEnd {
                from: loop_id.clone(),
                kind: EdgeKind::LoopBody,
            }],
            current_helper,
            &mut body_scope,
        );
        let calls = cond.map(collect_calls).unwrap_or_default();
        let after = self.chain(&calls, body.fall, current_helper, &body_scope);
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

    fn lower_return(
        &mut self,
        stmt: Node<'a>,
        incoming: Vec<EdgeEnd>,
        current_helper: Option<usize>,
        scope: &ScopeEnv,
    ) -> Exits {
        let pre = self.chain(&collect_calls(stmt), incoming, current_helper, scope);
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

    fn lower_plain(
        &mut self,
        stmt: Node<'a>,
        incoming: Vec<EdgeEnd>,
        current_helper: Option<usize>,
        scope: &mut ScopeEnv,
    ) -> Exits {
        let exits = self
            .chain(&collect_calls(stmt), incoming, current_helper, scope)
            .exits;
        scope.apply_statement(stmt, self.src);
        exits
    }

    fn chain(
        &mut self,
        calls: &[Node<'a>],
        mut incoming: Vec<EdgeEnd>,
        current_helper: Option<usize>,
        scope: &ScopeEnv,
    ) -> Chain {
        if calls.is_empty() {
            return Chain {
                entry: None,
                exits: Exits {
                    fall: incoming,
                    ..Exits::default()
                },
            };
        }
        let allow_pcall = !scope.is_shadowed("pcall");
        let strings = scope.string_bindings();
        let mut entry = None;
        let mut breaks = Vec::new();
        for call in calls {
            let Some(target) = call_target(*call, self.src, allow_pcall) else {
                continue;
            };
            if let Some(mut info) = describe_target(&target, self.src, &strings) {
                if info.kind == NodeKind::Step {
                    let stmt = statement_node(*call);
                    let row = stmt.start_position().row;
                    if starts_line(stmt, self.src)
                        && self
                            .used_doc_rows
                            .last_mut()
                            .is_some_and(|used| used.insert(row))
                        && let Some(docs) = self.docs.get(&row)
                    {
                        info.annotate_step(docs);
                    } else {
                        info.annotate_step(&[]);
                    }
                }
                let (start, end) = line_span(*call);
                let id = self.add_with_meta(info.kind, info.label, start, end, info.meta);
                if entry.is_none() {
                    entry = Some(id.clone());
                }
                self.link(&incoming, &id);
                if info.kind == NodeKind::Step
                    && let Some(cb) = step_callback(&target.args, self.src)
                {
                    self.step_stack.push(StepScope {
                        id: id.clone(),
                        line_start: start,
                        line_end: end,
                    });
                    match cb {
                        StepCallback::Inline { params, body } => {
                            let mut cb_scope = scope.clone();
                            let (_, all) = param_names(params, self.src);
                            for name in all {
                                cb_scope.shadow(&name);
                            }
                            let inner = self.lower_optional_block(
                                body,
                                vec![EdgeEnd {
                                    from: id,
                                    kind: EdgeKind::Next,
                                }],
                                current_helper,
                                &mut cb_scope,
                            );
                            self.step_stack.pop();
                            breaks.extend(inner.breaks);
                            incoming = inner.fall;
                            // A callback return resumes the caller of step, not the workflow exit.
                            incoming.extend(inner.returns);
                            continue;
                        }
                        StepCallback::Helper(helper_name) => {
                            let resolved =
                                self.helpers.resolve_id(&helper_name, current_helper, scope);
                            if let Some(helper_id) = resolved {
                                incoming = self.expand_helper(
                                    helper_id,
                                    &[],
                                    vec![EdgeEnd {
                                        from: id,
                                        kind: EdgeKind::Next,
                                    }],
                                    scope,
                                );
                                self.step_stack.pop();
                                continue;
                            }
                            self.step_stack.pop();
                        }
                    }
                }
                incoming = vec![EdgeEnd {
                    from: id,
                    kind: EdgeKind::Next,
                }];
                continue;
            }
            if target.method.is_none()
                && let Some(helper_id) =
                    self.helpers.resolve_id(&target.root, current_helper, scope)
            {
                let before = self.nodes.len();
                incoming = self.expand_helper(helper_id, &target.args, incoming, scope);
                if entry.is_none() && self.nodes.len() > before {
                    entry = Some(self.nodes[before].id.clone());
                }
            }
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

    fn expand_helper(
        &mut self,
        helper_id: usize,
        args: &[Node<'a>],
        incoming: Vec<EdgeEnd>,
        caller_scope: &ScopeEnv,
    ) -> Vec<EdgeEnd> {
        if self.helper_stack.contains(&helper_id)
            || self.helper_stack.len() >= MAX_HELPER_DEPTH
            || self.helper_expansions >= MAX_HELPER_EXPANSIONS
            || self.nodes.len() >= MAX_HELPER_NODE_BUDGET
        {
            return incoming;
        }
        self.helper_expansions += 1;
        let body = self.helpers.body(helper_id);
        let mut child_scope = self
            .helpers
            .child_scope(helper_id, args, self.src, caller_scope);
        self.helper_stack.push(helper_id);
        self.used_doc_rows.push(HashSet::new());
        let inner = self.lower_optional_block(body, incoming, Some(helper_id), &mut child_scope);
        self.used_doc_rows.pop();
        self.helper_stack.pop();
        let mut fall = inner.fall;
        // Inline helper returns flow back to the caller, not the workflow exit.
        fall.extend(inner.returns);
        fall
    }

    fn add(&mut self, kind: NodeKind, label: String, line_start: usize, line_end: usize) -> String {
        self.add_with_meta(kind, label, line_start, line_end, Map::new())
    }

    fn add_with_meta(
        &mut self,
        kind: NodeKind,
        label: String,
        line_start: usize,
        line_end: usize,
        mut meta: Map<String, Value>,
    ) -> String {
        let line_end = line_end.max(line_start);
        if let Some(owner) = self.step_stack.last()
            && (!self.helper_stack.is_empty()
                || !(owner.line_start <= line_start && line_end <= owner.line_end))
        {
            meta.insert("step_owner".into(), Value::String(owner.id.clone()));
        }
        let id = format!("n{}", self.nodes.len() + 1);
        self.nodes.push(GraphNode {
            id: id.clone(),
            kind,
            label: truncate(label),
            file: self.file.clone(),
            line_start,
            line_end,
            meta,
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
            if self.nodes.iter().any(|node| {
                node.line_start >= start
                    && node.line_end <= end
                    && node.line_start <= line
                    && line <= node.line_end
            }) {
                continue;
            }
            if let Some(index) = self
                .nodes
                .iter()
                .enumerate()
                .filter(|(_, node)| {
                    node.line_start >= start && node.line_end <= end && node.line_end < line
                })
                .max_by_key(|(_, node)| node.line_end)
                .map(|(index, _)| index)
            {
                self.nodes[index].line_end = line;
            } else if let Some(node) = self
                .nodes
                .iter_mut()
                .filter(|node| node.line_start >= start && node.line_end <= end)
                .min_by_key(|node| node.line_start)
            {
                node.line_start = node.line_start.min(line);
            }
        }
    }
}
