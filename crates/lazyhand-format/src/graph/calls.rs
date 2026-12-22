use serde_json::{Map, Value, json};
use tree_sitter::Node;

use super::ast::{first_named, named_children, text};
use super::model::{NodeKind, humanize};

pub(super) struct CallInfo {
    pub(super) kind: NodeKind,
    pub(super) label: String,
    pub(super) meta: Map<String, Value>,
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

pub(super) fn describe_call(call: Node<'_>, src: &str) -> Option<CallInfo> {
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
        ("workflow", Some("run")) => {
            let target = first_string_arg(call, src);
            if let Some(target) = &target {
                insert_str(&mut meta, "target", target);
            }
            (NodeKind::Subworkflow, with_detail("workflow.run", target))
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

pub(super) fn call_parts(call: Node<'_>, src: &str) -> Option<(String, Option<String>)> {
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

pub(super) fn collect_calls<'a>(node: Node<'a>, src: &str) -> Vec<Node<'a>> {
    let mut out = Vec::new();
    walk_calls(node, src, &mut out);
    out
}

pub(super) fn walk_calls<'a>(node: Node<'a>, src: &str, out: &mut Vec<Node<'a>>) {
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

pub(super) fn for_calls<'a>(clause: Node<'a>, src: &str) -> Vec<Node<'a>> {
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

pub(super) fn callback_body(call: Node<'_>) -> Option<Node<'_>> {
    let args = call.child_by_field_name("arguments")?;
    named_children(args).into_iter().find_map(|child| {
        if child.kind() == "function_definition" {
            child.child_by_field_name("body")
        } else {
            None
        }
    })
}

pub(super) fn arg_table(call: Node<'_>) -> Option<Node<'_>> {
    let args = call.child_by_field_name("arguments")?;
    named_children(args)
        .into_iter()
        .find(|child| child.kind() == "table_constructor")
}

pub(super) fn static_allow(call: Node<'_>, src: &str) -> Option<Vec<String>> {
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

pub(super) fn named_field_value<'a>(table: Node<'a>, key: &str, src: &str) -> Option<Node<'a>> {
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

pub(super) fn positional_string(call: Node<'_>, src: &str, index: usize) -> Option<String> {
    let args = call.child_by_field_name("arguments")?;
    let node = named_children(args).into_iter().nth(index)?;
    lua_string(node, src)
}

pub(super) fn first_string_arg(call: Node<'_>, src: &str) -> Option<String> {
    let args = call.child_by_field_name("arguments")?;
    let first = first_named(args)?;
    lua_string(first, src)
}

pub(super) fn table_string_field(table: Node<'_>, key: &str, src: &str) -> Option<String> {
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
