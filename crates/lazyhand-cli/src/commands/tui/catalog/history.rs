use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::Result;
use lazyhand_format::WorkflowPackage;
use lazyhand_telemetry::{
    SpanRecord, TraceRecorder, format_trace_summary_line, recorded_run_inputs,
};
use serde_json::Value;

use crate::trace_io::{
    canonical_path, default_last_trace_path, is_external_target,
    resolve_last_trace_path_with_state_dir, workflow_history_paths_with_state_dir,
};

use super::Catalog;

#[derive(Clone)]
pub struct Run {
    pub path: PathBuf,
    pub label: String,
    pub summary: String,
    pub error: Option<String>,
    pub authoring: Option<Box<Authoring>>,
    pub inputs: Option<Value>,
    pub run_dir: Option<PathBuf>,
    #[cfg_attr(not(feature = "remote"), allow(dead_code))]
    pub remote_id: Option<String>,
}

#[derive(Clone)]
pub struct Authoring {
    pub source: PathBuf,
    pub provider: Option<String>,
    pub revision: Option<PathBuf>,
    pub roles: String,
    pub paused_plan: Option<String>,
}

impl Authoring {
    fn recorded(root: &SpanRecord, spans: &[SpanRecord], source: &Path) -> Option<Box<Self>> {
        let attrs = &root.attributes;
        if attrs.get("run.authoring")?.as_bool() != Some(true) {
            return None;
        }
        let provider = match attrs.get("authoring.provider") {
            Some(value) => value.as_str(),
            None => {
                let mut aliases = spans
                    .iter()
                    .filter(|s| matches!(s.name.as_str(), "lazyhand.agent" | "lazyhand.judge"))
                    .filter_map(|s| s.attributes.get("provider.alias")?.as_str());
                aliases
                    .next()
                    .filter(|first| aliases.all(|alias| alias == *first))
            }
        };
        let roles = attrs
            .get("authoring.roles")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter_map(|(prompt, alias)| Some(format!("{prompt}={}", alias.as_str()?)))
            .collect::<Vec<_>>()
            .join(", ");
        Some(Box::new(Self {
            source: source.to_path_buf(),
            provider: provider.map(str::to_owned),
            revision: attrs
                .get("authoring.from")
                .and_then(Value::as_str)
                .map(PathBuf::from),
            roles,
            paused_plan: attrs
                .get("run.id")
                .and_then(Value::as_str)
                .filter(|_| crate::commands::evolve::planning::can_continue(root, spans))
                .map(str::to_owned),
        }))
    }
}

#[cfg(feature = "remote")]
pub async fn remote(client: &crate::remote::RemoteClient, workflow: &str) -> Result<Vec<Run>> {
    let runs: Vec<_> = client
        .runs()
        .await?
        .into_iter()
        .filter(|record| record.workflow == workflow)
        .map(|record| Run {
            path: Default::default(),
            label: format!("{}  {}", record.status, record.id),
            summary: record.id.clone(),
            error: record.error,
            authoring: None,
            inputs: Some(record.inputs),
            run_dir: None,
            remote_id: Some(record.id),
        })
        .collect();
    anyhow::ensure!(!runs.is_empty(), "No daemon runs for {workflow}");
    Ok(runs)
}

impl Catalog {
    pub fn history(&self, pkg: &WorkflowPackage, limit: usize) -> Result<Vec<Run>> {
        let state = lazyhand_secrets::state_dir();
        self.history_with_state_dir(state.as_deref(), pkg, limit)
    }

    fn history_with_state_dir(
        &self,
        state_dir: Option<&Path>,
        pkg: &WorkflowPackage,
        limit: usize,
    ) -> Result<Vec<Run>> {
        let expected = pkg.trace_path(self.workspace.as_ref());
        let expected_source = canonical_path(pkg.root.as_std_path());
        let mut paths = workflow_history_paths_with_state_dir(state_dir, pkg);
        if let Some(ws) = &self.workspace {
            let dir = ws.runs_dir();
            if dir.exists() {
                for entry in std::fs::read_dir(dir)? {
                    let entry = entry?;
                    let path = entry.path();
                    if path.extension().is_some_and(|e| e == "jsonl")
                        && entry.file_type()?.is_file()
                    {
                        paths.push(path);
                    }
                }
            }
        } else if let Some(standalone) = &self.standalone_trace {
            paths.push(standalone.clone());
        } else {
            paths.push(resolve_last_trace_path_with_state_dir(
                state_dir, &self.root,
            ));
            paths.push(default_last_trace_path());
        }
        let mut paths = dedup_paths(paths);
        paths.sort_by_cached_key(|p| {
            std::cmp::Reverse(p.metadata().and_then(|m| m.modified()).ok())
        });
        let mut runs = vec![];
        for path in paths {
            let Ok(spans) = TraceRecorder::read_jsonl(&path) else {
                continue;
            };
            let Some(root) = spans
                .iter()
                .find(|s| s.parent_span_id.is_none() && s.name == "lazyhand.run")
            else {
                continue;
            };
            let attrs = &root.attributes;
            if let Some(source_attr) = attrs
                .get("workflow.source")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
            {
                if canonical_path(Path::new(source_attr)) != expected_source {
                    continue;
                }
            } else {
                if attrs.get("workflow.name").and_then(|v| v.as_str())
                    != Some(pkg.manifest.name.as_str())
                {
                    continue;
                }
                let path_attr = attrs.get("workflow.path").and_then(|v| v.as_str());
                if path_attr != Some(expected.as_str()) && !(expected == "." && path_attr.is_none())
                {
                    continue;
                }
            }
            let run_dir = attrs
                .get("run.dir")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(PathBuf::from);
            let mut label = format!(
                "{}  {:?}  {}",
                root.start_time
                    .with_timezone(&chrono::Local)
                    .format("%b %d %H:%M"),
                root.status,
                path.file_stem().unwrap_or_default().to_string_lossy()
            );
            if let Some(dir) = &run_dir
                && is_external_target(pkg, dir)
                && let Some(name) = dir.file_name().and_then(|n| n.to_str())
            {
                label.push_str(&format!("  [{name}]"));
            }
            let authoring = Authoring::recorded(root, &spans, &expected_source);
            if let Some(author) = &authoring {
                label.push_str(if author.paused_plan.is_some() {
                    "  · planning paused"
                } else {
                    "  · authoring"
                });
            }
            runs.push(Run {
                authoring,
                label,
                path,
                summary: format_trace_summary_line(&spans),
                error: attrs
                    .get("error")
                    .and_then(|v| v.as_str())
                    .map(str::to_string),
                inputs: recorded_run_inputs(&spans),
                run_dir,
                remote_id: None,
            });
            if runs.len() >= limit {
                break;
            }
        }
        Ok(runs)
    }
}

