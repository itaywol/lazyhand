use std::collections::{HashMap, HashSet};

use tree_sitter::Node;

use super::super::ast::{
    field_nodes, first_named, is_local_decl, named_children, named_of_kind, param_names, text,
};
use super::super::calls::{lua_string, target_parts};

#[derive(Debug, Clone)]
pub(super) enum ValueBinding {
    PolicyTable,
    AuthoringFlag(bool),
    StringLit(String),
}

#[derive(Debug, Clone, Default)]
pub(super) struct ScopeEnv {
    shadowed: HashSet<String>,
    bindings: HashMap<String, ValueBinding>,
}

impl ScopeEnv {
    pub(super) fn new_with_params(
        all_params: &[String],
        positional_bindings: Vec<(String, ValueBinding)>,
    ) -> Self {
        let mut scope = Self::default();
        for name in all_params {
            scope.shadowed.insert(name.clone());
        }
        for (name, binding) in positional_bindings {
            scope.bindings.insert(name, binding);
        }
        scope
    }

    pub(super) fn is_shadowed(&self, name: &str) -> bool {
        self.shadowed.contains(name)
    }

    pub(super) fn shadow(&mut self, name: &str) {
        self.shadowed.insert(name.to_string());
        self.bindings.remove(name);
    }

    pub(super) fn bind_local(&mut self, name: &str, binding: Option<ValueBinding>) {
        self.shadowed.insert(name.to_string());
        self.assign(name, binding);
    }

    pub(super) fn assign(&mut self, name: &str, binding: Option<ValueBinding>) {
        if let Some(binding) = binding {
            self.bindings.insert(name.to_string(), binding);
        } else {
            self.bindings.remove(name);
        }
    }

    pub(super) fn clear_binding(&mut self, name: &str) {
        self.bindings.remove(name);
    }

    pub(super) fn binding(&self, name: &str) -> Option<&ValueBinding> {
        self.bindings.get(name)
    }

    pub(super) fn string_bindings(&self) -> HashMap<String, String> {
        self.bindings
            .iter()
            .filter_map(|(name, binding)| match binding {
                ValueBinding::StringLit(value) => Some((name.clone(), value.clone())),
                _ => None,
            })
            .collect()
    }

    pub(super) fn invalidate_vars(&mut self, vars: &HashSet<String>) {
        for var in vars {
            self.bindings.remove(var);
        }
    }
}

impl ScopeEnv {
    pub(super) fn apply_statement(&mut self, stmt: Node<'_>, src: &str) {
        let local = stmt.kind() == "variable_declaration" && is_local_decl(stmt);
        let assignment = if local {
            named_of_kind(stmt, "assignment_statement").unwrap_or(stmt)
        } else if stmt.kind() == "assignment_statement" {
            stmt
        } else {
            return;
        };
        let Some(list) = named_of_kind(assignment, "variable_list") else {
            return;
        };
        let targets = field_nodes(list, "name");
        let values = named_of_kind(assignment, "expression_list")
            .map(|list| field_nodes(list, "value"))
            .unwrap_or_default();
        let bindings: Vec<_> = values
            .iter()
            .take(targets.len())
            .map(|expr| eval_value_binding(*expr, src, self))
            .collect();
        for (target, binding) in targets
            .into_iter()
            .zip(bindings.into_iter().chain(std::iter::repeat(None)))
        {
            match target.kind() {
                "identifier" if local => self.bind_local(text(target, src), binding),
                "identifier" => self.assign(text(target, src), binding),
                "dot_index_expression" | "bracket_index_expression" => {
                    if let Some(table) = target.child_by_field_name("table")
                        && table.kind() == "identifier"
                    {
                        self.clear_binding(text(table, src));
                    }
                }
                _ => {}
            }
        }
    }
}

