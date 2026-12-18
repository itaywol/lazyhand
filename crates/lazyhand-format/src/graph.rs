//! Static control-flow graph of `harness.main`.

use std::collections::{HashMap, HashSet};

use camino::{Utf8Path, Utf8PathBuf};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tree_sitter::{Node, Parser, Tree};

use crate::error::{FormatError, SourceLocation};
use crate::package::HarnessPackage;
use crate::{Workspace, is_logical_harness_name, mentions_drafts, path_is_drafts};

/// JSON document version written on every [`WorkflowGraph`].
pub const WORKFLOW_GRAPH_VERSION: u32 = 1;

const LABEL_MAX: usize = 80;

/// Static control-flow graph of `harness.main`.
///
/// `file` plus `line_start`/`line_end` use the same path and 1-based lines as `flow.line`
/// events, so a visualizer can overlay a live stream without rewriting paths.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkflowGraph {
    pub v: u32,
    pub harness: String,
    pub version: String,
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
}

/// One node in a [`WorkflowGraph`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GraphNode {
    pub id: String,
    pub kind: NodeKind,
    pub label: String,
    /// Harness-relative source path. Matches `flow.line` `file`.
    pub file: String,
    /// First source line, 1-based inclusive. Matches `flow.line` `line`.
    pub line_start: usize,
    /// Last source line, 1-based inclusive.
    pub line_end: usize,
    pub meta: Map<String, Value>,
    /// Resolved `harness.run` target in an expanded graph.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subgraph: Option<Box<WorkflowGraph>>,
}

/// How control enters or leaves a node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Entry,
    Branch,
    Loop,
    Capability,
    Judge,
    Permission,
    /// `step(id, fn)`. `meta.id` is present only for a literal ID.
    /// `meta.label`, `meta.description` and `meta.group` come from LuaDoc.
    Step,
    Check,
    Return,
    Exit,
    /// A `harness.run` call. `meta.target` is the child path.
    Subharness,
    /// An `agent.run` call. `meta.prompt_id` is the prompt, and `meta.allow` when it is a static list.
    Agent,
}

/// Detail level for workflow nodes.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphView {
    Steps,
    #[default]
    Detailed,
}

impl NodeKind {
    pub fn visible_in(self, view: GraphView) -> bool {
        match self {
            Self::Entry | Self::Exit | Self::Step | Self::Subharness => true,
            Self::Branch
            | Self::Loop
            | Self::Return
            | Self::Check
            | Self::Capability
            | Self::Judge
            | Self::Permission
            | Self::Agent => view == GraphView::Detailed,
        }
    }
}

/// Directed edge between two nodes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphEdge {
    pub from: String,
    pub to: String,
    pub kind: EdgeKind,
}

/// Why control follows an edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EdgeKind {
    Next,
    True,
    False,
    LoopBody,
    LoopExit,
    LoopBack,
}

impl EdgeKind {
    fn as_str(self) -> &'static str {
        match self {
            EdgeKind::Next => "next",
            EdgeKind::True => "true",
            EdgeKind::False => "false",
            EdgeKind::LoopBody => "loop_body",
            EdgeKind::LoopExit => "loop_exit",
            EdgeKind::LoopBack => "loop_back",
        }
    }
}

impl WorkflowGraph {
    /// Keep source IDs and reconnect visible nodes across hidden paths.
    pub fn filtered(&self, view: GraphView) -> Self {
        let mut graph = self.clone();
        if view == GraphView::Steps {
            graph.filter_steps();
        }
        graph
    }

    fn filter_steps(&mut self) {
        let node_count = self.nodes.len();
        let fallback = !self.nodes.iter().any(|node| node.kind == NodeKind::Step);
        self.nodes.retain_mut(|node| {
            if let Some(child) = &mut node.subgraph {
                child.filter_steps();
            }
            if fallback && let Some(label) = fallback_label(node) {
                node.label = label;
                return true;
            }
            node.kind.visible_in(GraphView::Steps)
        });
        if self.nodes.len() == node_count {
            return;
        }
        let visible: HashSet<_> = self.nodes.iter().map(|node| node.id.as_str()).collect();
        let edges = std::mem::take(&mut self.edges);
        let mut outgoing: HashMap<_, Vec<_>> = HashMap::new();
        for edge in &edges {
            outgoing.entry(&edge.from).or_default().push(edge);
        }
        let mut visited = HashSet::new();
        let mut connections = HashMap::new();
        for edge in &edges {
            if !visible.contains(edge.from.as_str()) {
                continue;
            }
            let mut pending = vec![(&edge.to, edge.kind)];
            while let Some((to, kind)) = pending.pop() {
                if !visited.insert((&edge.from, to, kind)) {
                    continue;
                }
                if visible.contains(to.as_str()) {
                    let index = *connections.entry((&edge.from, to)).or_insert_with(|| {
                        self.edges.push(GraphEdge {
                            from: edge.from.clone(),
                            to: to.clone(),
                            kind,
                        });
                        self.edges.len() - 1
                    });
                    if self.edges[index].kind != kind {
                        self.edges[index].kind = EdgeKind::Next;
                    }
                } else if let Some(next) = outgoing.get(to) {
                    pending.extend(next.iter().rev().map(|e| {
                        let projected = match (kind, e.kind) {
                            (_, EdgeKind::Next) | (EdgeKind::LoopBack, EdgeKind::LoopBody) => kind,
                            (_, other) => other,
                        };
                        (&e.to, projected)
                    }));
                }
            }
        }
        // Only a two-way split has a single decision to which yes/no can refer.
        let mut choices = HashMap::new();
        for edge in &self.edges {
            let entry = choices
                .entry(edge.from.clone())
                .or_insert((0, false, false));
            entry.0 += 1;
            entry.1 |= edge.kind == EdgeKind::True;
            entry.2 |= edge.kind == EdgeKind::False;
        }
        for edge in &mut self.edges {
            let split = choices[&edge.from];
            if (matches!(edge.kind, EdgeKind::True | EdgeKind::False) && split != (2, true, true))
                || (matches!(edge.kind, EdgeKind::LoopExit | EdgeKind::LoopBody) && split.0 == 1)
            {
                edge.kind = EdgeKind::Next;
            }
        }
    }

