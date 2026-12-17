use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::agent::{AgentBackend, AgentCompletion, AgentTurn};
use crate::types::{
    Answer, CallContext, DecisionProvider, DecisionRequest, DecisionResponse, ProviderCaps,
    ProviderError, Usage,
};

fn default_mock_caps() -> ProviderCaps {
    ProviderCaps {
        native_probabilities: true,
        structured_output: true,
        max_context: None,
        max_context_tokens: None,
        max_output_tokens: None,
        uses_network: false,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordedFixture {
    pub prompt_name: String,
    pub prompt_hash: String,
    pub fixture_key_hash: String,
    pub inputs: IndexMap<String, Value>,
    pub model: String,
    pub answers: IndexMap<String, Answer>,
    #[serde(default)]
    pub usage: Usage,
}

impl RecordedFixture {
    fn into_response(self) -> DecisionResponse {
        let raw = serde_json::to_value(&self).unwrap_or(Value::Null);
        DecisionResponse {
            answers: self.answers,
            usage: self.usage,
            model: self.model,
            raw,
        }
    }
}

/// Mock & recorded-fixture decision provider (no network calls).
pub struct MockProvider {
    id: String,
    by_prompt: Mutex<HashMap<String, VecDeque<DecisionResponse>>>,
    sticky_by_prompt: Mutex<HashMap<String, DecisionResponse>>,
    fixture_dir: Option<PathBuf>,
    agent_scripts: Mutex<HashMap<String, VecDeque<AgentScriptStep>>>,
    agent_seen: Mutex<Vec<AgentCompletion>>,
    caps: Mutex<ProviderCaps>,
}

impl MockProvider {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            by_prompt: Mutex::new(HashMap::new()),
            sticky_by_prompt: Mutex::new(HashMap::new()),
            fixture_dir: None,
            agent_scripts: Mutex::new(HashMap::new()),
            agent_seen: Mutex::new(Vec::new()),
            caps: Mutex::new(default_mock_caps()),
        }
    }

    pub fn set_caps(&self, caps: ProviderCaps) {
        *self.caps.lock().unwrap() = caps;
    }

    pub fn from_fixture_dir(id: impl Into<String>, dir: impl Into<PathBuf>) -> Self {
        Self {
            fixture_dir: Some(dir.into()),
            ..Self::new(id)
        }
    }

    pub fn push_response(&self, prompt_name: impl Into<String>, resp: DecisionResponse) {
        self.by_prompt
            .lock()
            .unwrap()
            .entry(prompt_name.into())
            .or_default()
            .push_back(resp);
    }

    pub fn set_sticky_response(&self, prompt_name: impl Into<String>, resp: DecisionResponse) {
        let name = prompt_name.into();
        self.by_prompt.lock().unwrap().remove(&name);
        self.sticky_by_prompt.lock().unwrap().insert(name, resp);
    }

    /// Queue every response except the last. The last stays sticky and repeats.
    pub fn set_sequenced_responses(
        &self,
        prompt_name: impl Into<String>,
        resps: Vec<DecisionResponse>,
    ) {
        let name = prompt_name.into();
        let (queued, sticky) = match resps.split_last() {
            Some((last, rest)) => (rest.to_vec(), Some(last.clone())),
            None => (Vec::new(), None),
        };
        self.by_prompt
            .lock()
            .unwrap()
            .insert(name.clone(), VecDeque::from(queued));
        match sticky {
            Some(resp) => {
                self.sticky_by_prompt.lock().unwrap().insert(name, resp);
            }
            None => {
                self.sticky_by_prompt.lock().unwrap().remove(&name);
            }
        }
    }

    pub fn clear_responses(&self) {
        self.by_prompt.lock().unwrap().clear();
        self.sticky_by_prompt.lock().unwrap().clear();
    }

    /// Replace the scripted agent turns for `prompt_name`. Each `complete` consumes one turn.
    pub fn set_agent_script(&self, prompt_name: impl Into<String>, turns: Vec<AgentTurn>) {
        self.set_agent_script_steps(
            prompt_name,
            turns.into_iter().map(AgentScriptStep::Turn).collect(),
        );
    }

    pub fn set_agent_script_steps(
        &self,
        prompt_name: impl Into<String>,
        steps: Vec<AgentScriptStep>,
    ) {
        self.agent_scripts
            .lock()
            .unwrap()
            .insert(prompt_name.into(), steps.into());
    }

    pub fn clear_agent_scripts(&self) {
        self.agent_scripts.lock().unwrap().clear();
        self.agent_seen.lock().unwrap().clear();
    }

    /// Transcripts passed to [`AgentBackend::complete`], oldest first.
    pub fn agent_requests(&self) -> Vec<AgentCompletion> {
        self.agent_seen.lock().unwrap().clone()
    }

    pub fn simple_response(
        model: impl Into<String>,
        answers: IndexMap<String, Answer>,
    ) -> DecisionResponse {
        DecisionResponse {
            answers,
            usage: Usage::default(),
            model: model.into(),
            raw: Value::Null,
        }
    }

    fn lookup_fixture(
        &self,
        req: &DecisionRequest,
    ) -> Result<Option<DecisionResponse>, ProviderError> {
        let Some(dir) = &self.fixture_dir else {
            return Ok(None);
        };
        let fixture_err = |message: String| ProviderError::Fixture {
            prompt: req.prompt_name.clone(),
            message,
        };
        if !dir.exists() {
            return Err(fixture_err(format!(
                "fixture directory `{}` does not exist",
                dir.display()
            )));
        }

        let exact_file = dir.join(fixture_filename(&req.prompt_name, &req.fixture_key_hash));
        if exact_file.exists() {
            let text = std::fs::read_to_string(&exact_file).map_err(|e| {
                fixture_err(format!(
                    "failed to read fixture {}: {e}",
                    exact_file.display()
                ))
            })?;
            let rec: RecordedFixture = serde_json::from_str(&text).map_err(|e| {
                fixture_err(format!(
                    "invalid fixture JSON {}: {e}",
                    exact_file.display()
                ))
            })?;
            return Ok(Some(rec.into_response()));
        }

        let mut stale_files = Vec::new();
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|s| s.to_str()) != Some("json") {
                    continue;
                }
                if let Ok(text) = std::fs::read_to_string(&path)
                    && let Ok(rec) = serde_json::from_str::<RecordedFixture>(&text)
                    && rec.prompt_name == req.prompt_name
                {
                    if rec.fixture_key_hash == req.fixture_key_hash {
                        return Ok(Some(rec.into_response()));
                    }
                    stale_files.push(format!(
                        "{} (recorded hash {}, prompt hash {})",
                        path.file_name().unwrap_or_default().to_string_lossy(),
                        rec.fixture_key_hash,
                        rec.prompt_hash
                    ));
                }
            }
        }

        if !stale_files.is_empty() {
            return Err(fixture_err(format!(
                "stale fixture for prompt `{}` (expected key hash {}, prompt hash {}); found: {}. Re-record with --record-judge.",
                req.prompt_name,
                req.fixture_key_hash,
                req.prompt_hash,
                stale_files.join(", ")
            )));
        }

        Err(fixture_err(format!(
            "no recorded fixture found in `{}` for prompt `{}` (expected {})",
            dir.display(),
            req.prompt_name,
            exact_file.file_name().unwrap_or_default().to_string_lossy()
        )))
    }
}

