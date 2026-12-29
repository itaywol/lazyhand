use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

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
    pub workflow_source: Option<PathBuf>,
    pub run_dir: Option<PathBuf>,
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
    let graph = build_graph(pkg)
        .map_err(|e| e.to_string())?
        .for_authoring(false);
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
    let workflow_source = root
        .attributes
        .get("workflow.source")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let run_dir = root
        .attributes
        .get("run.dir")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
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
        workflow_source,
        run_dir,
        steps,
        outputs,
        replayable,
    })
}

fn canonical_path(path: &Path) -> PathBuf {
    dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

pub fn plan_resume(
    pkg: &WorkflowPackage,
    historic: &HistoricRun,
    from_step: &str,
    inject: &[(String, String)],
) -> Result<ResumePlan, String> {
    if let Some(source) = &historic.workflow_source {
        let expected = canonical_path(pkg.root.as_std_path());
        let recorded = canonical_path(source);
        if recorded != expected {
            return Err(format!(
                "run {} belongs to workflow `{}` instead of `{}`",
                historic.run_id,
                source.display(),
                expected.display()
            ));
        }
    }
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
    if !inject.is_empty() {
        for (from, to) in inject {
            if !historic.steps.iter().any(|step| step == from) {
                return Err(format!("unknown historic step `{from}`"));
            }
            if !current_steps.iter().any(|step| step == to) {
                return Err(format!("unknown current step `{to}`"));
            }
        }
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

pub fn apply_edited_seed(plan: &mut ResumePlan, steps: &[String], step: &str, value: Value) {
    plan.seeds.insert(step.to_string(), value);
    if plan.start_live_at == step {
        plan.start_live_at = steps
            .iter()
            .position(|name| name == step)
            .and_then(|index| steps.get(index + 1))
            .cloned()
            .unwrap_or_default();
    }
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

    #[test]
    fn inject_rejects_unknown_source_and_target() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("manifest.yaml"),
            "schema: lazyhand/1\nname: resume\nversion: 0.1.0\n",
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("workflow.lua"),
            "function workflow.main()\n  step(\"one\", function() return 1 end)\n  step(\"two\", function() return 2 end)\nend\n",
        )
        .unwrap();
        let pkg = lazyhand_format::WorkflowPackage::load(
            camino::Utf8Path::from_path(tmp.path()).unwrap(),
        )
        .unwrap();
        let historic = HistoricRun {
            run_id: "run".into(),
            hash: Some("old".into()),
            workflow_source: None,
            run_dir: None,
            steps: vec!["one".into(), "two".into()],
            outputs: Default::default(),
            replayable: Default::default(),
        };
        let err =
            plan_resume(&pkg, &historic, "two", &[("fetch".into(), "one".into())]).unwrap_err();
        assert!(err.contains("unknown historic step"), "{err}");
        let err =
            plan_resume(&pkg, &historic, "two", &[("one".into(), "nothere".into())]).unwrap_err();
        assert!(err.contains("unknown current step"), "{err}");
    }

    #[test]
    fn historic_from_spans_reads_source_and_run_dir_and_rejects_mismatch() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg_dir = tmp.path().join("wf");
        let other_dir = tmp.path().join("other-wf");
        let target_dir = tmp.path().join("project");
        std::fs::create_dir_all(&pkg_dir).unwrap();
        std::fs::create_dir_all(&other_dir).unwrap();
        std::fs::create_dir_all(&target_dir).unwrap();
        std::fs::write(
            pkg_dir.join("manifest.yaml"),
            "schema: lazyhand/1\nname: resume\nversion: 0.1.0\n",
        )
        .unwrap();
        std::fs::write(
            pkg_dir.join("workflow.lua"),
            "function workflow.main()\n  step(\"one\", function() return 1 end)\n  step(\"two\", function() return 2 end)\nend\n",
        )
        .unwrap();
        let pkg =
            lazyhand_format::WorkflowPackage::load(camino::Utf8Path::from_path(&pkg_dir).unwrap())
                .unwrap();
        let hash = current_workflow_hash(&pkg).unwrap();
        let trace = TraceRecorder::new(lazyhand_secrets::Redactor::new());
        let run_span = trace.start_span(
            "lazyhand.run",
            BTreeMap::from([
                ("run.id".into(), serde_json::json!("r1")),
                ("workflow.hash".into(), serde_json::json!(hash)),
                (
                    "workflow.source".into(),
                    serde_json::json!(dunce::canonicalize(&other_dir).unwrap()),
                ),
                (
                    "run.dir".into(),
                    serde_json::json!(dunce::canonicalize(&target_dir).unwrap()),
                ),
            ]),
        );
        trace
            .start_span(
                "lazyhand.step",
                BTreeMap::from([
                    ("step.name".into(), serde_json::json!("one")),
                    ("step.output".into(), serde_json::json!(1)),
                ]),
            )
            .finish();
        trace
            .start_span(
                "lazyhand.step",
                BTreeMap::from([
                    ("step.name".into(), serde_json::json!("two")),
                    ("step.output".into(), serde_json::json!(2)),
                ]),
            )
            .finish();
        run_span.finish();
        let spans = trace.spans();

        let historic = historic_from_spans(&spans).unwrap();
        assert_eq!(
            historic.workflow_source,
            Some(dunce::canonicalize(&other_dir).unwrap())
        );
        assert_eq!(
            historic.run_dir,
            Some(dunce::canonicalize(&target_dir).unwrap())
        );

        let err = plan_resume(&pkg, &historic, "two", &[]).unwrap_err();
        assert!(err.contains("belongs to workflow"), "{err}");

        let mut matching = historic;
        matching.workflow_source = Some(dunce::canonicalize(&pkg_dir).unwrap());
        let plan = plan_resume(&pkg, &matching, "two", &[]).unwrap();
        assert_eq!(plan.seeds.get("one"), Some(&serde_json::json!(1)));
        assert_eq!(plan.start_live_at, "two");
    }

    #[test]
    fn edited_seed_replays_selected_step_and_starts_live_after_it() {
        let mut plan = ResumePlan {
            seeds: Default::default(),
            start_live_at: "two".into(),
        };
        apply_edited_seed(
            &mut plan,
            &["one".into(), "two".into(), "three".into()],
            "two",
            serde_json::json!(9),
        );
        assert_eq!(plan.seeds.get("two"), Some(&serde_json::json!(9)));
        assert_eq!(plan.start_live_at, "three");
    }
}
