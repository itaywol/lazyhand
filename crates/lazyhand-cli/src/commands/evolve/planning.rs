use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

use anyhow::{Context, Result, ensure};
use lazyhand_format::WorkflowPackage;
use lazyhand_telemetry::{SpanRecord, SpanStatus};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::require_real_dir;
use crate::trace_io::{canonical_path, private_run_trace_path_with_state_dir};

#[derive(Deserialize, Serialize)]
struct PlanningNotes {
    original: String,
    #[serde(default)]
    vision: String,
    #[serde(default)]
    discussion: String,
    content: String,
    feedback_log: Vec<String>,
}

pub(crate) fn can_continue(root: &SpanRecord, spans: &[SpanRecord]) -> bool {
    notes(root, spans).is_some()
}

fn notes(root: &SpanRecord, spans: &[SpanRecord]) -> Option<PlanningNotes> {
    let attrs = &root.attributes;
    let outputs = attrs.get("outputs")?;
    let result = &outputs["result"];
    if root.name != "lazyhand.run"
        || root.parent_span_id.is_some()
        || root.status != SpanStatus::Ok
        || attrs.get("run.authoring")? != true
        || !outputs["draft_created"].is_null()
        || result["decision"] != "deny"
        || result["original"] != attrs.get("inputs")?["task"]
        || spans.iter().any(|s| {
            s.trace_id == root.trace_id
                && s.name == "lazyhand.capability"
                && s.attributes
                    .get("action.kind")
                    .is_some_and(|kind| kind == "drafts.write")
        })
    {
        return None;
    }
    let mut notes: PlanningNotes = serde_json::from_value(result.clone()).ok()?;
    if result["status"].is_null()
        && notes.content.is_empty()
        && result["feedback"] == "plan review rounds exhausted"
    {
        let latest = spans
            .iter()
            .filter(|s| {
                s.trace_id == root.trace_id
                    && s.name == "lazyhand.agent"
                    && s.attributes
                        .get("prompt.name")
                        .is_some_and(|name| name == "brainstorm")
            })
            .max_by_key(|s| s.start_time)?;
        if latest.status != SpanStatus::Ok {
            return None;
        }
        notes.content = latest.attributes.get("artifact")?["content"]
            .as_str()?
            .to_owned();
        if let Some(vision) = latest
            .attributes
            .get("context")
            .and_then(|v| v.get("vision"))
        {
            notes.vision = vision.as_str()?.to_owned();
        }
    } else if result["status"] != "paused" {
        return None;
    }
    let redacted = [
        &notes.original,
        &notes.vision,
        &notes.discussion,
        &notes.content,
    ]
    .into_iter()
    .chain(&notes.feedback_log)
    .any(|s| s.contains("[sensitive]") || s.contains("[redacted]"));
    if notes.original.trim().is_empty() || notes.content.trim().is_empty() || redacted {
        return None;
    }
    Some(notes)
}

pub(crate) fn load(
    pkg: &WorkflowPackage,
    project: &Path,
    revision: Option<&Path>,
    run_id: &str,
) -> Result<Value> {
    let state = lazyhand_secrets::state_dir().context("Private run history is unavailable")?;
    load_from(&state, pkg, project, revision, run_id)
}

fn load_from(
    state: &Path,
    pkg: &WorkflowPackage,
    project: &Path,
    revision: Option<&Path>,
    run_id: &str,
) -> Result<Value> {
    require_real_dir(pkg.root.as_std_path(), "authoring workflow")?;
    require_real_dir(project, "project")?;
    if let Some(dir) = revision {
        require_real_dir(dir, "revision workflow")?;
    }
    let path = private_run_trace_path_with_state_dir(state, pkg, project, run_id)?;
    let spans = read_private_trace(state, &path).with_context(|| {
        format!("Cannot open planning run {run_id} for this author and project")
    })?;
    let mut roots = spans
        .iter()
        .filter(|s| s.parent_span_id.is_none() && s.name == "lazyhand.run");
    let root = roots.next().context("Missing authoring run in trace")?;
    let attrs = &root.attributes;
    ensure!(
        roots.next().is_none()
            && attrs.get("run.id").and_then(Value::as_str) == Some(run_id)
            && attrs.get("workflow.source") == Some(&json!(canonical_path(pkg.root.as_std_path())))
            && attrs.get("run.dir") == Some(&json!(canonical_path(project))),
        "Planning history does not match this author, project and run"
    );
    ensure!(
        attrs.get("authoring.from").unwrap_or(&Value::Null) == &json!(revision.map(canonical_path)),
        "Use the same workflow or draft (--from) as the original planning run"
    );
    let notes = notes(root, &spans).context("No complete, unredacted paused plan in this run")?;
    Ok(serde_json::to_value(notes)?)
}

fn read_private_trace(state: &Path, path: &Path) -> Result<Vec<SpanRecord>> {
    for parent in path
        .ancestors()
        .skip(1)
        .take_while(|dir| dir.starts_with(state))
    {
        require_real_dir(parent, "private history directory")?;
    }
    let before = path.symlink_metadata()?;
    ensure!(before.is_file(), "Expected a regular private trace file");
    let file = File::open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let after = file.metadata()?;
        ensure!(
            before.dev() == after.dev() && before.ino() == after.ino(),
            "Private trace changed while opening"
        );
    }
    let mut spans = Vec::new();
    for line in BufReader::new(file).lines() {
        let line = line?;
        if !line.trim().is_empty() {
            spans.push(serde_json::from_str(&line)?);
        }
    }
    Ok(spans)
}

#[cfg(test)]
mod tests;
