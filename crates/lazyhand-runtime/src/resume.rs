use std::collections::BTreeMap;
use std::path::Path;

use lazyhand_format::{WorkflowPackage, build_graph, workflow_hash};
use lazyhand_telemetry::{SpanRecord, TraceRecorder};
use serde_json::Value;

#[derive(Debug, Clone, Default)]
pub struct ResumePlan {
    pub seeds: BTreeMap<String, Value>,
    pub start_live_at: String,
}

#[derive(Debug, Clone)]
pub struct HistoricRun {
    pub run_id: String,
    pub hash: Option<String>,
    pub steps: Vec<String>,
    pub outputs: BTreeMap<String, Value>,
    pub replayable: BTreeMap<String, bool>,
}

pub fn current_workflow_hash(pkg: &WorkflowPackage) -> Result<String, String> {
    let lua_path = pkg.root.join("workflow.lua");
    let manifest_path = pkg.root.join("manifest.yaml");
    let lua = std::fs::read_to_string(&lua_path)
        .map_err(|e| format!("failed to read {lua_path}: {e}"))?;
    let manifest = std::fs::read_to_string(&manifest_path)
        .map_err(|e| format!("failed to read {manifest_path}: {e}"))?;
    Ok(workflow_hash(&lua, &manifest))
}

pub fn current_step_names(pkg: &WorkflowPackage) -> Result<Vec<String>, String> {
    let graph = build_graph(pkg).map_err(|e| e.to_string())?;
    Ok(graph
        .nodes
        .into_iter()
        .filter(|node| node.kind == lazyhand_format::NodeKind::Step)
        .filter_map(|node| {
            node.meta
                .get("id")
                .and_then(|value| value.as_str())
                .map(str::to_string)
                .or(Some(node.label))
        })
        .collect())
}

pub fn load_historic_run(path: &Path) -> Result<HistoricRun, String> {
    let spans = TraceRecorder::read_jsonl(path).map_err(|e| e.to_string())?;
    historic_from_spans(&spans)
}

pub fn historic_from_spans(spans: &[SpanRecord]) -> Result<HistoricRun, String> {
    let root = spans
        .iter()
        .find(|span| span.parent_span_id.is_none() && span.name == "lazyhand.run")
        .ok_or_else(|| "trace has no lazyhand.run span".to_string())?;
    let run_id = root
        .attributes
        .get("run.id")
        .and_then(Value::as_str)
        .unwrap_or(&root.span_id)
        .to_string();
    let hash = root
        .attributes
        .get("workflow.hash")
        .and_then(Value::as_str)
        .map(str::to_string);
    let mut steps = Vec::new();
    let mut outputs = BTreeMap::new();
    let mut replayable = BTreeMap::new();
    for span in spans.iter().filter(|span| span.name == "lazyhand.step") {
        let Some(name) = span.attributes.get("step.name").and_then(Value::as_str) else {
            continue;
        };
        steps.push(name.to_string());
        if let Some(output) = span.attributes.get("step.output") {
            outputs.insert(name.to_string(), output.clone());
        }
        let ok = span
            .attributes
            .get("step.replayable")
            .and_then(Value::as_bool)
            .unwrap_or_else(|| span.attributes.contains_key("step.output"));
        replayable.insert(name.to_string(), ok);
    }
    Ok(HistoricRun {
        run_id,
        hash,
        steps,
        outputs,
        replayable,
    })
}

pub fn plan_resume(
    pkg: &WorkflowPackage,
    historic: &HistoricRun,
    from_step: &str,
    inject: &[(String, String)],
) -> Result<ResumePlan, String> {
    let current_hash = current_workflow_hash(pkg)?;
    let current_steps = current_step_names(pkg)?;
    if !current_steps.iter().any(|step| step == from_step) {
        return Err(format!("unknown step `{from_step}`"));
    }
    let drifted =
        historic.hash.as_deref() != Some(current_hash.as_str()) || historic.steps != current_steps;
    if drifted && inject.is_empty() {
        return Err(format!(
            "workflow drifted from run {}; pass --inject <historic-step>=<current-step> to map steps",
            historic.run_id
        ));
    }
    let mapping: BTreeMap<_, _> = if inject.is_empty() {
        historic
            .steps
            .iter()
            .cloned()
            .map(|step| (step.clone(), step))
            .collect()
    } else {
        inject.iter().cloned().collect()
    };
    let mut seeds = BTreeMap::new();
    for current in &current_steps {
        if current == from_step {
            break;
        }
        let historic_name = mapping
            .iter()
            .find_map(|(from, to)| (to == current).then_some(from.as_str()))
            .unwrap_or(current.as_str());
        if historic.replayable.get(historic_name) == Some(&false) {
            return Err(format!(
                "step `{historic_name}` is not replayable (sensitive or non-serializable output)"
            ));
        }
        let Some(output) = historic.outputs.get(historic_name) else {
            return Err(format!(
                "run {} has no recorded output for step `{historic_name}`",
                historic.run_id
            ));
        };
        seeds.insert(current.clone(), output.clone());
    }
    Ok(ResumePlan {
        seeds,
        start_live_at: from_step.to_string(),
    })
}

pub fn parse_inject(raw: &str) -> Result<(String, String), String> {
    let (from, to) = raw
        .split_once('=')
        .ok_or_else(|| format!("--inject expects historic=current, got `{raw}`"))?;
    if from.trim().is_empty() || to.trim().is_empty() {
        return Err(format!("--inject expects historic=current, got `{raw}`"));
    }
    Ok((from.trim().to_string(), to.trim().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inject_parser_rejects_bad_values() {
        assert!(parse_inject("draft").is_err());
        assert!(parse_inject("=live").is_err());
        assert_eq!(
            parse_inject("old=new").unwrap(),
            ("old".into(), "new".into())
        );
    }
}
