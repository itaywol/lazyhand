use crate::registry::capability_docs;

/// LuaLS typings generated from the host capability catalog and runtime return shapes.
pub fn generate_lua_typings() -> String {
    let mut out = LUA_TYPINGS
        .replace(
            "{{LUA_ERROR_KINDS}}",
            &crate::lua_api::lua_literal_union(crate::LUA_ERROR_KINDS),
        )
        .replace(
            "{{AGENT_RESULT_STOP_REASONS}}",
            &crate::lua_api::lua_literal_union(crate::AGENT_RESULT_STOP_REASONS),
        )
        .replace(
            "{{AGENT_ERROR_STOP_REASONS}}",
            &crate::lua_api::lua_literal_union(crate::AGENT_ERROR_STOP_REASONS),
        );
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

pub fn lua_typings_cover_capabilities(typings: &str) -> Vec<&'static str> {
    capability_docs()
        .iter()
        .map(|doc| doc.name)
        .filter(|name| {
            let needle = match *name {
                "judge" => "function judge(",
                "step" => "function step(",
                "input.plan" => "function input.plan(",
                "sensitive" => "function sensitive(",
                "json.null" => "json.null",
                other => other,
            };
            !typings.contains(needle) && !typings.contains(&format!("function {needle}"))
        })
        .collect()
}

const LUA_TYPINGS: &str = r#"---@meta
--- Lazyhand LuaLS type definitions for workflow authoring.

---@class LazyhandWorkflowRunOpts
---@field allow? (string|LazyhandGrant)[]
---@field timeout_sec? integer

---@class LazyhandError
---@field kind {{LUA_ERROR_KINDS}}
---@field message string
---@field target? string
---@field span_id? string
---@field run_id? string
---@field stop_reason? {{AGENT_ERROR_STOP_REASONS}}
---@field steps? AgentStep[]
---@field usage? AgentUsage
---@field artifact? any
---@field token_budget? table
---@field detail? table
---@field server? string
---@field tool? string
---@field change? string
---@field reason? string

---@class LazyhandWorkflowRunResult
---@field status "ok"|"denied"|"failed"
---@field output any
---@field run_id string
---@field checks { name: string, passed: boolean, details: any }[]
---@field error? string

---@class LazyhandWorkflow
---@field config fun(overrides: LazyhandConfigOverride)
---@field main fun(inputs: table<string, any>): table<string, any>
--- Child execution failures raise `LazyhandError` (`kind = "child_failed"`). Setup denials return a result.
---@field run fun(target: string, inputs: table<string, any>?, opts: LazyhandWorkflowRunOpts?): LazyhandWorkflowRunResult
workflow = {}

---@class LazyhandFolderLimitsOverride
---@field read? string[]
---@field write? string[]

---@class LazyhandLimitsOverride
---@field timeout? string|integer
---@field memory? string|integer
---@field folders? LazyhandFolderLimitsOverride
---@field hosts? string[]
---@field limitRuntimeHosts? boolean
---@field max_output_bytes? integer
---@field max_judge_calls? integer

---@class LazyhandProvidersOverride
---@field default? string
---@field allow? string[]

---@class LazyhandConfigOverride
---@field strict? boolean
---@field limits? LazyhandLimitsOverride
---@field providers? LazyhandProvidersOverride

---@class LazyhandFs
fs = {}

---@param path string
---@return string
--- Reads a file. Relative paths resolve from the workspace root; `workflow://` is workflow-local.
--- Raises if `path` is a directory; use `fs.list` instead.
function fs.read(path) end

---@param path string
---@param content string
---@return boolean
function fs.write(path, content) end

---@param path string
---@return string[]
function fs.list(path) end

---@param path string
---@return boolean
function fs.exists(path) end

---@class ShellRunArgs
---@field program string
---@field args? string[]
---@field cwd? string
---@field env? table<string, string|SecretRef>
---@field timeout? string|integer

---@class ShellRunResult
---@field exit_code integer
---@field stdout string
---@field stderr string

---@class LazyhandShell
shell = {}

---@param opts ShellRunArgs
---@return ShellRunResult
function shell.run(opts) end

