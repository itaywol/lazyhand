use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use indexmap::IndexMap;
use lazyhand_format::{Question, WorkflowPackage, Workspace};
use lazyhand_policy::{ApprovalOutcome, ApprovalScript, InputStatus, ScriptRule, ScriptedChannel};
use lazyhand_providers::{
    AgentMessage, AgentRole, AgentScriptStep, AgentToolCall, AgentTurn, Answer, MockProvider,
    ProviderRegistry, TurnFinish, Usage,
};
use lazyhand_secrets::SecretProvider;
use mlua::chunk::ChunkMode;
use mlua::{Function, Lua, LuaSerdeExt, Table, Value as LuaValue};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::capabilities::{TestMockState, WorkflowStub};
use crate::engine::{RunMode, RunOptions, RunStatus, Runtime};
use crate::error::RuntimeError;
use crate::strict::apply_strict_mode;
use crate::stubs::{HttpStub, ShellStub};

pub const LAZYHAND_TEST_LUA: &str = include_str!("../lua/lazyhand/test.lua");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LuaTestCaseResult {
    pub file: String,
    pub name: String,
    pub passed: bool,
    pub error: Option<String>,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LuaTestSuiteResult {
    pub cases: Vec<LuaTestCaseResult>,
}

impl LuaTestSuiteResult {
    pub fn passed_count(&self) -> usize {
        self.cases.iter().filter(|c| c.passed).count()
    }

    pub fn failed_count(&self) -> usize {
        self.cases.iter().filter(|c| !c.passed).count()
    }

    pub fn all_passed(&self) -> bool {
        self.cases.iter().all(|c| c.passed)
    }
}

struct TestWorkflowState {
    mocks: Arc<TestMockState>,
    judge_mock: Arc<MockProvider>,
    approval_script: Arc<Mutex<ApprovalScript>>,
    last_sandbox_dir: Arc<Mutex<Option<tempfile::TempDir>>>,
}

impl TestWorkflowState {
    fn new() -> Self {
        Self {
            mocks: Arc::new(TestMockState::default()),
            judge_mock: Arc::new(MockProvider::new("test-mock")),
            approval_script: Arc::new(Mutex::new(ApprovalScript::default())),
            last_sandbox_dir: Arc::new(Mutex::new(None)),
        }
    }

    fn reset_case(&self) {
        self.mocks.inputs.lock().unwrap().clear();
        self.mocks.shell_mocks.lock().unwrap().clear();
        self.mocks.http_mocks.lock().unwrap().clear();
        self.mocks.workflow_mocks.lock().unwrap().clear();
        self.mocks.mcp_tools.lock().unwrap().clear();
        self.mocks.mcp_calls.lock().unwrap().clear();
        *self.mocks.introspect.lock().unwrap() = crate::capabilities::IntrospectMock::default();
        *self.mocks.drafts.lock().unwrap() = crate::capabilities::DraftsMock::default();
        self.judge_mock.clear_agent_scripts();
        self.judge_mock.clear_responses();
        self.mocks.reset_calls();
        self.mocks.reset_allow_real();
        *self.approval_script.lock().unwrap() = ApprovalScript::default();
    }
}

/// Execute all `tests/*.test.lua` suites in a workflow package with mocked capabilities.
pub async fn run_lua_tests(
    pkg: &WorkflowPackage,
    secrets: Arc<dyn SecretProvider>,
) -> Result<LuaTestSuiteResult, RuntimeError> {
    let mut suite = LuaTestSuiteResult::default();
    for test_file in &pkg.test_files {
        let test_src = std::fs::read_to_string(test_file)?;
        let file_results =
            run_single_test_file(pkg, test_file.as_str(), &test_src, Arc::clone(&secrets)).await?;
        suite.cases.extend(file_results);
    }
    Ok(suite)
}

async fn run_single_test_file(
    pkg: &WorkflowPackage,
    test_file: &str,
    test_src: &str,
    secrets: Arc<dyn SecretProvider>,
) -> Result<Vec<LuaTestCaseResult>, RuntimeError> {
    let lua = Lua::new();
    apply_strict_mode(&lua, pkg.root.as_std_path(), None)?;
    crate::capabilities::register_json(&lua)?;
    preload_test_module(&lua)?;

    let state = TestWorkflowState::new();
    register_mock_bridges(&lua, pkg, &state)?;
    register_fs_bridges(&lua, pkg, &state)?;
    register_run_bridge(&lua, pkg, &state, secrets)?;

    lua.load(test_src)
        .set_name(test_file)
        .set_mode(ChunkMode::Text)
        .exec()?;

    let req_fn: Function = lua.globals().get("require")?;
    let test_mod: Table = req_fn.call("lazyhand.test")?;
    let get_tests: Function = test_mod.get("_get_tests")?;
    let tests_tbl: Table = get_tests.call(())?;

    let cases: Vec<(String, Function)> = {
        let mut out = Vec::new();
        for entry in tests_tbl.sequence_values::<Table>() {
            let entry = entry?;
            out.push((entry.get("name")?, entry.get("fn")?));
        }
        out
    };

    let mut results = Vec::new();
    for (name, func) in cases {
        state.reset_case();

        let started = std::time::Instant::now();
        let outcome = func.call_async::<()>(()).await;
        let duration_ms = started.elapsed().as_millis() as u64;

        match outcome {
            Ok(()) => results.push(LuaTestCaseResult {
                file: test_file.to_string(),
                name,
                passed: true,
                error: None,
                duration_ms,
            }),
            Err(e) => results.push(LuaTestCaseResult {
                file: test_file.to_string(),
                name,
                passed: false,
                error: Some(e.to_string()),
                duration_ms,
            }),
        }
    }

    Ok(results)
}

fn preload_test_module(lua: &Lua) -> mlua::Result<()> {
    let pkg_tbl: Table = lua.globals().get("package")?;
    let preload: Table = pkg_tbl.get("preload")?;
    let loader = lua
        .load(LAZYHAND_TEST_LUA)
        .set_name("lazyhand/test.lua")
        .set_mode(ChunkMode::Text)
        .into_function()?;
    preload.set("lazyhand.test", loader)
}

fn register_mock_bridges(
    lua: &Lua,
    pkg: &WorkflowPackage,
    state: &TestWorkflowState,
) -> mlua::Result<()> {
    let m = Arc::clone(&state.mocks);
    lua.globals().set(
        "__lh_test_mock_shell",
        lua.create_function(move |_, (matcher, result): (Table, Table)| {
            let program: String = matcher.get("program")?;
            let args: Option<Vec<String>> = matcher.get("args")?;
            let exit_code: i32 = result.get::<Option<i32>>("exit_code")?.unwrap_or(0);
            let stdout: String = result.get::<Option<String>>("stdout")?.unwrap_or_default();
            let stderr: String = result.get::<Option<String>>("stderr")?.unwrap_or_default();
            m.shell_mocks.lock().unwrap().push(ShellStub {
                program,
                args,
                exit_code,
                stdout,
                stderr,
            });
            Ok(())
        })?,
    )?;

    let m = Arc::clone(&state.mocks);
    lua.globals().set(
        "__lh_test_mock_http",
        lua.create_function(move |_, (matcher, result): (Table, Table)| {
            let method: Option<String> = matcher.get("method")?;
            let url_contains: Option<String> = matcher.get("url")?;
            let status: u16 = result.get::<Option<u16>>("status")?.unwrap_or(200);
            let headers: HashMap<String, String> = result
                .get::<Option<HashMap<String, String>>>("headers")?
                .unwrap_or_default();
            let body: String = result.get::<Option<String>>("body")?.unwrap_or_default();
            m.http_mocks.lock().unwrap().push(HttpStub {
                method,
                url_contains,
                status,
                headers,
                body,
            });
            Ok(())
        })?,
    )?;

    let jm = Arc::clone(&state.judge_mock);
    let prompts = pkg.prompts.clone();
    lua.globals().set(
        "__lh_test_mock_judge",
        lua.create_function(move |lua, (prompt_name, answers_tbl): (String, Table)| {
            let tpl = prompts.get(&prompt_name);
            if is_answer_list(&answers_tbl)? {
                let mut responses = Vec::new();
                for entry in answers_tbl.sequence_values::<Table>() {
                    let entry = entry?;
                    let answers = parse_answer_map(lua, &prompt_name, tpl, &entry)?;
                    responses.push(MockProvider::simple_response("mock-test", answers));
                }
                jm.set_sequenced_responses(prompt_name, responses);
            } else {
                let answers = parse_answer_map(lua, &prompt_name, tpl, &answers_tbl)?;
                jm.set_sticky_response(
                    prompt_name,
                    MockProvider::simple_response("mock-test", answers),
                );
            }
            Ok(())
        })?,
    )?;

    let m = Arc::clone(&state.mocks);
    lua.globals().set(
        "__lh_test_mock_introspect",
        lua.create_function(move |lua, script: Table| {
            let run = optional_json(lua, &script, "run")?;
            let spec = optional_json(lua, &script, "spec")?;
            let workspace = optional_json(lua, &script, "workspace")?;
            let policy = optional_json(lua, &script, "policy")?;
            *m.introspect.lock().unwrap() = crate::capabilities::IntrospectMock {
                run,
                spec,
                workspace,
                policy,
            };
            Ok(())
        })?,
    )?;

    let m = Arc::clone(&state.mocks);
    lua.globals().set(
        "__lh_test_mock_drafts",
        lua.create_function(move |lua, script: Table| {
            let check = optional_json_list(lua, &script, "check")?;
            let test = optional_json_list(lua, &script, "test")?;
            *m.drafts.lock().unwrap() = crate::capabilities::DraftsMock { check, test };
            Ok(())
        })?,
    )?;

    let jm = Arc::clone(&state.judge_mock);
    let agent_prompts = pkg.prompts.clone();
    lua.globals().set(
        "__lh_test_mock_agent",
        lua.create_function(move |lua, (prompt_name, script): (String, Table)| {
            if !agent_prompts.contains_key(&prompt_name) {
                return Err(mlua::Error::RuntimeError(format!(
                    "t.mock.agent(`{prompt_name}`): unknown prompt `{prompt_name}`"
                )));
            }
            let steps = parse_agent_turns(lua, &prompt_name, &script)?;
            jm.set_agent_script_steps(prompt_name, steps);
            Ok(())
        })?,
    )?;

    let m = Arc::clone(&state.mocks);
    lua.globals().set(
        "__lh_test_mock_allow_real",
        lua.create_function(move |_, (cap, enabled): (String, Option<bool>)| {
            if cap != "shell" && cap != "http" {
                return Err(mlua::Error::RuntimeError(format!(
                    "t.mock.allow_real cap must be \"shell\" or \"http\", got `{cap}`"
                )));
            }
            m.set_allow_real(&cap, enabled.unwrap_or(true));
            Ok(())
        })?,
    )?;

    let m = Arc::clone(&state.mocks);
    lua.globals().set(
        "__lh_test_mock_mcp",
        lua.create_function(move |lua, script: Table| {
            let tools = script.get::<Option<Table>>("tools")?;
            let calls = script.get::<Option<Table>>("calls")?;
            if let Some(tools) = tools {
                for tool in tools.sequence_values::<Table>() {
                    let tool = tool?;
                    let input_schema = match tool.get::<LuaValue>("input_schema")? {
                        LuaValue::Nil => JsonValue::Object(serde_json::Map::new()),
                        other => lua.from_value(other)?,
                    };
                    m.mcp_tools
                        .lock()
                        .unwrap()
                        .push(crate::capabilities::mcp::McpToolFixture {
                            server: tool.get("server")?,
                            name: tool.get("name")?,
                            description: tool
                                .get::<Option<String>>("description")?
                                .unwrap_or_default(),
                            input_schema,
                        });
                }
            }
            if let Some(calls) = calls {
                for call in calls.sequence_values::<Table>() {
                    let call = call?;
                    let result = match call.get::<LuaValue>("result")? {
                        LuaValue::Nil => None,
                        other => Some(lua.from_value(other)?),
                    };
                    let error = call.get::<Option<Table>>("error")?;
                    let (error_code, error_message) = if let Some(error) = error {
                        (
                            error.get::<Option<i64>>("code")?,
                            error.get::<Option<String>>("message")?,
                        )
                    } else {
                        (None, None)
                    };
                    m.mcp_calls
                        .lock()
                        .unwrap()
                        .push(crate::capabilities::mcp::McpCallFixture {
                            server: call.get("server")?,
                            tool: call.get("tool")?,
                            result,
                            error_code,
                            error_message,
                            used: false,
                        });
                }
            }
            Ok(())
        })?,
    )?;

    let m = Arc::clone(&state.mocks);
    lua.globals().set(
        "__lh_test_mock_workflow",
        lua.create_function(move |lua, (matcher, result): (Table, Table)| {
            let target: Option<String> = matcher.get("target")?;
            let result: JsonValue = lua.from_value(LuaValue::Table(result))?;
            m.workflow_mocks
                .lock()
                .unwrap()
                .push(WorkflowStub { target, result });
            Ok(())
        })?,
    )?;

    let m = Arc::clone(&state.mocks);
    lua.globals().set(
        "__lh_test_mock_plan",
        lua.create_function(move |lua, value: LuaValue| {
            let answers = match lua.from_value::<JsonValue>(value)? {
                JsonValue::Array(answers) => answers,
                one => vec![one],
            };
            m.plans.lock().unwrap().extend(answers);
            Ok(())
        })?,
    )?;

    let m = Arc::clone(&state.mocks);
    lua.globals().set(
        "__lh_test_mock_input",
        lua.create_function(move |lua, value: LuaValue| {
            let answers = match lua.from_value::<JsonValue>(value)? {
                JsonValue::Array(answers) => answers,
                one => vec![one],
            };
            let inputs = answers
                .into_iter()
                .map(mock_input)
                .collect::<mlua::Result<Vec<_>>>()?;
            m.inputs.lock().unwrap().extend(inputs);
            Ok(())
        })?,
    )?;

    let app = Arc::clone(&state.approval_script);
    lua.globals().set(
        "__lh_test_mock_approvals",
        lua.create_function(move |_, tbl: Table| {
            let mut default_outcome = ApprovalOutcome::Denied;
            let mut rules = Vec::new();
            for pair in tbl.pairs::<String, String>() {
                let (k, v) = pair?;
                let outcome = parse_outcome(&v)?;
                if k == "default" {
                    default_outcome = outcome;
                } else {
                    rules.push(ScriptRule {
                        action: k,
                        target_glob: None,
                        outcome,
                    });
                }
            }
            *app.lock().unwrap() = ApprovalScript {
                default: default_outcome,
                rules,
            };
            Ok(())
        })?,
    )?;

    Ok(())
}

fn mock_input(mut answer: JsonValue) -> mlua::Result<(InputStatus, JsonValue)> {
    let status = if let Some(obj) = answer.as_object_mut() {
        let status = obj
            .remove("status")
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| mlua::Error::runtime("t.mock.input: invalid status"))?;
        answer = obj.remove("value").unwrap_or_default();
        status.unwrap_or(InputStatus::Answered)
    } else {
        InputStatus::Answered
    };
    if status == InputStatus::Answered && !answer.is_string() && !answer.is_boolean() {
        return Err(mlua::Error::runtime(
            "t.mock.input: expected a string or boolean answer",
        ));
    }
    Ok((status, answer))
}