    /// Render a Mermaid `flowchart TD` diagram.
    ///
    /// Branches are diamonds, loops are stadiums, and `true` / `false` / loop edges are labeled.
    pub fn to_mermaid(&self) -> String {
        let mut out = String::from("flowchart TD\n");
        self.write_mermaid(&mut out, "");
        out
    }

    fn write_mermaid(&self, out: &mut String, prefix: &str) {
        for node in &self.nodes {
            let id = format!("{prefix}{}", node.id);
            if let Some(child) = &node.subgraph {
                out.push_str(&format!(
                    "  subgraph {id}[\"{}\"]\n",
                    mermaid_label(&node.label)
                ));
                child.write_mermaid(out, &format!("{id}_"));
                out.push_str("  end\n");
            } else {
                out.push_str(&mermaid_node(node, &id));
                out.push('\n');
            }
        }
        for edge in &self.edges {
            if edge.kind == EdgeKind::Next {
                out.push_str(&format!(
                    "  {prefix}{} --> {prefix}{}\n",
                    edge.from, edge.to
                ));
            } else {
                out.push_str(&format!(
                    "  {prefix}{} -->|{}| {prefix}{}\n",
                    edge.from,
                    edge.kind.as_str(),
                    edge.to
                ));
            }
        }
    }
}

/// Build a deterministic control-flow graph of `harness.main`.
pub fn build_workflow_graph(pkg: &HarnessPackage) -> Result<WorkflowGraph, FormatError> {
    let file = pkg.lua_chunk_name();
    let src = pkg.lua_source.text.as_str();
    let tree = parse_tree(src, &file)?;
    let main = find_main(tree.root_node(), src)
        .ok_or_else(|| graph_err(&file, 1, "harness.lua must define `function harness.main`"))?;
    let mut builder = Builder {
        src,
        file,
        docs: step_docs(src, tree.root_node()),
        nodes: Vec::new(),
        edges: Vec::new(),
    };
    builder.lower_main(main);
    Ok(WorkflowGraph {
        v: WORKFLOW_GRAPH_VERSION,
        harness: pkg.manifest.name.clone(),
        version: pkg.manifest.version.clone(),
        nodes: builder.nodes,
        edges: builder.edges,
    })
}

/// Recursively expand statically resolvable child harnesses without executing Lua.
pub fn build_expanded_workflow_graph(pkg: &HarnessPackage) -> Result<WorkflowGraph, FormatError> {
    let root = pkg
        .root
        .canonicalize_utf8()
        .unwrap_or_else(|_| pkg.root.clone());
    let workspace = Workspace::discover(root.as_std_path());
    let mut graph = build_workflow_graph(pkg)?;
    expand_children(&mut graph, workspace.as_ref(), &mut vec![root]);
    Ok(graph)
}

fn expand_children(
    graph: &mut WorkflowGraph,
    workspace: Option<&Workspace>,
    stack: &mut Vec<Utf8PathBuf>,
) {
    const MAX_CHILD_DEPTH: usize = 8;
    if stack.len() > MAX_CHILD_DEPTH {
        return;
    }
    for node in &mut graph.nodes {
        if node.kind != NodeKind::Subharness {
            continue;
        }
        let Some(target) = node.meta.get("target").and_then(Value::as_str) else {
            continue;
        };
        let Some(dir) = child_dir(stack.last().unwrap(), workspace, target.trim()) else {
            continue;
        };
        if stack.contains(&dir) {
            continue;
        }
        let Ok(mut child) = HarnessPackage::load(&dir).and_then(|pkg| build_workflow_graph(&pkg))
        else {
            continue;
        };
        stack.push(dir);
        expand_children(&mut child, workspace, stack);
        stack.pop();
        node.subgraph = Some(Box::new(child));
    }
}

fn child_dir(
    parent: &Utf8Path,
    workspace: Option<&Workspace>,
    target: &str,
) -> Option<Utf8PathBuf> {
    if target.is_empty() || mentions_drafts(target) || Utf8Path::new(target).is_absolute() {
        return None;
    }
    let (dir, boundary) = if is_logical_harness_name(target) {
        let workspace = workspace?;
        let member = workspace.find_member(target).ok()??;
        (
            Utf8PathBuf::from_path_buf(member.dir).ok()?,
            workspace.root.as_path(),
        )
    } else {
        (parent.join(target), parent)
    };
    let dir = dir.canonicalize_utf8().ok()?;
    (dir.starts_with(boundary) && !path_is_drafts(dir.as_std_path())).then_some(dir)
}

fn fallback_label(node: &GraphNode) -> Option<String> {
    let key = match node.kind {
        NodeKind::Agent => "prompt_id",
        NodeKind::Judge => "prompt",
        NodeKind::Subharness => "target",
        NodeKind::Permission | NodeKind::Capability => "action",
        _ => return None,
    };
    let id = node
        .meta
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or(&node.label);
    Some(truncate(humanize(id.trim_start_matches("./"))))
}

fn humanize(id: &str) -> String {
    let label = id.replace(['_', '-', '.'], " ");
    let mut chars = label.trim().chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => id.to_owned(),
    }
}

fn step_docs<'a>(src: &'a str, root: Node<'_>) -> HashMap<usize, Vec<&'a str>> {
    let mut docs = HashMap::new();
    let mut lines = Vec::new();
    let mut offset = 0;
    for (row, line) in src.split_inclusive('\n').enumerate() {
        let trimmed = line.trim_start();
        let start = offset + line.len() - trimmed.len();
        offset += line.len();
        if let Some(doc) = trimmed.strip_prefix("---")
            && !doc.starts_with('-')
            && root
                .named_descendant_for_byte_range(start, start + 3)
                .is_some_and(|node| node.kind() == "comment")
        {
            lines.push(doc.trim());
        } else if !lines.is_empty() {
            docs.insert(row, std::mem::take(&mut lines));
        }
    }
    docs
}

