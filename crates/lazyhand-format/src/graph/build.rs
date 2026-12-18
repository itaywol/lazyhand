use camino::{Utf8Path, Utf8PathBuf};
use serde_json::Value;

use crate::error::FormatError;
use crate::package::HarnessPackage;
use crate::{Workspace, is_logical_harness_name, mentions_drafts, path_is_drafts};

use super::ast::{find_main, graph_err, parse_tree, step_docs};
use super::builder::Builder;
use super::model::{NodeKind, WORKFLOW_GRAPH_VERSION, WorkflowGraph};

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