fn resolve_sandbox_path(base: &Path, rel: &str) -> PathBuf {
    let rel = lazyhand_policy::strip_workflow_prefix(rel).unwrap_or(rel);
    let p = Path::new(rel);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        base.join(p)
    }
}

fn register_fs_bridges(
    lua: &Lua,
    pkg: &WorkflowPackage,
    state: &TestWorkflowState,
) -> mlua::Result<()> {
    let fixtures_root = pkg.root.as_std_path().join("tests").join("fixtures");
    lua.globals().set(
        "__lh_test_fixture",
        lua.create_function(move |_, rel: String| {
            let p = fixtures_root.join(&rel);
            std::fs::read_to_string(&p).map_err(|e| {
                mlua::Error::RuntimeError(format!(
                    "failed to read test fixture `{}`: {e}",
                    p.display()
                ))
            })
        })?,
    )?;

    let sb = Arc::clone(&state.last_sandbox_dir);
    lua.globals().set(
        "__lh_test_fs_read",
        lua.create_function(move |_, rel: String| {
            let guard = sb.lock().unwrap();
            let base = guard
                .as_ref()
                .map(|d| d.path())
                .ok_or_else(|| mlua::Error::RuntimeError("t.fs.read called before t.run".into()))?;
            let target = resolve_sandbox_path(base, &rel);
            std::fs::read_to_string(&target).map_err(|e| {
                mlua::Error::RuntimeError(format!("t.fs.read(`{}`) failed: {e}", target.display()))
            })
        })?,
    )?;

    let sb = Arc::clone(&state.last_sandbox_dir);
    lua.globals().set(
        "__lh_test_fs_exists",
        lua.create_function(move |_, rel: String| {
            let guard = sb.lock().unwrap();
            Ok(guard
                .as_ref()
                .is_some_and(|dir| resolve_sandbox_path(dir.path(), &rel).exists()))
        })?,
    )?;

    Ok(())
}