fn statement_row(mut node: Node<'_>) -> usize {
    while let Some(parent) = node.parent() {
        if parent.kind() == "block" {
            break;
        }
        node = parent;
    }
    node.start_position().row
}

fn mermaid_node(node: &GraphNode, id: &str) -> String {
    let label = mermaid_label(&node.label);
    match node.kind {
        NodeKind::Branch => format!("  {id}{{\"{label}\"}}"),
        NodeKind::Loop => format!("  {id}([\"{label}\"])"),
        NodeKind::Exit => format!("  {id}((\"{label}\"))"),
        NodeKind::Subharness => format!("  {id}[[\"{label}\"]]"),
        NodeKind::Agent => format!("  {id}{{{{\"{label}\"}}}}"),
        _ => format!("  {id}[\"{label}\"]"),
    }
}

fn mermaid_label(label: &str) -> String {
    label.replace(['"', '\\', '|', '#'], "'")
}

fn graph_err(file: &str, line: usize, message: impl Into<String>) -> FormatError {
    FormatError::Validation {
        location: SourceLocation::with_pos(file, line, 1),
        message: message.into(),
    }
}

fn parse_tree(src: &str, file: &str) -> Result<Tree, FormatError> {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_lua::LANGUAGE.into())
        .map_err(|err| graph_err(file, 1, format!("failed to load the Lua grammar: {err}")))?;
    let tree = parser
        .parse(src, None)
        .ok_or_else(|| graph_err(file, 1, format!("failed to parse {file}")))?;
    let root = tree.root_node();
    if root.has_error() {
        let err_node = first_error(root).unwrap_or(root);
        let line = err_node.start_position().row + 1;
        return Err(graph_err(
            file,
            line,
            format!("{file} has a Lua syntax error near line {line}"),
        ));
    }
    Ok(tree)
}

fn first_error(node: Node<'_>) -> Option<Node<'_>> {
    if node.is_error() || node.is_missing() {
        return Some(node);
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if let Some(found) = first_error(child) {
            return Some(found);
        }
    }
    None
}

struct MainFn<'a> {
    span: Node<'a>,
    body: Option<Node<'a>>,
}

fn find_main<'a>(root: Node<'a>, src: &str) -> Option<MainFn<'a>> {
    let mut found = None;
    let mut cursor = root.walk();
    for child in root.named_children(&mut cursor) {
        if let Some(main) = as_main(child, src) {
            found = Some(main);
        }
    }
    found
}

fn as_main<'a>(node: Node<'a>, src: &str) -> Option<MainFn<'a>> {
    if let Some(main) = main_from_node(node, src) {
        return Some(main);
    }
    if node.kind() == "function_declaration" || node.kind() == "assignment_statement" {
        return None;
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if let Some(main) = main_from_node(child, src) {
            return Some(main);
        }
    }
    None
}

fn main_from_node<'a>(node: Node<'a>, src: &str) -> Option<MainFn<'a>> {
    match node.kind() {
        "function_declaration" => {
            let name = node.child_by_field_name("name")?;
            if !is_harness_main(name, src) {
                return None;
            }
            Some(MainFn {
                span: node,
                body: node.child_by_field_name("body"),
            })
        }
        "assignment_statement" => {
            let is_main = named_of_kind(node, "variable_list")
                .and_then(|list| first_named(list))
                .is_some_and(|var| is_harness_main(var, src));
            if !is_main {
                return None;
            }
            let expr = named_of_kind(node, "expression_list").and_then(|list| first_named(list))?;
            if expr.kind() != "function_definition" {
                return None;
            }
            Some(MainFn {
                span: expr,
                body: expr.child_by_field_name("body"),
            })
        }
        _ => None,
    }
}

fn is_harness_main(node: Node<'_>, src: &str) -> bool {
    if node.kind() != "dot_index_expression" {
        return false;
    }
    let Some(table) = node.child_by_field_name("table") else {
        return false;
    };
    let Some(field) = node.child_by_field_name("field") else {
        return false;
    };
    table.kind() == "identifier" && text(table, src) == "harness" && text(field, src) == "main"
}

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

struct Builder<'a> {
    src: &'a str,
    file: String,
    docs: HashMap<usize, Vec<&'a str>>,
    nodes: Vec<GraphNode>,
    edges: Vec<GraphEdge>,
}