---@class HttpRequestArgs
---@field method? string
---@field url string
---@field headers? table<string, string|SecretRef>
---@field body? string
---@field timeout? string|integer

---@class HttpResponse
---@field status integer
---@field headers table<string, string>
---@field body string

---@class LazyhandHttp
http = {}

---@param opts HttpRequestArgs
---@return HttpResponse
function http.request(opts) end

---@class LazyhandJson
json = {}

---@param value any
---@return string
function json.encode(value) end

---@param text string
---@return any
function json.decode(text) end

--- Validate `value` against a JSON Schema.
--- Returns `true`, or `false` and a list of errors. Raises when `schema` is not a valid JSON Schema.
--- `value` uses the same conversion as `json.encode`.
---@param value any
---@param schema table
---@return boolean ok
---@return string[]? errors
function json.validate(value, schema) end

---@param tbl? table
---@return any[]
function json.array(tbl) end

--- Sentinel for JSON null. `json.decode("null")` returns this value.
---@type any
json.null = nil

--- True for nil and `json.null`.
---@param value any
---@return boolean
function json.is_null(value) end

---@class JudgeArgs
---@field prompt string
---@field inputs? table<string, any>
---@field provider? string

---@class JudgeAnswer
---@field value any
---@field probability? number
---@field probabilities? table<string, number>|number[]

---@param opts JudgeArgs
---@return table<string, JudgeAnswer>
function judge(opts) end

---@alias LazyhandInputStatus "answered"|"cancelled"|"timeout"|"unavailable"
---@class LazyhandInputResult
---@field status LazyhandInputStatus
---@field value? string|boolean Present only for answered requests.

---@class LazyhandInputArgs
---@field prompt string
---@field type? "text"|"confirm"|"choice" Defaults to text.
---@field options? string[] Required for choice.
---@field default? string|boolean Must match type and choices.
---@field fallback_default? boolean Use default when the channel is unavailable.
---@field secret? boolean Mask input and redact the answer from telemetry.
---@field timeout? number|string Seconds or a duration such as "30s".

---@class LazyhandInput
input = {}

--- Ask for input, including in strict mode. Does not require or grant permission.
---@param opts LazyhandInputArgs
---@return LazyhandInputResult
function input.ask(opts) end

---@class LazyhandPlanSpec
---@field title string
---@field summary? string
---@field content string
---@field path_hint? string

---@class LazyhandPlanResult
---@field decision "accept"|"deny"
---@field content string
---@field feedback? string

--- Review a plan before drafting. Local edit/save stay in the UI.
---@param spec LazyhandPlanSpec
---@return LazyhandPlanResult
function input.plan(spec) end

---@class PermissionRequestArgs
---@field action string
---@field path? string
---@field program? string
---@field host? string
---@field provider? string
---@field prompt? string
---@field secret? string
---@field name? string
---@field reason? string
---@field details? table<string, any>
--- "once" (default) is consumed by the next matching call. "run" lasts for this run.
--- An omitted judge.call prompt matches any prompt for that provider.
---@field scope? "once"|"run"
--- Nominate this grant for end-of-run persistence when the request is approved.
---@field offer_persist? boolean

---@class LazyhandGrantWhen
---@field program? string[]
---@field dir? string[]
---@field path_within? string[]
---@field host? string[]
---@field provider? string[]
---@field secret? string[]
---@field custom_name? string[]
---@field target? string[]
---@field prompt? string[]
---@field server? string[]
---@field tool? string[]

---@class LazyhandGrant
---@field action string
---@field when? LazyhandGrantWhen
---@field duration? "once"|"ongoing"
---@field max_uses? integer

---@class PermissionRequestResult
---@field status "approved"|"denied"|"timeout"|"unavailable"

---@class LazyhandPermissions
permissions = {}

---@param opts PermissionRequestArgs
---@return PermissionRequestResult
function permissions.request(opts) end

---@class PermissionProposeOpts
---@field reason? string

--- Nominate a grant for end-of-run review. Does not grant the action.
---@param grant LazyhandGrant
---@param opts PermissionProposeOpts?
---@return { status: "proposed" }
function permissions.propose(grant, opts) end

