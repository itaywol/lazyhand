use std::collections::{HashMap, HashSet};

use tree_sitter::Node;

use super::super::ast::{
    field_nodes, is_local_decl, named_children, named_of_kind, param_names, text,
};
use super::super::calls::{call_target, is_workflow_target};

use super::scope::{ScopeEnv, eval_arg_binding, for_loop_vars};

#[derive(Default)]
struct TopBindings {
    history: HashMap<String, Vec<(usize, Option<usize>)>>,
}

impl TopBindings {
    fn record(&mut self, name: String, stmt_index: usize, helper_id: Option<usize>) {
        let entries = self.history.entry(name).or_default();
        if let Some(last) = entries.last_mut()
            && last.0 == stmt_index
        {
            last.1 = helper_id;
        } else {
            entries.push((stmt_index, helper_id));
        }
    }

    fn lookup(&self, name: &str, cutoff: usize) -> Option<usize> {
        let entries = self.history.get(name)?;
        let pos = entries.partition_point(|&(idx, _)| idx < cutoff);
        entries.get(pos.checked_sub(1)?)?.1
    }
}

pub(super) struct HelperDef<'a> {
    pub(super) positional_params: Vec<String>,
    pub(super) all_params: Vec<String>,
    pub(super) body: Option<Node<'a>>,
    scope_cutoff: usize,
    mutated: bool,
    relevant: bool,
}

pub(super) struct HelperIndex<'a> {
    helpers: Vec<HelperDef<'a>>,
    bindings: TopBindings,
    main_cutoff: usize,
}

impl<'a> HelperIndex<'a> {
    pub(super) fn collect(root: Node<'a>, main_stmt_index: usize, src: &'a str) -> Self {
        let mut helpers: Vec<HelperDef<'a>> = Vec::new();
        let mut bindings = TopBindings::default();
        let mut non_helper_stmts: Vec<(Node<'a>, usize)> = Vec::new();

        for (idx, stmt) in named_children(root).into_iter().enumerate() {
            match stmt.kind() {
                "function_declaration" if is_local_decl(stmt) => {
                    if let Some(name_node) = stmt.child_by_field_name("name")
                        && name_node.kind() == "identifier"
                    {
                        let fn_name = text(name_node, src).to_string();
                        let (positional_params, all_params) =
                            param_names(stmt.child_by_field_name("parameters"), src);
                        let id = helpers.len();
                        helpers.push(HelperDef {
                            positional_params,
                            all_params,
                            body: stmt.child_by_field_name("body"),
                            scope_cutoff: idx + 1,
                            mutated: false,
                            relevant: false,
                        });
                        bindings.record(fn_name, idx, Some(id));
                        continue;
                    }
                    non_helper_stmts.push((stmt, idx));
                }
                "variable_declaration" if is_local_decl(stmt) => {
                    if let Some(assign) = named_of_kind(stmt, "assignment_statement") {
                        let vars = named_of_kind(assign, "variable_list")
                            .map(|list| field_nodes(list, "name"))
                            .unwrap_or_default();
                        let exprs = named_of_kind(assign, "expression_list")
                            .map(|list| field_nodes(list, "value"))
                            .unwrap_or_default();
                        for (i, var) in vars.into_iter().enumerate() {
                            if var.kind() != "identifier" {
                                continue;
                            }
                            let var_name = text(var, src).to_string();
                            if let Some(&expr) = exprs.get(i)
                                && expr.kind() == "function_definition"
                            {
                                let (positional_params, all_params) =
                                    param_names(expr.child_by_field_name("parameters"), src);
                                let id = helpers.len();
                                helpers.push(HelperDef {
                                    positional_params,
                                    all_params,
                                    body: expr.child_by_field_name("body"),
                                    scope_cutoff: idx,
                                    mutated: false,
                                    relevant: false,
                                });
                                bindings.record(var_name, idx, Some(id));
                            } else {
                                bindings.record(var_name, idx, None);
                                if let Some(&expr) = exprs.get(i) {
                                    non_helper_stmts.push((expr, idx));
                                }
                            }
                        }
                    } else if let Some(var_list) = named_of_kind(stmt, "variable_list") {
                        for var in field_nodes(var_list, "name") {
                            if var.kind() == "identifier" {
                                bindings.record(text(var, src).to_string(), idx, None);
                            }
                        }
                    }
                }
                "assignment_statement" => {
                    non_helper_stmts.push((stmt, idx));
                    if let Some(var_list) = named_of_kind(stmt, "variable_list") {
                        for var in field_nodes(var_list, "name") {
                            if var.kind() == "identifier" {
                                let name = text(var, src);
                                if let Some(id) = bindings.lookup(name, idx) {
                                    helpers[id].mutated = true;
                                }
                                bindings.record(name.to_string(), idx, None);
                            }
                        }
                    }
                }
                _ => {
                    non_helper_stmts.push((stmt, idx));
                }
            }
        }

        let mut mutated = vec![false; helpers.len()];
        for &(stmt, cutoff) in &non_helper_stmts {
            mark_mutations(stmt, src, &bindings, cutoff, &mut mutated, &HashSet::new());
        }
        for helper in &helpers {
            if let Some(body) = helper.body {
                let shadowed: HashSet<String> = helper.all_params.iter().cloned().collect();
                mark_mutations(
                    body,
                    src,
                    &bindings,
                    helper.scope_cutoff,
                    &mut mutated,
                    &shadowed,
                );
            }
        }
        for (helper, was_mutated) in helpers.iter_mut().zip(mutated) {
            helper.mutated |= was_mutated;
        }

        compute_relevance(&mut helpers, &bindings, src);

        Self {
            helpers,
            bindings,
            main_cutoff: main_stmt_index,
        }
    }

    pub(super) fn resolve_id(
        &self,
        name: &str,
        current_helper: Option<usize>,
        scope: &ScopeEnv,
    ) -> Option<usize> {
        if scope.is_shadowed(name) {
            return None;
        }
        let cutoff = match current_helper {
            Some(id) => self.helpers[id].scope_cutoff,
            None => self.main_cutoff,
        };
        let id = self.bindings.lookup(name, cutoff)?;
        let helper = self.helpers.get(id)?;
        (!helper.mutated && helper.relevant).then_some(id)
    }

    pub(super) fn body(&self, id: usize) -> Option<Node<'a>> {
        self.helpers[id].body
    }