impl<'a> Builder<'a> {
    fn lower_main(&mut self, main: MainFn<'a>) {
        let (fn_start, fn_end) = line_span(main.span);
        let entry = self.add(NodeKind::Entry, "harness.main".into(), fn_start, fn_start);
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
                // A callback return resumes the caller of step, not the harness exit.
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

struct CallInfo {
    kind: NodeKind,
    label: String,
    meta: Map<String, Value>,
}

impl CallInfo {
    fn annotate_step(&mut self, docs: &[&str]) {
        let mut plain = docs
            .iter()
            .copied()
            .filter(|line| !line.is_empty() && !line.starts_with('@'));
        if let Some(label) = plain.next() {
            self.label = label.to_owned();
        }
        insert_str(&mut self.meta, "label", &self.label);
        let description = plain.collect::<Vec<_>>().join("\n");
        if !description.is_empty() {
            insert_str(&mut self.meta, "description", &description);
        }
        if let Some(group) = docs.iter().find_map(|line| line.strip_prefix("@group "))
            && !group.trim().is_empty()
        {
            insert_str(&mut self.meta, "group", group.trim());
        }
    }
}

fn describe_call(call: Node<'_>, src: &str) -> Option<CallInfo> {
    let (root, method) = call_parts(call, src)?;
    let mut meta = Map::new();
    let (kind, label) = match (root.as_str(), method.as_deref()) {
        ("shell", Some("run")) => {
            let program =
                arg_table(call).and_then(|table| table_string_field(table, "program", src));
            insert_str(&mut meta, "capability", "shell");
            insert_str(&mut meta, "action", "shell.run");
            if let Some(program) = &program {
                insert_str(&mut meta, "program", program);
            }
            (NodeKind::Capability, with_detail("shell.run", program))
        }
        ("fs", Some(method @ ("read" | "write" | "list" | "exists"))) => {
            let path = first_string_arg(call, src);
            let action = format!("fs.{method}");
            insert_str(&mut meta, "capability", "fs");
            insert_str(&mut meta, "action", &action);
            if let Some(path) = &path {
                insert_str(&mut meta, "path", path);
            }
            (NodeKind::Capability, with_detail(&action, path))
        }
        ("mcp", Some(method @ ("call" | "list" | "search"))) => {
            let server = (method != "search")
                .then(|| positional_string(call, src, 0))
                .flatten();
            let tool = (method == "call")
                .then(|| positional_string(call, src, 1))
                .flatten();
            let query = (method == "search")
                .then(|| positional_string(call, src, 0))
                .flatten();
            let action = format!("mcp.{method}");
            insert_str(&mut meta, "capability", "mcp");
            insert_str(&mut meta, "action", &action);
            if let Some(server) = &server {
                insert_str(&mut meta, "server", server);
            }
            if let Some(tool) = &tool {
                insert_str(&mut meta, "tool", tool);
            }
            if let Some(query) = &query {
                insert_str(&mut meta, "query", query);
            }
            let detail = match method {
                "call" => match (&server, &tool) {
                    (Some(server), Some(tool)) => Some(format!("{server}.{tool}")),
                    (Some(server), None) => Some(server.clone()),
                    _ => None,
                },
                "list" => server.clone(),
                _ => query.clone(),
            };
            (NodeKind::Capability, with_detail(&action, detail))
        }
        ("http", Some("request")) => {
            let table = arg_table(call);
            let method = table.and_then(|table| table_string_field(table, "method", src));
            let url = table.and_then(|table| table_string_field(table, "url", src));
            insert_str(&mut meta, "capability", "http");
            insert_str(&mut meta, "action", "http.request");
            if let Some(method) = &method {
                insert_str(&mut meta, "method", method);
            }
            if let Some(url) = &url {
                insert_str(&mut meta, "url", url);
            }
            (NodeKind::Capability, with_detail("http.request", url))
        }
        ("input", Some("ask")) => {
            insert_str(&mut meta, "capability", "input");
            insert_str(&mut meta, "action", "input.ask");
            let prompt = arg_table(call).and_then(|table| table_string_field(table, "prompt", src));
            if let Some(prompt) = &prompt {
                insert_str(&mut meta, "prompt", prompt);
            }
            (NodeKind::Capability, with_detail("input.ask", prompt))
        }
        ("judge", None) => {
            let prompt = arg_table(call).and_then(|table| table_string_field(table, "prompt", src));
            if let Some(prompt) = &prompt {
                insert_str(&mut meta, "prompt", prompt);
            }
            (NodeKind::Judge, with_detail("judge", prompt))
        }
        ("harness", Some("run")) => {
            let target = first_string_arg(call, src);
            if let Some(target) = &target {
                insert_str(&mut meta, "target", target);
            }
            (NodeKind::Subharness, with_detail("harness.run", target))
        }
        ("agent", Some("run")) => {
            let prompt_id = first_string_arg(call, src);
            if let Some(prompt_id) = &prompt_id {
                insert_str(&mut meta, "prompt_id", prompt_id);
            }
            if let Some(allow) = static_allow(call, src) {
                meta.insert("allow".into(), json!(allow));
            }
            (NodeKind::Agent, with_detail("agent.run", prompt_id))
        }
        ("permissions", Some("propose")) => {
            let action = arg_table(call).and_then(|table| table_string_field(table, "action", src));
            if let Some(action) = &action {
                insert_str(&mut meta, "action", action);
            }
            (
                NodeKind::Permission,
                with_detail("permissions.propose", action),
            )
        }
        ("permissions", Some("request")) => {
            let action = arg_table(call).and_then(|table| table_string_field(table, "action", src));
            if let Some(action) = &action {
                insert_str(&mut meta, "action", action);
            }
            (
                NodeKind::Permission,
                with_detail("permissions.request", action),
            )
        }
        ("step", None) => {
            let name = first_string_arg(call, src);
            if let Some(name) = &name {
                insert_str(&mut meta, "name", name);
                insert_str(&mut meta, "id", name);
            }
            (
                NodeKind::Step,
                name.as_deref()
                    .map(humanize)
                    .unwrap_or_else(|| "step".into()),
            )
        }
        ("check", Some("record")) => {
            let name = first_string_arg(call, src);
            if let Some(name) = &name {
                insert_str(&mut meta, "check", name);
            }
            (NodeKind::Check, with_detail("check.record", name))
        }
        _ => return None,
    };
    Some(CallInfo { kind, label, meta })
}

fn insert_str(meta: &mut Map<String, Value>, key: &str, value: &str) {
    meta.insert(key.to_string(), json!(value));
}

fn with_detail(base: &str, detail: Option<String>) -> String {
    match detail {
        Some(detail) if !detail.is_empty() && detail.chars().count() <= 60 => {
            format!("{base} {detail}")
        }
        _ => base.to_string(),
    }
}

fn call_parts(call: Node<'_>, src: &str) -> Option<(String, Option<String>)> {
    let name = call.child_by_field_name("name")?;
    match name.kind() {
        "identifier" => Some((text(name, src).to_string(), None)),
        "dot_index_expression" => {
            let table = name.child_by_field_name("table")?;
            let field = name.child_by_field_name("field")?;
            if table.kind() != "identifier" {
                return None;
            }
            Some((
                text(table, src).to_string(),
                Some(text(field, src).to_string()),
            ))
        }
        _ => None,
    }
}

fn collect_calls<'a>(node: Node<'a>, src: &str) -> Vec<Node<'a>> {
    let mut out = Vec::new();
    walk_calls(node, src, &mut out);
    out
}

fn walk_calls<'a>(node: Node<'a>, src: &str, out: &mut Vec<Node<'a>>) {
    if node.kind() == "function_definition" || node.kind() == "function_declaration" {
        return;
    }
    if node.kind() == "function_call" {
        for child in named_children(node) {
            walk_calls(child, src, out);
        }
        if describe_call(node, src).is_some() {
            out.push(node);
        }
        return;
    }
    for child in named_children(node) {
        walk_calls(child, src, out);
    }
}