---@class SecretRef
local SecretRef = {}

---@class LazyhandSecrets
secrets = {}

---@param name string
---@return SecretRef
function secrets.ref(name) end

---@param ref SecretRef
---@return SecretRef
function secrets.bearer(ref) end

---@class LazyhandLog
log = {}

---@param msg string
---@param fields? table<string, any>
function log.info(msg, fields) end

---@param msg string
---@param fields? table<string, any>
function log.warn(msg, fields) end

---@param msg string
---@param fields? table<string, any>
function log.error(msg, fields) end

---@param msg string
---@param fields? table<string, any>
function log.debug(msg, fields) end

---@class SensitiveValue
local SensitiveValue = {}

--- Mark a value as sensitive so logs, traces, error messages and recorded fixtures censor it.
---@param value any
---@return SensitiveValue
function sensitive(value) end

---@class LazyhandCheck
check = {}

---@param name string
---@param passed boolean
---@param details? table<string, any>
---@param severity? "info"|"warn"|"fail"
function check.record(name, passed, details, severity) end

--- Group work under a named `lazyhand.step` telemetry span.
--- Use consecutive `---` comments immediately before the call for the graph:
--- first plain line = label, remaining lines = description, `--- @group Name` = group.
--- The literal step name remains its ID.
---@generic T, I
---@param name string
---@param fn fun(): T
---@return T
---@overload fun(name: string, input: I, fn: fun(input: I): T): T
function step(name, fn) end

---@class AgentRunOpts
---@field inputs? table<string, any>
---@field context? any
--- Capability names, or grants `{ action, when }` intersected with parent grants and ask rules.
---@field allow? (string|LazyhandGrant)[]
---@field max_steps? integer
---@field max_tokens? integer
---@field max_output_tokens? integer
---@field max_context_tokens? integer
---@field timeout_ms? integer
---@field provider? string

---@class AgentStep
---@field tool string
---@field arguments table<string, any>
---@field ok boolean
---@field result any

---@class AgentUsage
---@field input_tokens integer
---@field output_tokens integer
---@field reasoning_tokens? integer Included in output_tokens.
---@field cost? number Provider-reported cost when available for every reply.

---@class AgentRunResult
---@field artifact any
---@field steps AgentStep[]
---@field turns_used integer Model replies, not tool calls.
---@field usage AgentUsage
---@field stop_reason {{AGENT_RESULT_STOP_REASONS}}
--- Redacted schema error from the last invalid reply. Present only for `invalid_output`.
---@field validation_error? string

---@class LazyhandAgent
agent = {}

--- Run a tool-calling agent over `prompts/<prompt_id>.md`. Grant the tools, not `agent.run`.
--- Success returns `AgentRunResult` with `stop_reason` `finished`, `timeout`, `cancelled`, or `invalid_output`.
--- `pcall` failures raise `LazyhandError`. Limit faults use `kind = "limit"` and `stop_reason` `max_steps` or `max_tokens`.
--- `allow` is a narrow subset of the parent policy (`fs.*`, `fs.read`, `fs.write`, `fs.list`, `fs.exists`, `shell.run`, `http.request`, `judge`, `workflow.run`, `drafts.write`, `introspect.*`, `introspect.run`, `introspect.spec`, `introspect.workspace`, `mcp.*`, `mcp.<server>`, `mcp.<server>.<tool>`), or grant objects with `when`.
--- `mcp.*` exposes only `mcp.search` and `mcp.call`, not every MCP schema.
---@param prompt_id string
---@param opts? AgentRunOpts
---@return AgentRunResult
function agent.run(prompt_id, opts) end

---@class LazyhandIntrospect
introspect = {}

--- Redacted structured trace of the current run.
---@return table
function introspect.run() end

--- Compact spec index, or one named section (`capabilities`, `capability`, `manifest`, `prompt`, `test`, `workspace`, `full`).
---@param section? "capabilities"|"capability"|"manifest"|"prompt"|"test"|"workspace"|"full"
---@param name? string Required for capability, optional for manifest, otherwise omitted.
---@return table
function introspect.spec(section, name) end

