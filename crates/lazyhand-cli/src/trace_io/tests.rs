use std::collections::BTreeMap;

use camino::Utf8Path;
use chrono::Utc;
use lazyhand_format::EffectiveConfig;
use lazyhand_runtime::RunStatus;
use lazyhand_telemetry::SpanStatus;
use serde_json::json;

use super::*;

fn write_workflow(dir: &Path, name: &str) -> WorkflowPackage {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        dir.join("manifest.yaml"),
        format!("schema: lazyhand/1\nname: {name}\nversion: 0.1.0\n"),
    )
    .unwrap();
    std::fs::write(
        dir.join("workflow.lua"),
        "function workflow.main()\n  return {}\nend\n",
    )
    .unwrap();
    WorkflowPackage::load(Utf8Path::from_path(dir).unwrap()).unwrap()
}

fn write_workspace(root: &Path, rel_wf: &str, name: &str) -> WorkflowPackage {
    std::fs::create_dir_all(root).unwrap();
    std::fs::write(
        root.join("lazyhand.toml"),
        "[workspace]\nworkflows = [\"workflows/*\"]\n",
    )
    .unwrap();
    write_workflow(&root.join(rel_wf), name)
}

fn make_run_span(
    run_id: &str,
    name: &str,
    workflow_path: Option<&str>,
    source: Option<&Path>,
    run_dir: Option<&Path>,
) -> SpanRecord {
    let mut attrs = BTreeMap::from([
        ("run.id".into(), json!(run_id)),
        ("workflow.name".into(), json!(name)),
    ]);
    if let Some(p) = workflow_path {
        attrs.insert("workflow.path".into(), json!(p));
    }
    if let Some(s) = source {
        attrs.insert("workflow.source".into(), json!(canonical_path(s)));
    }
    if let Some(d) = run_dir {
        attrs.insert("run.dir".into(), json!(canonical_path(d)));
    }
    SpanRecord {
        trace_id: format!("trace-{run_id}"),
        span_id: format!("span-{run_id}"),
        parent_span_id: None,
        name: "lazyhand.run".into(),
        start_time: Utc::now(),
        duration_ms: 10,
        status: SpanStatus::Ok,
        attributes: attrs,
        events: vec![],
    }
}

fn make_result(pkg: &WorkflowPackage, run_id: &str, spans: Vec<SpanRecord>) -> RunResult {
    RunResult {
        run_id: run_id.into(),
        trace_id: format!("trace-{run_id}"),
        status: RunStatus::Ok,
        outputs: json!({}),
        checks: vec![],
        effective: EffectiveConfig::from_manifest(&pkg.manifest),
        spans,
        error: None,
        error_detail: None,
        recorded_grants: vec![],
    }
}

#[test]
fn external_run_records_privately_scoped_per_project_and_avoids_collisions() {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path().join("state");
    let ws = tmp.path().join("source-ws");
    let pkg = write_workspace(&ws, "workflows/demo", "demo");
    let proj_a = tmp.path().join("proj-a");
    let proj_b = tmp.path().join("proj-b");
    std::fs::create_dir_all(&proj_a).unwrap();
    std::fs::create_dir_all(&proj_b).unwrap();

    let ctx_a =
        ExecutionContext::resolve(pkg.root.as_std_path(), &proj_a, Some(&proj_a), true).unwrap();
    let res_a1 = make_result(
        &pkg,
        "run-dup",
        vec![make_run_span(
            "run-dup",
            "demo",
            Some("workflows/demo"),
            Some(pkg.root.as_std_path()),
            Some(&proj_a),
        )],
    );
    let res_a2 = make_result(
        &pkg,
        "run-dup",
        vec![make_run_span(
            "run-dup",
            "demo",
            Some("workflows/demo"),
            Some(pkg.root.as_std_path()),
            Some(&proj_a),
        )],
    );
    record_run_with_state_dir(Some(&state), &pkg, &ctx_a, &res_a1).unwrap();
    record_run_with_state_dir(Some(&state), &pkg, &ctx_a, &res_a2).unwrap();

    assert!(!proj_a.join(".lazyhand").exists());
    assert!(!ws.join("runs").exists());

    let recorded = workflow_history_paths_with_state_dir(Some(&state), &pkg);
    assert_eq!(recorded.len(), 2, "{recorded:?}");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let file_mode = std::fs::metadata(&recorded[0])
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(file_mode, 0o600, "{file_mode:#o}");
        let dir_mode = std::fs::metadata(recorded[0].parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700, "{dir_mode:#o}");
    }

    let ctx_b =
        ExecutionContext::resolve(pkg.root.as_std_path(), &proj_b, Some(&proj_b), true).unwrap();
    let res_b = make_result(
        &pkg,
        "run-b",
        vec![make_run_span(
            "run-b",
            "demo",
            Some("workflows/demo"),
            Some(pkg.root.as_std_path()),
            Some(&proj_b),
        )],
    );
    record_run_with_state_dir(Some(&state), &pkg, &ctx_b, &res_b).unwrap();

    let last_a = resolve_last_trace_path_with_state_dir(Some(&state), &proj_a);
    let last_b = resolve_last_trace_path_with_state_dir(Some(&state), &proj_b);
    assert_ne!(last_a, last_b);
    assert!(
        std::fs::read_to_string(&last_a)
            .unwrap()
            .contains("run-dup")
    );
    assert!(std::fs::read_to_string(&last_b).unwrap().contains("run-b"));

    let resolved =
        resolve_resume_path_with_state_dir(Some(&state), &proj_b, &pkg, "run-b").unwrap();
    assert!(resolved.is_file());
}

