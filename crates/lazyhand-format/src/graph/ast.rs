use std::collections::HashMap;

use tree_sitter::{Node, Parser, Tree};

use crate::error::{FormatError, SourceLocation};

pub(super) fn step_docs<'a>(src: &'a str, root: Node<'_>) -> HashMap<usize, Vec<&'a str>> {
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

pub(super) fn statement_node(mut node: Node<'_>) -> Node<'_> {
    while let Some(parent) = node.parent() {
        if matches!(parent.kind(), "block" | "chunk") {
            break;
        }
        node = parent;
    }
    node
}

pub(super) fn starts_line(node: Node<'_>, src: &str) -> bool {
    let start = node.start_byte();
    let line_start = src[..start].rfind('\n').map_or(0, |idx| idx + 1);
    src[line_start..start]
        .bytes()
        .all(|b| b == b' ' || b == b'\t')
}

pub(super) fn is_local_decl(node: Node<'_>) -> bool {
    node.child(0)
        .is_some_and(|child| !child.is_named() && child.kind() == "local")
}

pub(super) fn param_names(params: Option<Node<'_>>, src: &str) -> (Vec<String>, Vec<String>) {
    let Some(params) = params else {
        return (Vec::new(), Vec::new());
    };
    let mut positional = Vec::new();
    let mut all = Vec::new();
    let mut saw_vararg = false;
    for child in named_children(params) {
        if child.kind() == "vararg_expression" {
            saw_vararg = true;
            continue;
        }
        if child.kind() == "identifier" {
            let name = text(child, src).to_string();
            if !saw_vararg {
                positional.push(name.clone());
            }
            all.push(name);
        }
    }
    (positional, all)
}

pub(super) fn graph_err(file: &str, line: usize, message: impl Into<String>) -> FormatError {
    FormatError::Validation {
        location: SourceLocation::with_pos(file, line, 1),
        message: message.into(),
    }
}

pub(super) fn parse_tree(src: &str, file: &str) -> Result<Tree, FormatError> {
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

pub(super) fn first_error(node: Node<'_>) -> Option<Node<'_>> {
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

pub(super) struct MainFn<'a> {
    pub(super) span: Node<'a>,
    pub(super) params: Option<Node<'a>>,
    pub(super) body: Option<Node<'a>>,
    pub(super) stmt_index: usize,
}

pub(super) fn find_main<'a>(root: Node<'a>, src: &str) -> Option<MainFn<'a>> {
    let mut found = None;
    let mut cursor = root.walk();
    for (stmt_index, child) in root.named_children(&mut cursor).enumerate() {
        if let Some(mut main) = as_main(child, src) {
            main.stmt_index = stmt_index;
            found = Some(main);
        }
    }
    found
}

pub(super) fn as_main<'a>(node: Node<'a>, src: &str) -> Option<MainFn<'a>> {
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

pub(super) fn main_from_node<'a>(node: Node<'a>, src: &str) -> Option<MainFn<'a>> {
    match node.kind() {
        "function_declaration" => {
            let name = node.child_by_field_name("name")?;
            if !is_workflow_main(name, src) {
                return None;
            }
            Some(MainFn {
                span: node,
                params: node.child_by_field_name("parameters"),
                body: node.child_by_field_name("body"),
                stmt_index: 0,
            })
        }
        "assignment_statement" => {
            let is_main = named_of_kind(node, "variable_list")
                .and_then(|list| first_named(list))
                .is_some_and(|var| is_workflow_main(var, src));
            if !is_main {
                return None;
            }
            let expr = named_of_kind(node, "expression_list").and_then(|list| first_named(list))?;
            if expr.kind() != "function_definition" {
                return None;
            }
            Some(MainFn {
                span: expr,
                params: expr.child_by_field_name("parameters"),
                body: expr.child_by_field_name("body"),
                stmt_index: 0,
            })
        }
        _ => None,
    }
}

pub(super) fn is_workflow_main(node: Node<'_>, src: &str) -> bool {
    if node.kind() != "dot_index_expression" {
        return false;
    }
    let Some(table) = node.child_by_field_name("table") else {
        return false;
    };
    let Some(field) = node.child_by_field_name("field") else {
        return false;
    };
    table.kind() == "identifier" && text(table, src) == "workflow" && text(field, src) == "main"
}

pub(super) fn named_children<'a>(node: Node<'a>) -> Vec<Node<'a>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).collect()
}

pub(super) fn field_nodes<'a>(node: Node<'a>, field: &str) -> Vec<Node<'a>> {
    let mut cursor = node.walk();
    node.children_by_field_name(field, &mut cursor).collect()
}

pub(super) fn named_of_kind<'a>(node: Node<'a>, kind: &str) -> Option<Node<'a>> {
    named_children(node)
        .into_iter()
        .find(|child| child.kind() == kind)
}

pub(super) fn first_named(node: Node<'_>) -> Option<Node<'_>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).next()
}

pub(super) fn line_span(node: Node<'_>) -> (usize, usize) {
    let start = node.start_position().row + 1;
    let end_pos = node.end_position();
    let mut end = end_pos.row + 1;
    if end_pos.column == 0 && end > start {
        end -= 1;
    }
    (start, end.max(start))
}

pub(super) fn text<'a>(node: Node<'_>, src: &'a str) -> &'a str {
    src.get(node.start_byte()..node.end_byte()).unwrap_or("")
}

pub(super) fn compact(src: &str) -> String {
    src.split_whitespace().collect::<Vec<_>>().join(" ")
}