--- Promoted workflows and static graph summaries.
---@return table
function introspect.workspace() end

---@class LazyhandMcpInventoryEntry
---@field configured boolean
---@field declared boolean
---@field transport_allowed boolean
---@field tools string[] Explicit tools eligible for a call or approval, not verified live.

---@class LazyhandPlanningNotes
---@field original string
---@field vision string
---@field content string
---@field feedback_log string[]
---@field discussion string

---@class LazyhandPolicy
---@field grants table[]
---@field approvals table
---@field limits table
---@field providers table
---@field mcp table Manifest tool allowlist.
---@field run_dir string
---@field authoring boolean
---@field existing_workflow? table
---@field provider_inventory table
---@field roles table<string, string>
---@field mcp_inventory? table<string, LazyhandMcpInventoryEntry> Offline metadata for restricted top-level authoring only.
---@field planning_notes? LazyhandPlanningNotes User-selected prior plan and feedback, never approvals.

--- Effective policy and execution context.
--- Grant `introspect` or `introspect.policy`. No secret values.
---@return LazyhandPolicy
function introspect.policy() end

---@class McpCallResult
---@field content any
---@field isError? boolean
---@field kind? "mcp.drift"
---@field server? string
---@field tool? string
---@field change? string
---@field reason? string

---@class McpToolInfo
---@field server? string
---@field name string
---@field description string
---@field input_schema table

---@class LazyhandMcp
mcp = {}

--- Call an allowlisted MCP tool without a model.
---@param server string
---@param tool string
---@param args? table
---@return table
function mcp.call(server, tool, args) end

--- List allowlisted tools on one server.
---@param server string
---@return McpToolInfo[]
function mcp.list(server) end

--- Search allowlisted tools. Direct calls are policy-gated.
---@param query string
---@return McpToolInfo[]
function mcp.search(query) end

---@class DraftCheckResult
---@field files? table<string, string> Current on-disk source files, only for a draft owned by this authoring run.
---@field ok boolean
---@field loadable? boolean
---@field errors string[]
---@field warnings string[]

---@class DraftTestCaseResult
---@field file string
---@field name string
---@field passed boolean
---@field error? string
---@field duration_ms integer

---@class DraftTestResult
---@field ok boolean
---@field passed integer
---@field failed integer
---@field error? string
---@field cases DraftTestCaseResult[]

---@class LazyhandDrafts
drafts = {}

--- Write one file under `_drafts/<name>/`.
---@param name string
---@param path string
---@param content string
---@return boolean
function drafts.write(name, path, content) end

--- Run static checks on `_drafts/<name>/`.
---@param name string
---@return DraftCheckResult
function drafts.check(name) end

--- Run the sandboxed Lua test suite of `_drafts/<name>/`.
---@param name string
---@return DraftTestResult
function drafts.test(name) end

---@class LazyhandTestCalls
---@field judge integer
---@field shell integer
---@field http integer
---@field approvals integer
---@field input integer
---@field fs_read integer
---@field fs_write integer
---@field mcp integer
---@field agent integer
---@field workflow integer

---@class LazyhandTestCall
---@field capability "judge"|"agent"|"shell"|"http"|"mcp.call"|"workflow.run"|"fs.read"|"fs.write"|"input.ask"
---@field target? string
---@field args? any
---@field inputs? any
---@field prompt? string

---@class LazyhandAgentTurn
---@field content? any
---@field tool_calls? { name: string, arguments?: table, id?: string }[]
---@field usage? AgentUsage
--- `"length"` takes the real `max_tokens` limit fault. `"stop"` ends the turn.
---@field finish? "stop"|"length"
--- Fail this turn as a provider error.
---@field error? string

---@class LazyhandTestMock
local LazyhandTestMock = {}

--- Sticky when `answers` is a map of question answers.
--- A list of maps is consumed one call at a time; the last entry repeats.
--- Unknown question keys error when `prompt` exists. `noul` values must be boolean.
---@param prompt string
---@param answers table
function LazyhandTestMock.judge(prompt, answers) end