    pub(super) fn child_scope(
        &self,
        id: usize,
        args: &[Node<'_>],
        src: &str,
        caller: &ScopeEnv,
    ) -> ScopeEnv {
        let helper = &self.helpers[id];
        let mut positional = Vec::new();
        for (param, arg) in helper.positional_params.iter().zip(args.iter()) {
            if let Some(binding) = eval_arg_binding(*arg, src, caller) {
                positional.push((param.clone(), binding));
            }
        }
        ScopeEnv::new_with_params(&helper.all_params, positional)
    }
}

fn mark_mutations(
    node: Node<'_>,
    src: &str,
    bindings: &TopBindings,
    cutoff: usize,
    mutated: &mut [bool],
    shadowed: &HashSet<String>,
) {
    match node.kind() {
        "block" => {
            let mut inner = shadowed.clone();
            for stmt in named_children(node) {
                mark_mutations_in_stmt(stmt, src, bindings, cutoff, mutated, &mut inner);
            }
        }
        "function_declaration" | "function_definition" => {
            if let Some(body) = node.child_by_field_name("body") {
                let mut inner = shadowed.clone();
                let (_, all) = param_names(node.child_by_field_name("parameters"), src);
                inner.extend(all);
                mark_mutations(body, src, bindings, cutoff, mutated, &inner);
            }
        }
        "for_statement" => {
            if let Some(clause) = node.child_by_field_name("clause") {
                mark_mutations(clause, src, bindings, cutoff, mutated, shadowed);
                if let Some(body) = node.child_by_field_name("body") {
                    let mut inner = shadowed.clone();
                    inner.extend(for_loop_vars(clause, src));
                    mark_mutations(body, src, bindings, cutoff, mutated, &inner);
                }
            }
        }
        "repeat_statement" => {
            let mut inner = shadowed.clone();
            if let Some(body) = node.child_by_field_name("body") {
                for stmt in named_children(body) {
                    mark_mutations_in_stmt(stmt, src, bindings, cutoff, mutated, &mut inner);
                }
            }
            if let Some(cond) = node.child_by_field_name("condition") {
                mark_mutations(cond, src, bindings, cutoff, mutated, &inner);
            }
        }
        "assignment_statement" => {
            if let Some(var_list) = named_of_kind(node, "variable_list") {
                for var in field_nodes(var_list, "name") {
                    if var.kind() == "identifier" {
                        let name = text(var, src);
                        if !shadowed.contains(name)
                            && let Some(id) = bindings.lookup(name, cutoff)
                        {
                            mutated[id] = true;
                        }
                    } else {
                        mark_mutations(var, src, bindings, cutoff, mutated, shadowed);
                    }
                }
            }
            if let Some(expr_list) = named_of_kind(node, "expression_list") {
                mark_mutations(expr_list, src, bindings, cutoff, mutated, shadowed);
            }
        }
        _ => {
            for child in named_children(node) {
                mark_mutations(child, src, bindings, cutoff, mutated, shadowed);
            }
        }
    }
}

fn mark_mutations_in_stmt(
    stmt: Node<'_>,
    src: &str,
    bindings: &TopBindings,
    cutoff: usize,
    mutated: &mut [bool],
    shadowed: &mut HashSet<String>,
) {
    match stmt.kind() {
        "variable_declaration" if is_local_decl(stmt) => {
            if let Some(assign) = named_of_kind(stmt, "assignment_statement") {
                if let Some(expr_list) = named_of_kind(assign, "expression_list") {
                    mark_mutations(expr_list, src, bindings, cutoff, mutated, shadowed);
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
            mark_mutations(stmt, src, bindings, cutoff, mutated, shadowed);
        }
        _ => mark_mutations(stmt, src, bindings, cutoff, mutated, shadowed),
    }
}

struct RelevanceScan<'a, 'b> {
    src: &'a str,
    bindings: &'b TopBindings,
    cutoff: usize,
    helpers: &'b [HelperDef<'a>],
    direct: bool,
    callees: HashSet<usize>,
}

impl RelevanceScan<'_, '_> {
    fn visit(&mut self, node: Node<'_>, shadowed: &HashSet<String>) {
        match node.kind() {
            "function_definition" | "function_declaration" => {}
            "block" => {
                let mut inner = shadowed.clone();
                for stmt in named_children(node) {
                    self.visit_stmt(stmt, &mut inner);
                }
            }
            "for_statement" => {
                if let Some(clause) = node.child_by_field_name("clause") {
                    self.visit(clause, shadowed);
                    if let Some(body) = node.child_by_field_name("body") {
                        let mut inner = shadowed.clone();
                        inner.extend(for_loop_vars(clause, self.src));
                        self.visit(body, &inner);
                    }
                }
            }
            "repeat_statement" => {
                let mut inner = shadowed.clone();
                if let Some(body) = node.child_by_field_name("body") {
                    for stmt in named_children(body) {
                        self.visit_stmt(stmt, &mut inner);
                    }
                }
                if let Some(cond) = node.child_by_field_name("condition") {
                    self.visit(cond, &inner);
                }
            }
            "function_call" => {
                for child in named_children(node) {
                    self.visit(child, shadowed);
                }
                if let Some(target) = call_target(node, self.src, !shadowed.contains("pcall")) {
                    if is_workflow_target(&target) {
                        self.direct = true;
                    } else if target.method.is_none()
                        && !shadowed.contains(&target.root)
                        && let Some(callee_id) = self.bindings.lookup(&target.root, self.cutoff)
                        && !self.helpers[callee_id].mutated
                    {
                        self.callees.insert(callee_id);
                    }
                }
            }
            _ => {
                for child in named_children(node) {
                    self.visit(child, shadowed);
                }
            }
        }
    }

    fn visit_stmt(&mut self, stmt: Node<'_>, shadowed: &mut HashSet<String>) {
        match stmt.kind() {
            "variable_declaration" if is_local_decl(stmt) => {
                if let Some(assign) = named_of_kind(stmt, "assignment_statement") {
                    if let Some(expr_list) = named_of_kind(assign, "expression_list") {
                        self.visit(expr_list, shadowed);
                    }
                    if let Some(var_list) = named_of_kind(assign, "variable_list") {
                        for var in field_nodes(var_list, "name") {
                            if var.kind() == "identifier" {
                                shadowed.insert(text(var, self.src).to_string());
                            }
                        }
                    }
                } else if let Some(var_list) = named_of_kind(stmt, "variable_list") {
                    for var in field_nodes(var_list, "name") {
                        if var.kind() == "identifier" {
                            shadowed.insert(text(var, self.src).to_string());
                        }
                    }
                }
            }
            "function_declaration" if is_local_decl(stmt) => {
                if let Some(name_node) = stmt.child_by_field_name("name")
                    && name_node.kind() == "identifier"
                {
                    shadowed.insert(text(name_node, self.src).to_string());
                }
            }
            _ => self.visit(stmt, shadowed),
        }
    }
}

fn compute_relevance(helpers: &mut [HelperDef<'_>], bindings: &TopBindings, src: &str) {
    let mut direct = vec![false; helpers.len()];
    let mut callees: Vec<HashSet<usize>> = vec![HashSet::new(); helpers.len()];

    for (i, helper) in helpers.iter().enumerate() {
        if helper.mutated {
            continue;
        }
        let Some(body) = helper.body else {
            continue;
        };
        let shadowed: HashSet<String> = helper.all_params.iter().cloned().collect();
        let mut scan = RelevanceScan {
            src,
            bindings,
            cutoff: helper.scope_cutoff,
            helpers,
            direct: false,
            callees: HashSet::new(),
        };
        scan.visit(body, &shadowed);
        direct[i] = scan.direct;
        callees[i] = scan.callees;
    }

    for (i, helper) in helpers.iter_mut().enumerate() {
        helper.relevant = !helper.mutated && direct[i];
    }

    loop {
        let mut changed = false;
        for (i, called) in callees.iter().enumerate() {
            if helpers[i].mutated || helpers[i].relevant {
                continue;
            }
            if called.iter().any(|&callee| helpers[callee].relevant) {
                helpers[i].relevant = true;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
}