fn for_calls<'a>(clause: Node<'a>, src: &str) -> Vec<Node<'a>> {
    let mut out = Vec::new();
    match clause.kind() {
        "for_numeric_clause" => {
            for field in ["start", "end", "step"] {
                if let Some(expr) = clause.child_by_field_name(field) {
                    walk_calls(expr, src, &mut out);
                }
            }
        }
        "for_generic_clause" => {
            for child in named_children(clause) {
                if child.kind() == "expression_list" {
                    walk_calls(child, src, &mut out);
                }
            }
        }
        _ => {}
    }
    out
}

fn callback_body(call: Node<'_>) -> Option<Node<'_>> {
    let args = call.child_by_field_name("arguments")?;
    named_children(args).into_iter().find_map(|child| {
        if child.kind() == "function_definition" {
            child.child_by_field_name("body")
        } else {
            None
        }
    })
}

fn arg_table(call: Node<'_>) -> Option<Node<'_>> {
    let args = call.child_by_field_name("arguments")?;
    named_children(args)
        .into_iter()
        .find(|child| child.kind() == "table_constructor")
}

fn static_allow(call: Node<'_>, src: &str) -> Option<Vec<String>> {
    let args = call.child_by_field_name("arguments")?;
    let table = named_children(args)
        .into_iter()
        .find(|child| child.kind() == "table_constructor")?;
    let allow = named_field_value(table, "allow", src)?;
    if allow.kind() != "table_constructor" {
        return None;
    }
    let mut items = Vec::new();
    for field in named_children(allow) {
        if field.kind() != "field" || field.child_by_field_name("name").is_some() {
            return None;
        }
        let value = field.child_by_field_name("value")?;
        items.push(lua_string(value, src)?);
    }
    Some(items)
}

fn named_field_value<'a>(table: Node<'a>, key: &str, src: &str) -> Option<Node<'a>> {
    for field in named_children(table) {
        if field.kind() != "field" {
            continue;
        }
        let Some(name) = field.child_by_field_name("name") else {
            continue;
        };
        if text(name, src) == key {
            return field.child_by_field_name("value");
        }
    }
    None
}

fn positional_string(call: Node<'_>, src: &str, index: usize) -> Option<String> {
    let args = call.child_by_field_name("arguments")?;
    let node = named_children(args).into_iter().nth(index)?;
    lua_string(node, src)
}

fn first_string_arg(call: Node<'_>, src: &str) -> Option<String> {
    let args = call.child_by_field_name("arguments")?;
    let first = first_named(args)?;
    lua_string(first, src)
}

fn table_string_field(table: Node<'_>, key: &str, src: &str) -> Option<String> {
    for field in named_children(table) {
        if field.kind() != "field" {
            continue;
        }
        let Some(name) = field.child_by_field_name("name") else {
            continue;
        };
        if text(name, src) != key {
            continue;
        }
        let value = field.child_by_field_name("value")?;
        return lua_string(value, src);
    }
    None
}

fn lua_string(node: Node<'_>, src: &str) -> Option<String> {
    if node.kind() != "string" {
        return None;
    }
    let mut content = String::new();
    for child in named_children(node) {
        if child.kind() == "string_content" {
            content.push_str(text(child, src));
        }
    }
    Some(content)
}

fn named_children<'a>(node: Node<'a>) -> Vec<Node<'a>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).collect()
}

fn field_nodes<'a>(node: Node<'a>, field: &str) -> Vec<Node<'a>> {
    let mut cursor = node.walk();
    node.children_by_field_name(field, &mut cursor).collect()
}

fn named_of_kind<'a>(node: Node<'a>, kind: &str) -> Option<Node<'a>> {
    named_children(node)
        .into_iter()
        .find(|child| child.kind() == kind)
}

fn first_named(node: Node<'_>) -> Option<Node<'_>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).next()
}

fn line_span(node: Node<'_>) -> (usize, usize) {
    let start = node.start_position().row + 1;
    let end_pos = node.end_position();
    let mut end = end_pos.row + 1;
    if end_pos.column == 0 && end > start {
        end -= 1;
    }
    (start, end.max(start))
}

fn text<'a>(node: Node<'_>, src: &'a str) -> &'a str {
    src.get(node.start_byte()..node.end_byte()).unwrap_or("")
}