fn register_run_bridge(
    lua: &Lua,
    pkg: &WorkflowPackage,
    state: &TestWorkflowState,
    secrets: Arc<dyn SecretProvider>,
) -> mlua::Result<()> {
    let pkg_clone = pkg.clone();
    let m_clone = Arc::clone(&state.mocks);
    let jm_clone = Arc::clone(&state.judge_mock);
    let app_clone = Arc::clone(&state.approval_script);
    let sb_clone = Arc::clone(&state.last_sandbox_dir);

    lua.globals().set(
        "__lh_test_run",
        lua.create_async_function(move |lua, inputs_tbl: Table| {
            let pkg_clone = pkg_clone.clone();
            let m_clone = Arc::clone(&m_clone);
            let jm_clone = Arc::clone(&jm_clone);
            let app_clone = Arc::clone(&app_clone);
            let sec_clone = Arc::clone(&secrets);
            let sb_clone = Arc::clone(&sb_clone);
            async move {
                m_clone.reset_calls();
                let inputs_json: JsonValue = lua.from_value(LuaValue::Table(inputs_tbl))?;
                let mut inputs = IndexMap::new();
                if let Some(obj) = inputs_json.as_object() {
                    for (k, v) in obj {
                        inputs.insert(k.clone(), v.clone());
                    }
                }

                let sandbox = prepare_test_sandbox(pkg_clone.root.as_std_path())
                    .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                let sandbox_path = sandbox.path().to_path_buf();

                let mut reg = ProviderRegistry::new();
                for alias in &pkg_clone.manifest.providers.allow {
                    reg.register(alias.clone(), Arc::clone(&jm_clone) as _);
                }
                if let Some(def) = &pkg_clone.manifest.providers.default {
                    reg.register(def.clone(), Arc::clone(&jm_clone) as _);
                }
                reg.register("ollama", Arc::clone(&jm_clone) as _);
                reg.register("mock", Arc::clone(&jm_clone) as _);

                let script = app_clone.lock().unwrap().clone();
                let channel = Arc::new(
                    ScriptedChannel::from_script(script)
                        .map_err(mlua::Error::RuntimeError)?
                        .with_inputs(m_clone.inputs.lock().unwrap().clone()),
                );

                let rt = Runtime::new(reg, sec_clone);
                let run_res = rt
                    .run(
                        &pkg_clone,
                        RunOptions {
                            inputs,
                            mode: RunMode::Test,
                            approval_channel: Some(channel),
                            test_mocks: Some(Arc::clone(&m_clone)),
                            workspace: Workspace::discover(&sandbox_path),
                            work_base_override: Some(sandbox_path),
                            ..Default::default()
                        },
                    )
                    .await
                    .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;

                *sb_clone.lock().unwrap() = Some(sandbox);

                let calls = m_clone.calls.lock().unwrap().clone();
                let history = m_clone.history.lock().unwrap().clone();
                let res_tbl = lua.create_table()?;
                res_tbl.set("outputs", lua.to_value(&run_res.outputs)?)?;
                res_tbl.set("calls", lua.to_value(&calls)?)?;
                res_tbl.set("trace", lua.to_value(&run_res.spans)?)?;
                res_tbl.set("checks", lua.to_value(&run_res.checks)?)?;
                res_tbl.set("history", lua.to_value(&history)?)?;
                if run_res.status == RunStatus::Error {
                    res_tbl.set("failed", true)?;
                    res_tbl.set(
                        "error",
                        run_res
                            .error
                            .clone()
                            .unwrap_or_else(|| "workflow failed".into()),
                    )?;
                }
                Ok(res_tbl)
            }
        })?,
    )
}