fn dedup_paths(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(paths.len());
    for path in paths {
        if seen.insert(canonical_path(&path)) {
            out.push(path);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use camino::Utf8Path;
    use chrono::Utc;
    use lazyhand_format::Workspace;
    use lazyhand_telemetry::{SpanRecord, SpanStatus};
    use serde_json::json;

    use super::*;
    use crate::trace_io::write_spans_jsonl;

    fn write_pkg(root: &Path, rel: &str, name: &str) -> WorkflowPackage {
        std::fs::create_dir_all(root).unwrap();
        std::fs::write(
            root.join("lazyhand.toml"),
            "[workspace]\nworkflows = [\"workflows/*\"]\n",
        )
        .unwrap();
        let dir = root.join(rel);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("manifest.yaml"),
            format!("schema: lazyhand/1\nname: {name}\nversion: 0.1.0\n"),
        )
        .unwrap();
        std::fs::write(
            dir.join("workflow.lua"),
            "function workflow.main() return {} end\n",
        )
        .unwrap();
        WorkflowPackage::load(Utf8Path::from_path(&dir).unwrap()).unwrap()
    }

    fn run_span(
        name: &str,
        workflow_path: &str,
        source: Option<&Path>,
        run_dir: Option<&Path>,
    ) -> SpanRecord {
        let mut attrs = BTreeMap::from([
            ("workflow.name".into(), json!(name)),
            ("workflow.path".into(), json!(workflow_path)),
        ]);
        if let Some(s) = source {
            attrs.insert("workflow.source".into(), json!(canonical_path(s)));
        }
        if let Some(d) = run_dir {
            attrs.insert("run.dir".into(), json!(canonical_path(d)));
        }
        SpanRecord {
            trace_id: "t".into(),
            span_id: "s".into(),
            parent_span_id: None,
            name: "lazyhand.run".into(),
            start_time: Utc::now(),
            duration_ms: 5,
            status: SpanStatus::Ok,
            attributes: attrs,
            events: vec![],
        }
    }

    #[test]
    fn history_merges_legacy_and_external_runs_and_populates_run_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let state = tmp.path().join("state");
        let ws_root = tmp.path().join("ws");
        let other_ws = tmp.path().join("other-ws");
        let pkg = write_pkg(&ws_root, "workflows/demo", "demo");
        let other_pkg = write_pkg(&other_ws, "workflows/demo", "demo");
        let target = tmp.path().join("target-repo");
        std::fs::create_dir_all(&target).unwrap();

        let ws = Workspace::discover(pkg.root.as_std_path()).unwrap();
        write_spans_jsonl(
            &ws.run_trace_path("legacy-1"),
            &[run_span("demo", "workflows/demo", None, None)],
        )
        .unwrap();
        write_spans_jsonl(
            &ws.run_trace_path("wrong-source"),
            &[run_span(
                "demo",
                "workflows/demo",
                Some(other_pkg.root.as_std_path()),
                Some(&target),
            )],
        )
        .unwrap();

        let ext_ctx = lazyhand_runtime::ExecutionContext::resolve(
            pkg.root.as_std_path(),
            &target,
            Some(&target),
            true,
        )
        .unwrap();
        let ext_res = lazyhand_runtime::RunResult {
            run_id: "ext-1".into(),
            trace_id: "t-ext".into(),
            status: lazyhand_runtime::RunStatus::Ok,
            outputs: json!({}),
            checks: vec![],
            effective: lazyhand_format::EffectiveConfig::from_manifest(&pkg.manifest),
            spans: vec![run_span(
                "demo",
                "workflows/demo",
                Some(pkg.root.as_std_path()),
                Some(&target),
            )],
            error: None,
            error_detail: None,
            recorded_grants: vec![],
        };
        crate::trace_io::record_run_with_state_dir(Some(&state), &pkg, &ext_ctx, &ext_res).unwrap();

        let catalog = Catalog::discover(&ws_root).unwrap();
        let runs = catalog
            .history_with_state_dir(Some(&state), &pkg, 10)
            .unwrap();
        assert_eq!(runs.len(), 2);
        let ext = runs
            .iter()
            .find(|r| r.path.file_stem().and_then(|s| s.to_str()) == Some("ext-1"))
            .expect("external run");
        assert_eq!(ext.run_dir, Some(canonical_path(&target)));
        assert!(ext.label.contains("[target-repo]"), "{}", ext.label);

        let legacy = runs
            .iter()
            .find(|r| r.path.file_stem().and_then(|s| s.to_str()) == Some("legacy-1"))
            .expect("legacy run");
        assert_eq!(legacy.run_dir, None);
    }
}
