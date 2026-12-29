use super::*;
use crate::trace_io::write_spans_jsonl;
use camino::Utf8Path;
use chrono::Utc;
use std::path::PathBuf;

fn paused() -> SpanRecord {
    let result = json!({
        "status": "paused", "decision": "deny", "original": "triage", "content": "Draft plan",
        "feedback_log": ["narrow scope", "keep read-only"], "vision": "review",
        "discussion": "open questions", "approvals": ["allow"],
        "grants": [{"action": "shell.run"}], "policy": {"strict": false}
    });
    SpanRecord {
        trace_id: "trace".into(),
        span_id: "root".into(),
        parent_span_id: None,
        name: "lazyhand.run".into(),
        start_time: Utc::now(),
        duration_ms: 42,
        status: SpanStatus::Ok,
        attributes: [
            ("run.id".into(), json!("review")),
            ("run.authoring".into(), json!(true)),
            ("inputs".into(), json!({"task":"triage"})),
            ("outputs".into(), json!({"result":result})),
        ]
        .into(),
        events: vec![],
    }
}

#[test]
fn imports_only_planning_text() {
    let root = paused();
    let value = json!(notes(&root, &[]).unwrap());
    assert_eq!(
        value,
        json!({"original":"triage", "content":"Draft plan", "feedback_log":["narrow scope", "keep read-only"], "vision":"review", "discussion":"open questions"})
    );
}

#[test]
fn recovers_latest_legacy_brainstorm_without_falling_back_past_redaction() {
    let mut root = paused();
    root.attributes.insert("outputs".into(), json!({"result": {
        "decision":"deny", "original":"triage", "content":"", "feedback":"plan review rounds exhausted",
        "feedback_log":["issue intake", "implementation", "find repositories"]
    }}));
    let brainstorm = |name: &str, plan: &str| SpanRecord {
        name: "lazyhand.agent".into(),
        parent_span_id: Some("step".into()),
        attributes: [
            ("prompt.name".into(), json!(name)),
            ("artifact".into(), json!({"content":plan})),
            ("context".into(), json!({"vision":"full scope"})),
        ]
        .into(),
        ..root.clone()
    };
    assert!(!can_continue(&root, &[]));
    let mut spans = vec![
        brainstorm("brainstorm", "v1"),
        brainstorm("brainstorm", "v3"),
        brainstorm("explore", "ignored"),
    ];
    let saved = notes(&root, &spans).unwrap();
    assert_eq!(saved.content, "v3");
    assert_eq!(saved.vision, "full scope");
    assert_eq!(saved.feedback_log[2], "find repositories");
    spans.push(brainstorm("brainstorm", "newer [redacted]"));
    assert!(!can_continue(&root, &spans));
}

#[test]
fn rejects_malformed_redacted_or_completed_reviews() {
    for (key, value) in [
        ("original", json!("wrong")),
        ("decision", json!("accept")),
        ("status", json!("cancelled")),
        ("vision", json!(123)),
        ("discussion", json!("[redacted]")),
        ("content", json!("  ")),
        ("content", json!("contains [sensitive]")),
        ("feedback_log", json!(["ok", 42])),
        ("feedback_log", json!(["consider [redacted]"])),
    ] {
        let mut root = paused();
        root.attributes.get_mut("outputs").unwrap()["result"][key] = value;
        assert!(!can_continue(&root, &[]), "{key}");
    }
    let mut root = paused();
    let write = SpanRecord {
        name: "lazyhand.capability".into(),
        attributes: [("action.kind".into(), json!("drafts.write"))].into(),
        ..root.clone()
    };
    assert!(!can_continue(&root, &[write]));
    root.attributes.get_mut("outputs").unwrap()["draft_created"] = json!("factory");
    assert!(!can_continue(&root, &[]));
    let mut failed = paused();
    failed.status = SpanStatus::Error;
    assert!(!can_continue(&failed, &[]));
}

struct Fixture {
    _tmp: tempfile::TempDir,
    pkg: WorkflowPackage,
    state: PathBuf,
    project: PathBuf,
    path: PathBuf,
    root: SpanRecord,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let author = tmp.path().join("author");
        let project = tmp.path().join("project");
        let state = tmp.path().join("state");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&author).unwrap();
        std::fs::write(
            author.join("manifest.yaml"),
            "schema: lazyhand/1\nname: evolve\nversion: 0.1.0\n",
        )
        .unwrap();
        std::fs::write(author.join("workflow.lua"), "function workflow.main() end").unwrap();
        let pkg = WorkflowPackage::load(Utf8Path::from_path(&author).unwrap()).unwrap();
        let path = private_run_trace_path_with_state_dir(&state, &pkg, &project, "review").unwrap();
        let mut root = paused();
        root.attributes
            .insert("workflow.source".into(), json!(canonical_path(&author)));
        root.attributes
            .insert("run.dir".into(), json!(canonical_path(&project)));
        Self {
            _tmp: tmp,
            pkg,
            state,
            project,
            path,
            root,
        }
    }
    fn load(&self) -> Result<Value> {
        load_from(&self.state, &self.pkg, &self.project, None, "review")
    }
}

#[test]
fn validates_private_bucket_root_and_revision() {
    let f = Fixture::new();
    let save = |path: &Path, span: &SpanRecord| {
        write_spans_jsonl(path, std::slice::from_ref(span)).unwrap()
    };
    save(&f.project.join("runs/review.jsonl"), &f.root);
    assert!(f.load().is_err());
    save(&f.path, &f.root);
    assert!(f.load().is_ok());
    assert!(load_from(&f.state, &f.pkg, f.pkg.root.as_std_path(), None, "review").is_err());
    assert!(load_from(&f.state, &f.pkg, &f.project, Some(&f.project), "review").is_err());
    for (key, value) in [
        ("run.id", json!("other")),
        ("run.authoring", json!(false)),
        ("run.dir", json!(f.state)),
        ("workflow.source", json!(f.project)),
        ("authoring.from", json!(f.project)),
    ] {
        let mut root = f.root.clone();
        root.attributes.insert(key.into(), value);
        save(&f.path, &root);
        assert!(f.load().is_err(), "{key}");
    }
    std::fs::write(&f.path, "{not valid json\n").unwrap();
    assert!(f.load().is_err());
}

#[test]
fn rejects_unsafe_run_ids() {
    let f = Fixture::new();
    for id in [
        "",
        ".",
        "..",
        ".hidden",
        "../escape",
        "nested/id",
        r"nested\id",
        "/abs/id",
        "a..b",
        "run id",
        "run\0id",
    ] {
        assert!(
            private_run_trace_path_with_state_dir(&f.state, &f.pkg, &f.project, id).is_err(),
            "{id}"
        );
    }
}

#[cfg(unix)]
#[test]
fn rejects_linked_traces_and_history_buckets() {
    use std::os::unix::fs::symlink;
    for link_bucket in [false, true] {
        let f = Fixture::new();
        let real = f.project.join("review.jsonl");
        write_spans_jsonl(&real, std::slice::from_ref(&f.root)).unwrap();
        let link = if link_bucket {
            f.path.parent().unwrap()
        } else {
            &f.path
        };
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        symlink(if link_bucket { &f.project } else { &real }, link).unwrap();
        assert!(f.load().is_err());
    }
}