#[test]
fn own_workspace_run_keeps_legacy_paths_and_updates_project_last() {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path().join("state");
    let ws = tmp.path().join("ws");
    let pkg = write_workspace(&ws, "workflows/demo", "demo");

    let ctx = ExecutionContext::resolve(pkg.root.as_std_path(), &ws, None, true).unwrap();
    let res = make_result(
        &pkg,
        "own-1",
        vec![make_run_span(
            "own-1",
            "demo",
            Some("workflows/demo"),
            Some(pkg.root.as_std_path()),
            Some(&ws),
        )],
    );
    record_run_with_state_dir(Some(&state), &pkg, &ctx, &res).unwrap();

    assert!(ws.join(".lazyhand/last-trace.jsonl").is_file());
    assert!(ws.join("runs/own-1.jsonl").is_file());
    assert!(project_last_trace_path(&state, &ws).is_file());
}

#[test]
fn resolve_last_falls_back_to_legacy_trace() {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path().join("state");
    let proj = tmp.path().join("proj");
    std::fs::create_dir_all(&proj).unwrap();

    let legacy = legacy_last_trace_path(&proj);
    write_spans_jsonl(
        &legacy,
        &[make_run_span("legacy-1", "demo", Some("."), None, None)],
    )
    .unwrap();

    let resolved = resolve_last_trace_path_with_state_dir(Some(&state), &proj);
    assert_eq!(resolved, legacy);
}

#[test]
fn resume_target_restores_and_validates_source_target_and_legacy_restrictions() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    let pkg = write_workspace(&ws, "workflows/demo", "demo");
    let other_pkg = write_workspace(&tmp.path().join("other-ws"), "workflows/demo", "demo");
    let proj = tmp.path().join("proj");
    let other_proj = tmp.path().join("other-proj");
    let vanished = tmp.path().join("vanished");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::create_dir_all(&other_proj).unwrap();
    std::fs::create_dir_all(&vanished).unwrap();

    let modern = tmp.path().join("modern.jsonl");
    write_spans_jsonl(
        &modern,
        &[make_run_span(
            "r1",
            "demo",
            Some("workflows/demo"),
            Some(pkg.root.as_std_path()),
            Some(&proj),
        )],
    )
    .unwrap();

    assert_eq!(
        resume_target(&pkg, &modern, None).unwrap(),
        Some(canonical_path(&proj))
    );
    assert_eq!(
        resume_target(&pkg, &modern, Some(&proj)).unwrap(),
        Some(canonical_path(&proj))
    );
    let mismatch = resume_target(&pkg, &modern, Some(&other_proj)).unwrap_err();
    assert!(
        mismatch.to_string().contains("does not match"),
        "{mismatch}"
    );

    let wrong_source = resume_target(&other_pkg, &modern, None).unwrap_err();
    assert!(
        wrong_source.to_string().contains("belongs to workflow"),
        "{wrong_source}"
    );

    let vanished_trace = tmp.path().join("vanished.jsonl");
    write_spans_jsonl(
        &vanished_trace,
        &[make_run_span(
            "r2",
            "demo",
            Some("workflows/demo"),
            Some(pkg.root.as_std_path()),
            Some(&vanished),
        )],
    )
    .unwrap();
    std::fs::remove_dir(&vanished).unwrap();
    let missing = resume_target(&pkg, &vanished_trace, None).unwrap_err();
    assert!(missing.to_string().contains("does not exist"), "{missing}");

    let legacy = tmp.path().join("legacy.jsonl");
    write_spans_jsonl(
        &legacy,
        &[make_run_span(
            "r3",
            "demo",
            Some("workflows/demo"),
            None,
            None,
        )],
    )
    .unwrap();
    assert_eq!(resume_target(&pkg, &legacy, None).unwrap(), None);
    assert_eq!(
        resume_target(&pkg, &legacy, Some(&ws)).unwrap(),
        Some(canonical_path(&ws))
    );
    let legacy_ext = resume_target(&pkg, &legacy, Some(&proj)).unwrap_err();
    assert!(
        legacy_ext.to_string().contains("legacy trace"),
        "{legacy_ext}"
    );

    let legacy_wrong_name = tmp.path().join("legacy-wrong.jsonl");
    write_spans_jsonl(
        &legacy_wrong_name,
        &[make_run_span(
            "r4",
            "other",
            Some("workflows/demo"),
            None,
            None,
        )],
    )
    .unwrap();
    let wrong_legacy = resume_target(&pkg, &legacy_wrong_name, None).unwrap_err();
    assert!(
        wrong_legacy.to_string().contains("belongs to workflow"),
        "{wrong_legacy}"
    );
}