fn optional_json(lua: &Lua, script: &Table, key: &str) -> mlua::Result<Option<JsonValue>> {
    match script.get::<LuaValue>(key)? {
        LuaValue::Nil => Ok(None),
        other => Ok(Some(lua.from_value(other)?)),
    }
}

fn optional_json_list(lua: &Lua, script: &Table, key: &str) -> mlua::Result<Vec<JsonValue>> {
    match optional_json(lua, script, key)? {
        None => Ok(Vec::new()),
        Some(JsonValue::Array(items)) => Ok(items),
        Some(single) => Ok(vec![single]),
    }
}

fn is_answer_list(tbl: &Table) -> mlua::Result<bool> {
    let len = tbl.raw_len();
    if len == 0 {
        return Ok(false);
    }
    let mut count = 0usize;
    for pair in tbl.pairs::<LuaValue, LuaValue>() {
        let (key, _) = pair?;
        match key {
            LuaValue::Integer(i) if i >= 1 && i as usize <= len => count += 1,
            _ => return Ok(false),
        }
    }
    Ok(count == len)
}

fn parse_answer_map(
    lua: &Lua,
    prompt_name: &str,
    tpl: Option<&lazyhand_format::PromptTemplate>,
    answers_tbl: &Table,
) -> mlua::Result<IndexMap<String, Answer>> {
    let mut answers = IndexMap::new();
    for pair in answers_tbl.pairs::<String, Table>() {
        let (qname, atbl) = pair?;
        if let Some(tpl) = tpl
            && !tpl.meta.questions.contains_key(&qname)
        {
            return Err(mlua::Error::RuntimeError(format!(
                "t.mock.judge(`{prompt_name}`): unknown question `{qname}`"
            )));
        }
        let val: JsonValue = lua.from_value(atbl.get::<LuaValue>("value")?)?;
        let prob: Option<f64> = atbl.get("probability")?;
        let probs_val: LuaValue = atbl.get("probabilities")?;

        let q_type = tpl.and_then(|t| t.meta.questions.get(&qname));
        let ans = match (q_type, &val) {
            (Some(Question::Noul { .. }), JsonValue::Bool(b)) | (None, JsonValue::Bool(b)) => {
                Answer::Noul {
                    value: *b,
                    probability: prob,
                }
            }
            (Some(Question::Noul { .. }), other) => {
                return Err(mlua::Error::RuntimeError(format!(
                    "t.mock.judge(`{prompt_name}`): noul question `{qname}` requires a boolean `value` (use `true` or `false`, got {other})"
                )));
            }
            (Some(Question::Score { .. }), _) | (None, JsonValue::Number(_)) => {
                let probs: Option<Vec<f64>> = match probs_val {
                    LuaValue::Nil => None,
                    v => lua.from_value(v).ok(),
                };
                Answer::Score {
                    value: val.as_f64().unwrap_or(0.0),
                    probabilities: probs,
                }
            }
            _ => {
                let probs: Option<IndexMap<String, f64>> = match probs_val {
                    LuaValue::Nil => None,
                    v => lua.from_value(v).ok(),
                };
                Answer::Choice {
                    value: val
                        .as_str()
                        .map(String::from)
                        .unwrap_or_else(|| val.to_string()),
                    probabilities: probs,
                }
            }
        };
        answers.insert(qname, ans);
    }
    Ok(answers)
}