pub fn fixture_filename(prompt_name: &str, fixture_key_hash: &str) -> String {
    let safe_name: String = prompt_name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let short = &fixture_key_hash[..fixture_key_hash.len().min(16)];
    format!("{safe_name}-{short}.json")
}

#[async_trait]
impl DecisionProvider for MockProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn capabilities(&self) -> ProviderCaps {
        *self.caps.lock().unwrap()
    }

    fn as_agent(&self) -> Option<&dyn AgentBackend> {
        Some(self)
    }

    async fn decide(
        &self,
        req: DecisionRequest,
        _cx: &CallContext,
    ) -> Result<DecisionResponse, ProviderError> {
        if let Some(resp) = self
            .by_prompt
            .lock()
            .unwrap()
            .get_mut(&req.prompt_name)
            .and_then(VecDeque::pop_front)
        {
            return Ok(resp);
        }
        if let Some(resp) = self.sticky_by_prompt.lock().unwrap().get(&req.prompt_name) {
            return Ok(resp.clone());
        }
        if let Some(resp) = self.lookup_fixture(&req)? {
            return Ok(resp);
        }

        Err(ProviderError::Fixture {
            prompt: req.prompt_name,
            message: "no mock response registered for prompt".into(),
        })
    }
}

#[async_trait]
impl AgentBackend for MockProvider {
    fn id(&self) -> &str {
        &self.id
    }