---@param matcher { program: string, args?: string[] }
---@param result { exit_code?: integer, stdout?: string, stderr?: string }
function LazyhandTestMock.shell(matcher, result) end

---@param matcher { method?: string, url?: string }
---@param result { status?: integer, headers?: table<string, string>, body?: string }
function LazyhandTestMock.http(matcher, result) end

---@param matcher { target?: string }
---@param result table
function LazyhandTestMock.workflow(matcher, result) end

--- Errors when `prompt` does not exist.
---@param prompt string
---@param script { turns?: LazyhandAgentTurn[] }
function LazyhandTestMock.agent(prompt, script) end

---@param script table
function LazyhandTestMock.introspect(script) end

---@param script table
function LazyhandTestMock.drafts(script) end

---@param script table
function LazyhandTestMock.mcp(script) end

---@param rules table<string, string>
function LazyhandTestMock.approvals(rules) end

---@alias LazyhandMockAnswer string|boolean|LazyhandInputResult
--- Queue answers to input.ask, replayed from the start for each t.run.
--- Exhausted or absent mocks return unavailable.
---@param answers LazyhandMockAnswer|LazyhandMockAnswer[]
function LazyhandTestMock.input(answers) end

---@class LazyhandPlanAnswer
---@field decision? "accept"|"deny"
---@field content? string
---@field feedback? string

--- Queue answers to input.plan. Exhausted or absent mocks accept the submitted content.
---@param answers LazyhandPlanAnswer|LazyhandPlanAnswer[]
function LazyhandTestMock.plan(answers) end

--- Opt out of the strict unmocked `shell` or `http` failure for this test.
--- `enabled` defaults to true. The flag resets between tests.
---@param cap "shell"|"http"
---@param enabled? boolean
function LazyhandTestMock.allow_real(cap, enabled) end

---@class LazyhandTestExpect
local LazyhandTestExpect = {}

---@param expected any
---@return LazyhandTestExpect
function LazyhandTestExpect:equals(expected) end

---@param expected any
---@return LazyhandTestExpect
function LazyhandTestExpect:not_equals(expected) end

---@param substr string
---@return LazyhandTestExpect
function LazyhandTestExpect:contains(substr) end

---@return LazyhandTestExpect
function LazyhandTestExpect:is_true() end

---@return LazyhandTestExpect
function LazyhandTestExpect:is_false() end

---@return LazyhandTestExpect
function LazyhandTestExpect:is_nil() end

---@return LazyhandTestExpect
function LazyhandTestExpect:not_nil() end

--- Call the function. Fail if it succeeds, or if `substr` is given and the error text does not contain it.
--- Returns the error object.
---@param substr? string
---@return any err
function LazyhandTestExpect:fails_with(substr) end

---@class LazyhandTest
---@field calls LazyhandTestCalls
---@field trace table[]
---@field checks { name: string, passed: boolean, details: any }[]
---@field history LazyhandTestCall[]
---@field mock LazyhandTestMock
local LazyhandTest = {}

---@param inputs? table
---@return table outputs
function LazyhandTest.run(inputs) end

---@param actual any
---@return LazyhandTestExpect
function LazyhandTest.expect(actual) end

--- Spans from the last `t.run` whose `name` matches, in trace order.
---@param name string
---@return table[]
function LazyhandTest.spans(name) end

---@param name string
---@param fn fun()
function LazyhandTest.test(name, fn) end

---@param rel_path string
---@return string
function LazyhandTest.fixture(rel_path) end
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn committed_lua_typings_match_generator() {
        let generated = generate_lua_typings();
        let missing = lua_typings_cover_capabilities(&generated);
        assert!(missing.is_empty(), "typings omit {missing:?}");
        for path in [
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../assets/lua/lazyhand.d.lua"
            ),
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../lazyhand-runtime/lua/lazyhand.d.lua"
            ),
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../lazyhand-cli/assets/lua/lazyhand.d.lua"
            ),
        ] {
            let committed =
                std::fs::read_to_string(path).unwrap_or_else(|err| panic!("{path}: {err}"));
            assert_eq!(
                committed.replace("\r\n", "\n"),
                generated,
                "{path} is out of date"
            );
        }
    }
}