fn parse_agent_turns(
    lua: &Lua,
    prompt_name: &str,
    script: &Table,
) -> mlua::Result<Vec<AgentScriptStep>> {
    let Some(turns_tbl) = script.get::<Option<Table>>("turns")? else {
        return Ok(Vec::new());
    };
    let mut turns = Vec::new();
    for entry in turns_tbl.sequence_values::<Table>() {
        let entry = entry?;
        if let Some(message) = entry.get::<Option<String>>("error")? {
            turns.push(AgentScriptStep::Error(message));
            continue;
        }
        let content = match entry.get::<LuaValue>("content")? {
            LuaValue::Nil => String::new(),
            LuaValue::String(text) => text.to_str()?.to_string(),
            other => {
                let value: JsonValue = lua.from_value(other)?;
                serde_json::to_string(&value).unwrap_or_else(|_| value.to_string())
            }
        };
        let mut tool_calls = Vec::new();
        if let Some(calls) = entry.get::<Option<Table>>("tool_calls")? {
            for (index, call) in calls.sequence_values::<Table>().enumerate() {
                let call = call?;
                let name: String = call.get("name")?;
                let arguments = match call.get::<LuaValue>("arguments")? {
                    LuaValue::Nil => JsonValue::Object(serde_json::Map::new()),
                    other => lua.from_value(other)?,
                };
                let id = call
                    .get::<Option<String>>("id")?
                    .unwrap_or_else(|| format!("call_{}", index + 1));
                tool_calls.push(AgentToolCall {
                    id,
                    name,
                    arguments,
                });
            }
        }
        let usage_tbl = entry.get::<Option<Table>>("usage")?;
        let input_tokens = usage_tbl
            .as_ref()
            .and_then(|tbl| tbl.get::<Option<u64>>("input_tokens").ok())
            .flatten()
            .unwrap_or(1);
        let output_tokens = usage_tbl
            .as_ref()
            .and_then(|tbl| tbl.get::<Option<u64>>("output_tokens").ok())
            .flatten()
            .unwrap_or(1);
        let finish = match entry.get::<Option<String>>("finish")?.as_deref() {
            None if tool_calls.is_empty() => TurnFinish::Stop,
            None => TurnFinish::ToolCalls,
            Some("stop") => TurnFinish::Stop,
            Some("length") => TurnFinish::Length,
            Some(other) => {
                return Err(mlua::Error::RuntimeError(format!(
                    "t.mock.agent(`{prompt_name}`): finish must be \"stop\" or \"length\", got `{other}`"
                )));
            }
        };
        turns.push(AgentScriptStep::Turn(AgentTurn {
            message: AgentMessage {
                role: AgentRole::Assistant,
                content,
                name: None,
                tool_call_id: None,
                tool_calls,
            },
            finish,
            usage: Usage {
                input_tokens: Some(input_tokens),
                output_tokens: Some(output_tokens),
                reasoning_tokens: usage_tbl
                    .as_ref()
                    .and_then(|tbl| tbl.get("reasoning_tokens").ok()),
                cost: usage_tbl.as_ref().and_then(|tbl| tbl.get("cost").ok()),
            },
            model: "mock-agent".into(),
            reasoning: None,
        }));
    }
    Ok(turns)
}