fn compact(src: &str) -> String {
    src.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate(label: String) -> String {
    if label.chars().count() <= LABEL_MAX {
        return label;
    }
    let mut out: String = label.chars().take(LABEL_MAX - 3).collect();
    out.push_str("...");
    out
}

#[cfg(test)]
mod tests {
    use camino::Utf8Path;
    use serde_json::json;

    use super::*;

    fn graph_of(lua: &str) -> WorkflowGraph {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("manifest.yaml"),
            "schema: lazyhand/1\nname: sample\nversion: 0.1.0\n",
        )
        .unwrap();
        std::fs::write(tmp.path().join("harness.lua"), lua).unwrap();
        let pkg = crate::HarnessPackage::load(Utf8Path::from_path(tmp.path()).unwrap()).unwrap();
        let graph = build_workflow_graph(&pkg).unwrap();
        assert_eq!(graph, build_workflow_graph(&pkg).unwrap());
        graph
    }

    #[test]
    fn cfg_covers_branches_loops_capabilities_and_stable_ids() {
        let src = r#"function harness.main()
  if a then
    shell.run { program = "git" }
  elseif b then
    fs.write("out.txt", "x")
  else
    http.request { method = "GET", url = "https://example.com" }
  end
  for _, f in ipairs(findings) do
    judge { prompt = "triage-finding" }
  end
  local n = 0
  while n < 2 do
    check.record("more", true)
    n = n + 1
  end
  repeat
    permissions.request { action = "fs.write", path = "p" }
    break
  until done
  step("wrap", function()
    fs.read("in.txt")
  end)
  return { status = "ok" }
end
"#;
        let graph = graph_of(src);
        assert_eq!(graph.v, 1);
        assert_eq!(graph.harness, "sample");
        assert_eq!(graph.version, "0.1.0");
        assert!(graph.nodes.iter().all(|node| node.file == "harness.lua"));

        let summary: Vec<_> = graph
            .nodes
            .iter()
            .map(|node| (node.id.as_str(), node.kind, node.label.as_str()))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("n1", NodeKind::Entry, "harness.main"),
                ("n2", NodeKind::Branch, "if a"),
                ("n3", NodeKind::Capability, "shell.run git"),
                ("n4", NodeKind::Branch, "elseif b"),
                ("n5", NodeKind::Capability, "fs.write out.txt"),
                (
                    "n6",
                    NodeKind::Capability,
                    "http.request https://example.com"
                ),
                ("n7", NodeKind::Loop, "for _, f in ipairs(findings)"),
                ("n8", NodeKind::Judge, "judge triage-finding"),
                ("n9", NodeKind::Loop, "while n < 2"),
                ("n10", NodeKind::Check, "check.record more"),
                ("n11", NodeKind::Loop, "repeat until done"),
                ("n12", NodeKind::Permission, "permissions.request fs.write"),
                ("n13", NodeKind::Step, "Wrap"),
                ("n14", NodeKind::Capability, "fs.read in.txt"),
                ("n15", NodeKind::Return, "return { status = \"ok\" }"),
                ("n16", NodeKind::Exit, "exit"),
            ]
        );

        let edges: Vec<_> = graph
            .edges
            .iter()
            .map(|edge| (edge.from.as_str(), edge.kind, edge.to.as_str()))
            .collect();
        assert_eq!(
            edges,
            vec![
                ("n1", EdgeKind::Next, "n2"),
                ("n2", EdgeKind::True, "n3"),
                ("n2", EdgeKind::False, "n4"),
                ("n4", EdgeKind::True, "n5"),
                ("n4", EdgeKind::False, "n6"),
                ("n3", EdgeKind::Next, "n7"),
                ("n5", EdgeKind::Next, "n7"),
                ("n6", EdgeKind::Next, "n7"),
                ("n7", EdgeKind::LoopBody, "n8"),
                ("n8", EdgeKind::LoopBack, "n7"),
                ("n7", EdgeKind::LoopExit, "n9"),
                ("n9", EdgeKind::LoopBody, "n10"),
                ("n10", EdgeKind::LoopBack, "n9"),
                ("n9", EdgeKind::LoopExit, "n11"),
                ("n11", EdgeKind::LoopBody, "n12"),
                ("n11", EdgeKind::LoopExit, "n13"),
                ("n12", EdgeKind::LoopExit, "n13"),
                ("n13", EdgeKind::Next, "n14"),
                ("n14", EdgeKind::Next, "n15"),
                ("n15", EdgeKind::Next, "n16"),
            ]
        );

        let shell = &graph.nodes[2];
        assert_eq!(
            shell.meta,
            json!({"capability": "shell", "action": "shell.run", "program": "git"})
                .as_object()
                .unwrap()
                .clone()
        );
        assert_eq!(
            graph.nodes[7].meta,
            json!({"prompt": "triage-finding"})
                .as_object()
                .unwrap()
                .clone()
        );
        assert_eq!(
            graph.nodes[9].meta,
            json!({"check": "more"}).as_object().unwrap().clone()
        );
        assert_eq!(
            graph.nodes[11].meta,
            json!({"action": "fs.write"}).as_object().unwrap().clone()
        );
        assert!(graph.nodes[0].meta.is_empty());

        let lines: Vec<_> = src.lines().collect();
        for node in &graph.nodes {
            assert!(node.line_start >= 1 && node.line_end >= node.line_start);
            assert!(node.line_end <= lines.len());
            let needle = match node.kind {
                NodeKind::Entry => "harness.main",
                NodeKind::Exit => "end",
                NodeKind::Branch if node.label.starts_with("elseif") => "elseif",
                NodeKind::Branch => "if",
                NodeKind::Loop if node.label.starts_with("for") => "for",
                NodeKind::Loop if node.label.starts_with("while") => "while",
                NodeKind::Loop => "repeat",
                NodeKind::Capability if node.label.starts_with("shell") => "shell.run",
                NodeKind::Capability if node.label.starts_with("fs.write") => "fs.write",
                NodeKind::Capability if node.label.starts_with("fs.read") => "fs.read",
                NodeKind::Capability => "http.request",
                NodeKind::Judge => "judge",
                NodeKind::Permission => "permissions",
                NodeKind::Subharness => "harness.run",
                NodeKind::Agent => "agent.run",
                NodeKind::Step => "step(",
                NodeKind::Check => "check.record",
                NodeKind::Return => "return",
            };
            assert!(
                lines[node.line_start - 1..=node.line_end - 1]
                    .iter()
                    .any(|line| line.contains(needle)),
                "{needle} not in {}:{:?} for {}",
                node.line_start,
                &lines[node.line_start - 1..=node.line_end - 1],
                node.label
            );
        }

        let mermaid = graph.to_mermaid();
        assert!(mermaid.starts_with("flowchart TD\n"));
        assert!(mermaid.contains("n2{\"if a\"}"));
        assert!(mermaid.contains("n7([\"for _, f in ipairs(findings)\"])"));
        assert!(mermaid.contains("n1 --> n2"));
        assert!(mermaid.contains("n2 -->|true| n3"));
        assert!(mermaid.contains("n2 -->|false| n4"));
        assert!(mermaid.contains("n7 -->|loop_body| n8"));
        assert!(mermaid.contains("n8 -->|loop_back| n7"));
        assert!(mermaid.contains("n7 -->|loop_exit| n9"));
        assert!(mermaid.contains("n16((\"exit\"))"));
    }

    #[test]
    fn step_labels_use_only_adjacent_luadoc_on_the_calling_statement() {
        let graph = graph_of(
            r#"function harness.main()
  --- Not a step
  local route = judge { prompt = "route" }
  --- Choose a workflow
  --- Match this task.
  --- @group Routing
  --- Use the best candidate.
  local match =
    step("route_task", function() end)
  -- Not a label
  step("route_task", function() end)
  --- Too far away

  step("explore_task", function() end)
  local note = [[
  --- Not a comment]]
  step("save_note", function() end)
  if route then
    --- Publish results
    return step(route.id, function() end)
  end
end"#,
        );
        assert_eq!(graph.nodes[1].label, "judge route");
        let step = &graph.nodes[2];
        assert_eq!(step.label, "Choose a workflow");
        assert_eq!(step.meta["label"], step.label);
        assert_eq!(step.meta["id"], "route_task");
        assert_eq!(
            step.meta["description"],
            "Match this task.\nUse the best candidate."
        );
        assert_eq!(step.meta["group"], "Routing");
        assert_eq!(step.line_start, 9);
        assert_eq!(graph.nodes[3].label, "Route task");
        assert_eq!(graph.nodes[4].label, "Explore task");
        assert_eq!(graph.nodes[5].label, "Save note");
        assert_eq!(graph.nodes[6].label, "if route");
        assert_eq!(graph.nodes[7].label, "Publish results");
        assert!(!graph.nodes[7].meta.contains_key("id"));
        assert!(graph.to_mermaid().contains("Choose a workflow"));
    }

    #[test]
    fn steps_reconnect_alternatives_and_cycles_without_duplicate_edges() {
        let graph = graph_of(
            r#"function harness.main()
  step("start", function()
    agent.run("work")
    judge { prompt = "rate" }
    fs.read("input")
  end)
  while waiting do check.record("busy", true) end
  if ready then
    harness.run("child")
  else
    permissions.request { action = "fs.write" }
  end
  step("finish", function() end)
end"#,
        );
        assert_eq!(graph.filtered(GraphView::Detailed), graph);
        let steps = graph.filtered(GraphView::Steps);
        assert_eq!(
            steps.nodes.iter().map(|node| node.kind).collect::<Vec<_>>(),
            [
                NodeKind::Entry,
                NodeKind::Step,
                NodeKind::Subharness,
                NodeKind::Step,
                NodeKind::Exit
            ]
        );
        let edges: Vec<_> = steps
            .edges
            .iter()
            .map(|edge| (edge.from.as_str(), edge.to.as_str()))
            .collect();
        assert_eq!(
            edges,
            [
                ("n1", "n2"),
                ("n2", "n9"),
                ("n2", "n11"),
                ("n9", "n11"),
                ("n11", "n12")
            ]
        );
    }

    #[test]
    fn step_edges_keep_branches_and_loop_directions_but_not_ambiguous_choices() {
        let steps = graph_of(
            r#"function harness.main()
  if ready then step("a", function() end) else step("b", function() end) end
  while again do step("retry", function() end) end
  if done then print("done") end
  step("finish", function() end)
end"#,
        )
        .filtered(GraphView::Steps);
        let kinds = |index: usize| {
            steps
                .edges
                .iter()
                .filter(|e| e.from == steps.nodes[index].id)
                .map(|e| e.kind)
                .collect::<Vec<_>>()
        };
        assert_eq!(kinds(0), [EdgeKind::True, EdgeKind::False]);
        assert_eq!(kinds(1), [EdgeKind::LoopBody, EdgeKind::Next]);
        assert_eq!(kinds(3), [EdgeKind::LoopBack, EdgeKind::Next]);
        assert_eq!(kinds(4), [EdgeKind::Next]);
    }

    #[test]
    fn step_free_graph_falls_back_to_humanized_action_nodes() {
        let graph = graph_of(
            r#"function harness.main()
  agent.run("read_issue")
  judge { prompt = "rank-issues" }
  harness.run("prepare_reply")
  permissions.request { action = "fs.write" }
  check.record("done", true)
  return fs.read("reply")
end"#,
        )
        .filtered(GraphView::Steps);
        assert_eq!(
            graph
                .nodes
                .iter()
                .map(|node| node.label.as_str())
                .collect::<Vec<_>>(),
            [
                "harness.main",
                "Read issue",
                "Rank issues",
                "Prepare reply",
                "Fs write",
                "Fs read",
                "exit"
            ]
        );
        assert_eq!(graph.edges.len(), graph.nodes.len() - 1);
    }

    #[test]
    fn nested_step_returns_resume_the_enclosing_block() {
        let graph = graph_of(
            r#"function harness.main()
  step("outer", function()
    step("inner", function()
      return harness.run("child")
    end)
    return judge { prompt = "review" }
  end)
  check.record("complete", true)
end"#,
        );
        assert_eq!(
            graph.nodes.iter().map(|n| n.kind).collect::<Vec<_>>(),
            [
                NodeKind::Entry,
                NodeKind::Step,
                NodeKind::Step,
                NodeKind::Subharness,
                NodeKind::Return,
                NodeKind::Judge,
                NodeKind::Return,
                NodeKind::Check,
                NodeKind::Exit
            ]
        );
        assert_eq!(graph.edges.len(), graph.nodes.len() - 1);
        for (pair, edge) in graph.nodes.windows(2).zip(&graph.edges) {
            assert_eq!(edge.from, pair[0].id);
            assert_eq!(edge.to, pair[1].id);
        }
    }

    #[test]
    fn expansion_resolves_nested_step_children_and_stops_at_cycles() {
        let tmp = tempfile::tempdir().unwrap();
        let root = Utf8Path::from_path(tmp.path()).unwrap();
        std::fs::write(
            root.join("lazyhand.toml"),
            "[workspace]\nharnesses = ['.', 'harnesses/*']\n",
        )
        .unwrap();
        for (path, name, body) in [
            (
                ".",
                "root",
                r#"
                step("delegate", function()
                  return harness.run("child")
                end)
                harness.run(inputs.target)
                harness.run("missing")
                harness.run("./_drafts/draft")
            "#,
            ),
            (
                "harnesses/child",
                "child",
                r#"
                step("submit", function() return harness.run("./nested") end)
            "#,
            ),
            (
                "harnesses/child/nested",
                "nested",
                r#"
                agent.run("inspect_issue")
                harness.run("root")
            "#,
            ),
            ("_drafts/draft", "draft", "return {}"),
        ] {
            let dir = root.join(path);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("manifest.yaml"),
                format!("schema: lazyhand/1\nname: {name}\nversion: 0.1.0\n"),
            )
            .unwrap();
            std::fs::write(
                dir.join("harness.lua"),
                format!("function harness.main(inputs)\n{body}\nend"),
            )
            .unwrap();
        }
        let pkg = HarnessPackage::load(root).unwrap();
        let plain = build_workflow_graph(&pkg).unwrap();
        assert!(!serde_json::to_string(&plain).unwrap().contains("subgraph"));
        let graph = build_expanded_workflow_graph(&pkg)
            .unwrap()
            .filtered(GraphView::Steps);
        let child = graph.nodes[2].subgraph.as_ref().unwrap();
        assert_eq!(child.harness, "child");
        assert!(graph.nodes[3..].iter().all(|node| node.subgraph.is_none()));
        let nested = child.nodes[2].subgraph.as_ref().unwrap();
        assert_eq!(nested.harness, "nested");
        assert_eq!(nested.nodes[1].label, "Inspect issue");
        assert!(nested.nodes[2].subgraph.is_none());
        let mermaid = graph.to_mermaid();
        assert!(mermaid.contains("subgraph n3["));
        assert!(mermaid.contains("n3_n3_n1 --> n3_n3_n2"));
    }

    #[test]
    fn harness_run_is_a_subharness_node() {
        let graph = graph_of(
            r#"function harness.main(inputs)
  local child = harness.run("./sub/child", { repo = inputs.repo })
  return child.output
end
"#,
        );
        let node = graph
            .nodes
            .iter()
            .find(|node| node.kind == NodeKind::Subharness)
            .expect("subharness node");
        assert_eq!(node.label, "harness.run ./sub/child");
        assert_eq!(
            node.meta.get("target").and_then(|v| v.as_str()),
            Some("./sub/child")
        );
        let mermaid = graph.to_mermaid();
        assert!(
            mermaid.contains("[[\"harness.run ./sub/child\"]]"),
            "{mermaid}"
        );
    }

    #[test]
    fn agent_run_carries_prompt_and_static_allow() {
        let graph = graph_of(
            r#"function harness.main(inputs)
  local report = agent.run("investigate", {
    inputs = { task = inputs.task },
    allow = { "fs.read", "shell.run" },
    max_steps = 4,
  })
  return report.artifact
end
"#,
        );
        let node = graph
            .nodes
            .iter()
            .find(|node| node.kind == NodeKind::Agent)
            .expect("agent node");
        assert_eq!(node.label, "agent.run investigate");
        assert_eq!(
            node.meta.get("prompt_id").and_then(|v| v.as_str()),
            Some("investigate")
        );
        assert_eq!(
            node.meta.get("allow").cloned(),
            Some(json!(["fs.read", "shell.run"]))
        );
        let mermaid = graph.to_mermaid();
        assert!(
            mermaid.contains("{{\"agent.run investigate\"}}"),
            "{mermaid}"
        );

        let dynamic = graph_of(
            r#"function harness.main(inputs)
  return agent.run(inputs.prompt, { allow = inputs.allow })
end
"#,
        );
        let dynamic_node = dynamic
            .nodes
            .iter()
            .find(|node| node.kind == NodeKind::Agent)
            .expect("agent node");
        assert!(dynamic_node.meta.get("prompt_id").is_none());
        assert!(dynamic_node.meta.get("allow").is_none());
        assert_eq!(dynamic_node.label, "agent.run");
    }

    #[test]
    fn input_requests_are_capabilities_without_values_or_defaults() {
        let graph = graph_of(
            r#"function harness.main(inputs)
  local reply = input.ask { prompt = "Your name?", secret = true, default = "hidden" }
  input.ask({ prompt = inputs.question })
end"#,
        );
        let first = &graph.nodes[1];
        assert_eq!(first.kind, NodeKind::Capability);
        assert_eq!(first.label, "input.ask Your name?");
        assert_eq!(first.meta["capability"], "input");
        assert_eq!(first.meta["action"], "input.ask");
        assert_eq!(first.meta["prompt"], "Your name?");
        assert!(!first.meta.contains_key("default"));
        assert_eq!(graph.nodes[2].label, "input.ask");
        assert!(!graph.nodes[2].meta.contains_key("prompt"));
        assert_eq!(graph.filtered(GraphView::Steps).nodes.len(), 4);
    }

    #[test]
    fn mcp_calls_are_capability_nodes() {
        let graph = graph_of(
            r#"function harness.main()
  local tools = mcp.list("github")
  local hits = mcp.search("pull")
  return mcp.call("github", "get_pull_request", { id = 1 })
end
"#,
        );
        let labels: Vec<_> = graph.nodes.iter().map(|node| node.label.as_str()).collect();
        assert!(labels.contains(&"mcp.list github"), "{labels:?}");
        assert!(labels.contains(&"mcp.search pull"), "{labels:?}");
        assert!(
            labels.contains(&"mcp.call github.get_pull_request"),
            "{labels:?}"
        );
        let call = graph
            .nodes
            .iter()
            .find(|node| node.label == "mcp.call github.get_pull_request")
            .unwrap();
        assert_eq!(
            call.meta.get("server").and_then(|v| v.as_str()),
            Some("github")
        );
        assert_eq!(
            call.meta.get("tool").and_then(|v| v.as_str()),
            Some("get_pull_request")
        );
        assert!(
            graph
                .to_mermaid()
                .contains("mcp.call github.get_pull_request")
        );
    }

    #[test]
    fn lua55_global_and_named_vararg_still_parse() {
        let graph = graph_of(
            r#"global limit = 3
global function hint()
  return 1
end
function harness.main(...args)
  if args.n > limit then
    return { big = true }
  end
  return { n = args.n }
end
"#,
        );
        assert!(graph.nodes.iter().any(|node| node.kind == NodeKind::Return));
        assert!(graph.nodes.iter().any(|node| node.kind == NodeKind::Branch));
        assert_eq!(graph.nodes[0].label, "harness.main");
    }
}
