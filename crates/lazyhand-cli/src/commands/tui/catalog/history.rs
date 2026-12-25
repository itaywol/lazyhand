use std::path::PathBuf;

use anyhow::Result;
use lazyhand_format::WorkflowPackage;
use lazyhand_telemetry::{TraceRecorder, format_trace_summary_line, recorded_run_inputs};
use serde_json::Value;

use crate::trace_io::default_last_trace_path;

use super::Catalog;

#[derive(Clone)]
pub struct Run {
    pub path: PathBuf,
    pub label: String,
    pub summary: String,
    pub error: Option<String>,
    pub inputs: Option<Value>,
    #[cfg_attr(not(feature = "remote"), allow(dead_code))]
    pub remote_id: Option<String>,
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
            inputs: Some(record.inputs),
            remote_id: Some(record.id),
        })
        .collect();
    anyhow::ensure!(!runs.is_empty(), "No daemon runs for {workflow}");
    Ok(runs)
}

impl Catalog {
    pub fn history(&self, pkg: &WorkflowPackage, limit: usize) -> Result<Vec<Run>> {
        let expected = pkg.trace_path(self.workspace.as_ref());
        let mut paths = vec![];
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
                paths.sort_by_cached_key(|p| {
                    std::cmp::Reverse(p.metadata().and_then(|m| m.modified()).ok())
                });
            }
        } else {
            paths.push(
                self.standalone_trace
                    .clone()
                    .unwrap_or_else(default_last_trace_path),
            );
        }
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
            if attrs.get("workflow.name").and_then(|v| v.as_str())
                != Some(pkg.manifest.name.as_str())
            {
                continue;
            }
            let path_attr = attrs.get("workflow.path").and_then(|v| v.as_str());
            if path_attr != Some(expected.as_str()) && !(expected == "." && path_attr.is_none()) {
                continue;
            }
            let label = format!(
                "{}  {:?}  {}",
                root.start_time
                    .with_timezone(&chrono::Local)
                    .format("%b %d %H:%M"),
                root.status,
                path.file_stem().unwrap_or_default().to_string_lossy()
            );
            runs.push(Run {
                label,
                path,
                summary: format_trace_summary_line(&spans),
                error: attrs
                    .get("error")
                    .and_then(|v| v.as_str())
                    .map(str::to_string),
                inputs: recorded_run_inputs(&spans),
                remote_id: None,
            });
            if runs.len() >= limit {
                break;
            }
        }
        Ok(runs)
    }
}