pub(super) fn for_loop_vars(clause: Node<'_>, src: &str) -> Vec<String> {
    match clause.kind() {
        "for_numeric_clause" => clause
            .child_by_field_name("name")
            .filter(|node| node.kind() == "identifier")
            .map(|node| vec![text(node, src).to_string()])
            .unwrap_or_default(),
        "for_generic_clause" => named_of_kind(clause, "variable_list")
            .map(|list| {
                field_nodes(list, "name")
                    .into_iter()
                    .filter(|node| node.kind() == "identifier")
                    .map(|node| text(node, src).to_string())
                    .collect()
            })
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

pub(super) fn authoring_guard(expr: Node<'_>, src: &str, scope: &ScopeEnv) -> Option<bool> {
    let expr = strip_parens(expr);
    match expr.kind() {
        "unary_expression" => {
            let op = expr.child_by_field_name("operator")?;
            if text(op, src) != "not" {
                return None;
            }
            let operand = expr.child_by_field_name("operand")?;
            authoring_guard(operand, src, scope).map(|val| !val)
        }
        "binary_expression" => {
            let op = text(expr.child_by_field_name("operator")?, src);
            let left = expr.child_by_field_name("left")?;
            let right = expr.child_by_field_name("right")?;
            match op {
                "==" | "~=" => {
                    let invert = op == "~=";
                    if let Some(lit) = bool_literal(right) {
                        authoring_guard(left, src, scope).map(|val| (val == lit) ^ invert)
                    } else if let Some(lit) = bool_literal(left) {
                        authoring_guard(right, src, scope).map(|val| (val == lit) ^ invert)
                    } else {
                        None
                    }
                }
                "and" => {
                    if is_policy_expr(left, src, scope) {
                        authoring_guard(right, src, scope)
                    } else {
                        None
                    }
                }
                _ => None,
            }
        }
        "dot_index_expression" => {
            let table = expr.child_by_field_name("table")?;
            let field = expr.child_by_field_name("field")?;
            (text(field, src) == "authoring" && is_policy_expr(table, src, scope)).then_some(true)
        }
        "bracket_index_expression" => {
            let table = expr.child_by_field_name("table")?;
            let field = expr.child_by_field_name("field")?;
            (lua_string(field, src).as_deref() == Some("authoring")
                && is_policy_expr(table, src, scope))
            .then_some(true)
        }
        "identifier" => match scope.binding(text(expr, src)) {
            Some(ValueBinding::AuthoringFlag(val)) => Some(*val),
            _ => None,
        },
        _ => None,
    }
}

fn eval_value_binding(expr: Node<'_>, src: &str, scope: &ScopeEnv) -> Option<ValueBinding> {
    let expr = strip_parens(expr);
    if is_policy_expr(expr, src, scope) {
        return Some(ValueBinding::PolicyTable);
    }
    authoring_guard(expr, src, scope).map(ValueBinding::AuthoringFlag)
}

pub(super) fn eval_arg_binding(
    expr: Node<'_>,
    src: &str,
    scope: &ScopeEnv,
) -> Option<ValueBinding> {
    let expr = strip_parens(expr);
    if let Some(binding) = eval_value_binding(expr, src, scope) {
        return Some(binding);
    }
    if let Some(lit) = lua_string(expr, src) {
        return Some(ValueBinding::StringLit(lit));
    }
    if expr.kind() == "identifier"
        && let Some(ValueBinding::StringLit(lit)) = scope.binding(text(expr, src))
    {
        return Some(ValueBinding::StringLit(lit.clone()));
    }
    None
}

fn is_policy_expr(expr: Node<'_>, src: &str, scope: &ScopeEnv) -> bool {
    let expr = strip_parens(expr);
    match expr.kind() {
        "identifier" => matches!(
            scope.binding(text(expr, src)),
            Some(ValueBinding::PolicyTable)
        ),
        "function_call" => is_introspect_policy_call(expr, src, scope),
        _ => false,
    }
}

fn is_introspect_policy_call(call: Node<'_>, src: &str, scope: &ScopeEnv) -> bool {
    if scope.is_shadowed("introspect") {
        return false;
    }
    let Some(name) = call.child_by_field_name("name") else {
        return false;
    };
    let Some((root, method)) = target_parts(name, src) else {
        return false;
    };
    if root != "introspect" || method.as_deref() != Some("policy") {
        return false;
    }
    call.child_by_field_name("arguments")
        .is_none_or(|args| named_children(args).is_empty())
}

fn strip_parens(mut expr: Node<'_>) -> Node<'_> {
    while expr.kind() == "parenthesized_expression" {
        let Some(inner) = first_named(expr) else {
            break;
        };
        expr = inner;
    }
    expr
}

fn bool_literal(node: Node<'_>) -> Option<bool> {
    match strip_parens(node).kind() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

pub(super) fn mutated_outer_vars(node: Node<'_>, src: &str, scope: &ScopeEnv) -> HashSet<String> {
    let mut out = HashSet::new();
    collect_mutated_outer(node, src, scope, &HashSet::new(), &mut out);
    out
}

fn collect_mutated_outer(
    node: Node<'_>,
    src: &str,
    scope: &ScopeEnv,
    inner_shadowed: &HashSet<String>,
    out: &mut HashSet<String>,
) {
    match node.kind() {
        "block" => {
            let mut shadowed = inner_shadowed.clone();
            for stmt in named_children(node) {
                collect_mutated_outer_stmt(stmt, src, scope, &mut shadowed, out);
            }
        }
        "function_declaration" | "function_definition" => {
            if let Some(body) = node.child_by_field_name("body") {
                let mut shadowed = inner_shadowed.clone();
                let (_, all) = param_names(node.child_by_field_name("parameters"), src);
                shadowed.extend(all);
                collect_mutated_outer(body, src, scope, &shadowed, out);
            }
        }
        "for_statement" => {
            if let Some(clause) = node.child_by_field_name("clause") {
                collect_mutated_outer(clause, src, scope, inner_shadowed, out);
                if let Some(body) = node.child_by_field_name("body") {
                    let mut shadowed = inner_shadowed.clone();
                    shadowed.extend(for_loop_vars(clause, src));
                    collect_mutated_outer(body, src, scope, &shadowed, out);
                }
            }
        }
        "repeat_statement" => {
            let mut shadowed = inner_shadowed.clone();
            if let Some(body) = node.child_by_field_name("body") {
                for stmt in named_children(body) {
                    collect_mutated_outer_stmt(stmt, src, scope, &mut shadowed, out);
                }
            }
            if let Some(cond) = node.child_by_field_name("condition") {
                collect_mutated_outer(cond, src, scope, &shadowed, out);
            }
        }
        "assignment_statement" => {
            if let Some(var_list) = named_of_kind(node, "variable_list") {
                for var in field_nodes(var_list, "name") {
                    record_assigned_target(var, src, scope, inner_shadowed, out);
                }
            }
            if let Some(expr_list) = named_of_kind(node, "expression_list") {
                collect_mutated_outer(expr_list, src, scope, inner_shadowed, out);
            }
        }
        _ => {
            for child in named_children(node) {
                collect_mutated_outer(child, src, scope, inner_shadowed, out);
            }
        }
    }
}

fn collect_mutated_outer_stmt(
    stmt: Node<'_>,
    src: &str,
    scope: &ScopeEnv,
    shadowed: &mut HashSet<String>,
    out: &mut HashSet<String>,
) {
    match stmt.kind() {
        "variable_declaration" if is_local_decl(stmt) => {
            if let Some(assign) = named_of_kind(stmt, "assignment_statement") {
                if let Some(expr_list) = named_of_kind(assign, "expression_list") {
                    collect_mutated_outer(expr_list, src, scope, shadowed, out);
                }
                if let Some(var_list) = named_of_kind(assign, "variable_list") {
                    for var in field_nodes(var_list, "name") {
                        if var.kind() == "identifier" {
                            shadowed.insert(text(var, src).to_string());
                        }
                    }
                }
            } else if let Some(var_list) = named_of_kind(stmt, "variable_list") {
                for var in field_nodes(var_list, "name") {
                    if var.kind() == "identifier" {
                        shadowed.insert(text(var, src).to_string());
                    }
                }
            }
        }
        "function_declaration" if is_local_decl(stmt) => {
            if let Some(name_node) = stmt.child_by_field_name("name")
                && name_node.kind() == "identifier"
            {
                shadowed.insert(text(name_node, src).to_string());
            }
            collect_mutated_outer(stmt, src, scope, shadowed, out);
        }
        _ => collect_mutated_outer(stmt, src, scope, shadowed, out),
    }
}

fn record_assigned_target(
    var: Node<'_>,
    src: &str,
    scope: &ScopeEnv,
    inner_shadowed: &HashSet<String>,
    out: &mut HashSet<String>,
) {
    match var.kind() {
        "identifier" => {
            let name = text(var, src);
            if !inner_shadowed.contains(name) && scope.binding(name).is_some() {
                out.insert(name.to_string());
            }
        }
        "dot_index_expression" | "bracket_index_expression" => {
            if let Some(table) = var.child_by_field_name("table")
                && table.kind() == "identifier"
            {
                let name = text(table, src);
                if !inner_shadowed.contains(name)
                    && matches!(scope.binding(name), Some(ValueBinding::PolicyTable))
                {
                    out.insert(name.to_string());
                }
            }
        }
        _ => {}
    }
}
