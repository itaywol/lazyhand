use std::collections::HashMap;

use serde_json::{Map, Value, json};
use tree_sitter::Node;

use super::ast::{named_children, text};
use super::model::{GraphNode, NodeKind};

pub(super) struct CallInfo {
    pub(super) kind: NodeKind,
    pub(super) label: String,
    pub(super) meta: Map<String, Value>,
}

pub(super) struct CallTarget<'a> {
    pub(super) root: String,
    pub(super) method: Option<String>,
    pub(super) args: Vec<Node<'a>>,
}

pub(super) enum StepCallback<'a> {
    Inline {
        params: Option<Node<'a>>,
        body: Option<Node<'a>>,
    },
    Helper(String),
}

impl CallInfo {
    pub(super) fn annotate_step(&mut self, docs: &[&str]) {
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

pub(super) fn call_target<'a>(
    call: Node<'a>,
    src: &str,
    allow_pcall: bool,
) -> Option<CallTarget<'a>> {
    let name = call.child_by_field_name("name")?;
    let (root, method) = target_parts(name, src)?;
    let raw_args = call
        .child_by_field_name("arguments")
        .map(named_children)
        .unwrap_or_default();
    if allow_pcall && root == "pcall" && method.is_none() {
        let first = *raw_args.first()?;
        let (inner_root, inner_method) = target_parts(first, src)?;
        return Some(CallTarget {
            root: inner_root,
            method: inner_method,
            args: raw_args[1..].to_vec(),
        });
    }
    Some(CallTarget {
        root,
        method,
        args: raw_args,
    })
}

pub(super) fn describe_target(
    target: &CallTarget<'_>,
    src: &str,
    strings: &HashMap<String, String>,
) -> Option<CallInfo> {
    let args = target.args.as_slice();
    let mut meta = Map::new();
    let (kind, label) = match (target.root.as_str(), target.method.as_deref()) {
        ("shell", Some("run")) => {
            let program = arg_table(args)
                .and_then(|table| table_string_field(table, "program", src, strings));
            insert_str(&mut meta, "capability", "shell");
            insert_str(&mut meta, "action", "shell.run");
            if let Some(program) = &program {
                insert_str(&mut meta, "program", program);
            }
            (NodeKind::Capability, with_detail("shell.run", program))
        }
        ("fs", Some(method @ ("read" | "write" | "list" | "exists"))) => {
            let path = first_string_arg(args, src, strings);
            let action = format!("fs.{method}");
            insert_str(&mut meta, "capability", "fs");
            insert_str(&mut meta, "action", &action);
            if let Some(path) = &path {
                insert_str(&mut meta, "path", path);
            }
            (NodeKind::Capability, with_detail(&action, path))
        }
        ("drafts", Some(method @ ("write" | "check" | "test"))) => {
            let name = positional_string(args, src, 0, strings);
            let path = (method == "write")
                .then(|| positional_string(args, src, 1, strings))
                .flatten();
            let action = format!("drafts.{method}");
            insert_str(&mut meta, "capability", "drafts");
            insert_str(&mut meta, "action", &action);
            if let Some(name) = &name {
                insert_str(&mut meta, "name", name);
            }
            if let Some(path) = &path {
                insert_str(&mut meta, "path", path);
            }
            let detail = match (method, &name, &path) {
                ("write", Some(name), Some(path)) => Some(format!("{name}/{path}")),
                (_, Some(name), _) => Some(name.clone()),
                _ => None,
            };
            (NodeKind::Capability, with_detail(&action, detail))
        }
        ("mcp", Some(method @ ("call" | "list" | "search"))) => {
            let server = (method != "search")
                .then(|| positional_string(args, src, 0, strings))
                .flatten();
            let tool = (method == "call")
                .then(|| positional_string(args, src, 1, strings))
                .flatten();
            let query = (method == "search")
                .then(|| positional_string(args, src, 0, strings))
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
            let table = arg_table(args);
            let method = table.and_then(|table| table_string_field(table, "method", src, strings));
            let url = table.and_then(|table| table_string_field(table, "url", src, strings));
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
            let prompt =
                arg_table(args).and_then(|table| table_string_field(table, "prompt", src, strings));
            if let Some(prompt) = &prompt {
                insert_str(&mut meta, "prompt", prompt);
            }
            (NodeKind::Capability, with_detail("input.ask", prompt))
        }
        ("input", Some("plan")) => {
            insert_str(&mut meta, "capability", "input");
            insert_str(&mut meta, "action", "input.plan");
            let title =
                arg_table(args).and_then(|table| table_string_field(table, "title", src, strings));
            if let Some(title) = &title {
                insert_str(&mut meta, "title", title);
            }
            (NodeKind::Capability, with_detail("input.plan", title))
        }
        ("judge", None) => {
            let prompt =
                arg_table(args).and_then(|table| table_string_field(table, "prompt", src, strings));
            if let Some(prompt) = &prompt {
                insert_str(&mut meta, "prompt", prompt);
            }
            (NodeKind::Judge, with_detail("judge", prompt))
        }
        ("workflow", Some("run")) => {
            let target = first_string_arg(args, src, strings);
            if let Some(target) = &target {
                insert_str(&mut meta, "target", target);
            }
            (NodeKind::Subworkflow, with_detail("workflow.run", target))
        }
        ("agent", Some("run")) => {
            let prompt_id = first_string_arg(args, src, strings);
            if let Some(prompt_id) = &prompt_id {
                insert_str(&mut meta, "prompt_id", prompt_id);
            }
            if let Some(allow) = static_allow(args, src) {
                meta.insert("allow".into(), json!(allow));
            }
            (NodeKind::Agent, with_detail("agent.run", prompt_id))
        }
        ("permissions", Some("propose")) => {
            let action =
                arg_table(args).and_then(|table| table_string_field(table, "action", src, strings));
            if let Some(action) = &action {
                insert_str(&mut meta, "action", action);
            }
            (
                NodeKind::Permission,
                with_detail("permissions.propose", action),
            )
        }
        ("permissions", Some("request")) => {
            let action =
                arg_table(args).and_then(|table| table_string_field(table, "action", src, strings));
            if let Some(action) = &action {
                insert_str(&mut meta, "action", action);
            }
            (
                NodeKind::Permission,
                with_detail("permissions.request", action),
            )
        }
        ("step", None) => {
            let name = first_string_arg(args, src, strings);
            if let Some(name) = &name {
                insert_str(&mut meta, "name", name);
                insert_str(&mut meta, "id", name);
            }
            (
                NodeKind::Step,
                name.as_deref()
                    .map(GraphNode::step_label)
                    .unwrap_or_else(|| "step".into()),
            )
        }
        ("check", Some("record")) => {
            let name = first_string_arg(args, src, strings);
            if let Some(name) = &name {
                insert_str(&mut meta, "check", name);
            }
            (NodeKind::Check, with_detail("check.record", name))
        }
        _ => return None,
    };
    Some(CallInfo { kind, label, meta })
}