    async fn complete(
        &self,
        req: AgentCompletion,
        _cx: &CallContext,
    ) -> Result<AgentTurn, ProviderError> {
        self.agent_seen.lock().unwrap().push(req.clone());
        match self
            .agent_scripts
            .lock()
            .unwrap()
            .get_mut(&req.prompt_name)
            .and_then(VecDeque::pop_front)
        {
            Some(AgentScriptStep::Turn(turn)) => Ok(turn),
            Some(AgentScriptStep::Error(message)) => Err(ProviderError::Fixture {
                prompt: req.prompt_name,
                message,
            }),
            None => Err(ProviderError::Fixture {
                prompt: req.prompt_name,
                message: "no agent script registered for prompt".into(),
            }),
        }
    }
}

#[derive(Debug, Clone)]
pub enum AgentScriptStep {
    Turn(AgentTurn),
    Error(String),
}

/// Wraps a provider to record each request/response as a fixture file on disk.
pub struct RecordingProvider {
    inner: Arc<dyn DecisionProvider>,
    output_dir: PathBuf,
}

impl RecordingProvider {
    pub fn new(inner: Arc<dyn DecisionProvider>, output_dir: impl Into<PathBuf>) -> Self {
        Self {
            inner,
            output_dir: output_dir.into(),
        }
    }

    pub fn write_fixture(
        dir: &Path,
        req: &DecisionRequest,
        resp: &DecisionResponse,
    ) -> Result<PathBuf, ProviderError> {
        let fixture_err = |message: String| ProviderError::Fixture {
            prompt: req.prompt_name.clone(),
            message,
        };
        std::fs::create_dir_all(dir).map_err(|e| {
            fixture_err(format!(
                "failed to create fixture dir {}: {e}",
                dir.display()
            ))
        })?;
        let path = dir.join(fixture_filename(&req.prompt_name, &req.fixture_key_hash));
        let rec = RecordedFixture {
            prompt_name: req.prompt_name.clone(),
            prompt_hash: req.prompt_hash.clone(),
            fixture_key_hash: req.fixture_key_hash.clone(),
            inputs: req.sanitized_inputs.clone(),
            model: resp.model.clone(),
            answers: resp.answers.clone(),
            usage: resp.usage.clone(),
        };
        let json = serde_json::to_string_pretty(&rec).map_err(|e| fixture_err(e.to_string()))?;
        std::fs::write(&path, json)
            .map_err(|e| fixture_err(format!("failed to write fixture {}: {e}", path.display())))?;
        Ok(path)
    }
}

#[async_trait]
impl DecisionProvider for RecordingProvider {
    fn id(&self) -> &str {
        self.inner.id()
    }

    fn capabilities(&self) -> ProviderCaps {
        self.inner.capabilities()
    }

    fn base_url(&self) -> Option<&str> {
        self.inner.base_url()
    }

    fn as_agent(&self) -> Option<&dyn AgentBackend> {
        self.inner.as_agent()
    }

    async fn resolved_capabilities(&self) -> ProviderCaps {
        self.inner.resolved_capabilities().await
    }

    async fn decide(
        &self,
        req: DecisionRequest,
        cx: &CallContext,
    ) -> Result<DecisionResponse, ProviderError> {
        let resp = self.inner.decide(req.clone(), cx).await?;
        Self::write_fixture(&self.output_dir, &req, &resp)?;
        Ok(resp)
    }
}