fn parse_outcome(s: &str) -> mlua::Result<ApprovalOutcome> {
    match s.to_ascii_lowercase().as_str() {
        "approved" | "allow" => Ok(ApprovalOutcome::Approved),
        "denied" | "deny" => Ok(ApprovalOutcome::Denied),
        "timeout" => Ok(ApprovalOutcome::Timeout),
        "unavailable" => Ok(ApprovalOutcome::Unavailable),
        other => Err(mlua::Error::RuntimeError(format!(
            "unknown approval outcome `{other}`"
        ))),
    }
}

/// Isolate `./work` in a temp directory with a clean copy of workflow entries so
/// relative `./` paths resolve inside the sandbox and never mutate source files.
fn prepare_test_sandbox(workflow_root: &Path) -> std::io::Result<tempfile::TempDir> {
    let tmp = tempfile::tempdir()?;
    std::fs::create_dir_all(tmp.path().join("work"))?;
    copy_sandbox_dir(workflow_root, tmp.path(), true)?;
    if let Some(workspace) = lazyhand_format::Workspace::discover(workflow_root) {
        let workspace_root = workspace.root.as_std_path();
        if workspace_root != workflow_root {
            let toml = workspace.toml_path();
            if toml.is_file() {
                std::fs::copy(&toml, tmp.path().join("lazyhand.toml"))?;
            }
        }
    }
    Ok(tmp)
}

fn copy_sandbox_dir(src_dir: &Path, dst_dir: &Path, is_root: bool) -> std::io::Result<()> {
    for entry in std::fs::read_dir(src_dir)? {
        let entry = entry?;
        let fname = entry.file_name();
        if (is_root
            && (fname == "work" || fname == ".lazyhand" || fname == "runs" || fname == "_drafts"))
            || fname == ".git"
            || fname == "target"
            || fname == "node_modules"
        {
            continue;
        }
        let src = entry.path();
        let dst = dst_dir.join(&fname);
        let meta = std::fs::metadata(&src)?;
        if meta.is_dir() {
            std::fs::create_dir_all(&dst)?;
            copy_sandbox_dir(&src, &dst, false)?;
        } else if meta.is_file() {
            std::fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}