pub(super) fn is_workflow_target(target: &CallTarget<'_>) -> bool {
    matches!(
        (target.root.as_str(), target.method.as_deref()),
        ("shell", Some("run"))
            | ("fs", Some("read" | "write" | "list" | "exists"))
            | ("drafts", Some("write" | "check" | "test"))
            | ("mcp", Some("call" | "list" | "search"))
            | ("http", Some("request"))
            | ("input", Some("ask" | "plan"))
            | ("judge", None)
            | ("workflow", Some("run"))
            | ("agent", Some("run"))
            | ("permissions", Some("propose" | "request"))
            | ("step", None)
            | ("check", Some("record"))
    )
}

pub(super) fn insert_str(meta: &mut Map<String, Value>, key: &str, value: &str) {
    meta.insert(key.to_string(), json!(value));
}

pub(super) fn with_detail(base: &str, detail: Option<String>) -> String {
    match detail {
        Some(detail) if !detail.is_empty() && detail.chars().count() <= 60 => {
            format!("{base} {detail}")
        }
        _ => base.to_string(),
    }
}

pub(super) fn target_parts(node: Node<'_>, src: &str) -> Option<(String, Option<String>)> {
    match node.kind() {
        "identifier" => Some((text(node, src).to_string(), None)),
        "dot_index_expression" => {
            let table = node.child_by_field_name("table")?;
            let field = node.child_by_field_name("field")?;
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

pub(super) fn collect_calls<'a>(node: Node<'a>) -> Vec<Node<'a>> {
    let mut out = Vec::new();
    walk_calls(node, &mut out);
    out
}

pub(super) fn walk_calls<'a>(node: Node<'a>, out: &mut Vec<Node<'a>>) {
    if node.kind() == "function_definition" || node.kind() == "function_declaration" {
        return;
    }
    if node.kind() == "function_call" {
        for child in named_children(node) {
            walk_calls(child, out);
        }
        out.push(node);
        return;
    }
    for child in named_children(node) {
        walk_calls(child, out);
    }
}

pub(super) fn for_calls<'a>(clause: Node<'a>) -> Vec<Node<'a>> {
    let mut out = Vec::new();
    match clause.kind() {
        "for_numeric_clause" => {
            for field in ["start", "end", "step"] {
                if let Some(expr) = clause.child_by_field_name(field) {
                    walk_calls(expr, &mut out);
                }
            }
        }
        "for_generic_clause" => {
            for child in named_children(clause) {
                if child.kind() == "expression_list" {
                    walk_calls(child, &mut out);
                }
            }
        }
        _ => {}
    }
    out
}

pub(super) fn step_callback<'a>(args: &[Node<'a>], src: &str) -> Option<StepCallback<'a>> {
    if let Some(func) = args
        .iter()
        .copied()
        .find(|child| child.kind() == "function_definition")
    {
        return Some(StepCallback::Inline {
            params: func.child_by_field_name("parameters"),
            body: func.child_by_field_name("body"),
        });
    }
    if args.len() >= 2
        && let Some(&last) = args.last()
        && last.kind() == "identifier"
    {
        return Some(StepCallback::Helper(text(last, src).to_string()));
    }
    None
}

fn arg_table<'a>(args: &[Node<'a>]) -> Option<Node<'a>> {
    args.iter()
        .copied()
        .find(|child| child.kind() == "table_constructor")
}

fn static_allow(args: &[Node<'_>], src: &str) -> Option<Vec<String>> {
    let table = arg_table(args)?;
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

fn positional_string(
    args: &[Node<'_>],
    src: &str,
    index: usize,
    strings: &HashMap<String, String>,
) -> Option<String> {
    let node = *args.get(index)?;
    lua_string_in(node, src, strings)
}

fn first_string_arg(
    args: &[Node<'_>],
    src: &str,
    strings: &HashMap<String, String>,
) -> Option<String> {
    positional_string(args, src, 0, strings)
}

fn table_string_field(
    table: Node<'_>,
    key: &str,
    src: &str,
    strings: &HashMap<String, String>,
) -> Option<String> {
    let value = named_field_value(table, key, src)?;
    lua_string_in(value, src, strings)
}

fn lua_string_in(node: Node<'_>, src: &str, strings: &HashMap<String, String>) -> Option<String> {
    if node.kind() == "identifier" {
        return strings.get(text(node, src)).cloned();
    }
    lua_string(node, src)
}

pub(super) fn lua_string(node: Node<'_>, src: &str) -> Option<String> {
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
