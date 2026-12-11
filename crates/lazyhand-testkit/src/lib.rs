use std::path::Path;
use std::sync::Arc;

use camino::Utf8Path;
use indexmap::IndexMap;
use lazyhand_format::HarnessPackage;
use lazyhand_policy::{ApprovalOutcome, ScriptedChannel};
use lazyhand_providers::{Answer, DecisionResponse, MockProvider, ProviderRegistry};
use lazyhand_runtime::{RunOptions, RunResult, Runtime};
use lazyhand_secrets::MapSecretProvider;
use lazyhand_telemetry::SpanRecord;
use serde_json::Value;

/// Builder for temporary on-disk harness packages in Rust integration tests.
#[derive(Default)]
pub struct TempHarnessBuilder {
    manifest: String,
    lua: String,
    prompts: Vec<(String, String)>,
    files: Vec<(String, String)>,
}

pub struct TempHarness {
    dir: tempfile::TempDir,
}

impl TempHarness {
    pub fn builder() -> TempHarnessBuilder {
        TempHarnessBuilder {
            manifest: "schema: lazyhand/1\nname: test-harness\nversion: 0.1.0\n".into(),
            lua: "function harness.main(inputs)\n  return { ok = true }\nend\n".into(),
            prompts: Vec::new(),
            files: Vec::new(),
        }
    }

    pub fn root(&self) -> &Path {
        self.dir.path()
    }

    pub fn load(&self) -> HarnessPackage {
        let p = Utf8Path::from_path(self.dir.path()).expect("tempdir is valid UTF-8");
        HarnessPackage::load(p).expect("TempHarness should load cleanly")
    }
}

impl TempHarnessBuilder {
    pub fn manifest(mut self, yaml: impl Into<String>) -> Self {
        self.manifest = yaml.into();
        self
    }

    pub fn lua(mut self, src: impl Into<String>) -> Self {
        self.lua = src.into();
        self
    }

    pub fn prompt(mut self, filename: impl Into<String>, content: impl Into<String>) -> Self {
        self.prompts.push((filename.into(), content.into()));
        self
    }

    pub fn file(mut self, rel_path: impl Into<String>, content: impl Into<String>) -> Self {
        self.files.push((rel_path.into(), content.into()));
        self
    }

    pub fn build(self) -> TempHarness {
        let dir = tempfile::tempdir().expect("create tempdir");
        std::fs::write(dir.path().join("manifest.yaml"), &self.manifest).unwrap();
        std::fs::write(dir.path().join("harness.lua"), &self.lua).unwrap();
        if !self.prompts.is_empty() {
            std::fs::create_dir_all(dir.path().join("prompts")).unwrap();
            for (name, body) in &self.prompts {
                std::fs::write(dir.path().join("prompts").join(name), body).unwrap();
            }
        }
        for (rel, body) in &self.files {
            let full = dir.path().join(rel);
            if let Some(parent) = full.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(full, body).unwrap();
        }
        TempHarness { dir }
    }
}

/// Alias for in-memory secret provider in tests.
pub type FakeSecrets = MapSecretProvider;

/// Build a `MockProvider` pre-loaded with scripted `(prompt_name, answers)` entries.
pub fn mock_provider_script(
    alias: &str,
    entries: impl IntoIterator<Item = (&'static str, IndexMap<String, Answer>)>,
) -> Arc<MockProvider> {
    let mp = Arc::new(MockProvider::new(alias));
    for (prompt_name, answers) in entries {
        mp.push_response(
            prompt_name,
            DecisionResponse {
                answers,
                usage: Default::default(),
                model: "mock-1".into(),
                raw: Value::Null,
            },
        );
    }
    mp
}

/// Build a scripted approval channel from a sequence of outcomes.
pub fn scripted_approvals(
    outcomes: impl IntoIterator<Item = ApprovalOutcome>,
) -> Arc<ScriptedChannel> {
    Arc::new(ScriptedChannel::from_queue(outcomes))
}

/// Fluent span assertion wrapper for captured `SpanRecord`s.
pub struct InMemoryTrace {
    spans: Vec<SpanRecord>,
}

impl InMemoryTrace {
    pub fn from_result(res: &RunResult) -> Self {
        Self {
            spans: res.spans.clone(),
        }
    }

    pub fn from_spans(spans: Vec<SpanRecord>) -> Self {
        Self { spans }
    }

    pub fn spans(&self) -> &[SpanRecord] {
        &self.spans
    }

    pub fn assert_span(&self, name: &str) -> SpanAssertion<'_> {
        let matching: Vec<&SpanRecord> = self.spans.iter().filter(|s| s.name == name).collect();
        assert!(
            !matching.is_empty(),
            "expected at least one span named `{name}`, found: {:?}",
            self.spans.iter().map(|s| &s.name).collect::<Vec<_>>()
        );
        SpanAssertion {
            name: name.to_string(),
            matching,
        }
    }
}

pub struct SpanAssertion<'a> {
    name: String,
    matching: Vec<&'a SpanRecord>,
}

impl<'a> SpanAssertion<'a> {
    pub fn attr(self, key: &str, expected: impl Into<Value>) -> Self {
        let expected_val: Value = expected.into();
        let filtered: Vec<&'a SpanRecord> = self
            .matching
            .into_iter()
            .filter(|s| s.attributes.get(key) == Some(&expected_val))
            .collect();
        assert!(
            !filtered.is_empty(),
            "no span `{}` matched attribute `{key}` == {expected_val}",
            self.name
        );
        Self {
            name: self.name,
            matching: filtered,
        }
    }

    pub fn count(self, expected: usize) -> Self {
        assert_eq!(
            self.matching.len(),
            expected,
            "expected {expected} matching spans for `{}`, found {}",
            self.name,
            self.matching.len()
        );
        self
    }
}

/// Helper to run a `TempHarness` quickly with a mock provider and scripted approvals.
pub async fn run_temp_harness(
    harness: &TempHarness,
    providers: ProviderRegistry,
    secrets: FakeSecrets,
    opts: RunOptions,
) -> RunResult {
    let pkg = harness.load();
    let rt = Runtime::new(providers, Arc::new(secrets));
    rt.run(&pkg, opts).await.expect("harness run failed")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn empty_harness_runs_and_records_run_span() {
        let h = TempHarness::builder().build();
        let res = run_temp_harness(
            &h,
            ProviderRegistry::new(),
            FakeSecrets::new(),
            RunOptions::default(),
        )
        .await;
        let trace = InMemoryTrace::from_result(&res);
        trace
            .assert_span("lazyhand.run")
            .attr("harness.name", "test-harness")
            .attr("strict_mode", true)
            .count(1);
    }
}
