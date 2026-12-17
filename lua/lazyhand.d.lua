---@meta
--- Lazyhand LuaLS type definitions for harness authoring.

---@class LazyhandHarnessRunOpts
---@field allow? (string|LazyhandGrant)[]
---@field timeout_sec? integer

---@class LazyhandError
---@field kind "denied"|"capability_error"|"child_failed"|"timeout"|"limit"|"mcp.drift"
---@field message string
---@field target? string
---@field span_id? string
---@field run_id? string
---@field stop_reason? string
---@field steps? AgentStep[]
---@field usage? AgentUsage
---@field artifact? any
---@field token_budget? table
---@field detail? table
---@field server? string
---@field tool? string
---@field change? string
---@field reason? string

---@class LazyhandHarnessRunResult
---@field status "ok"|"denied"|"failed"
---@field output any
---@field run_id string
---@field checks { name: string, passed: boolean, details: any }[]
---@field error? string

---@class LazyhandHarness
---@field config fun(overrides: LazyhandConfigOverride)
---@field main fun(inputs: table<string, any>): table<string, any>
--- Child execution failures raise `LazyhandError` (`kind = "child_failed"`). Setup denials return a result.
---@field run fun(target: string, inputs: table<string, any>?, opts: LazyhandHarnessRunOpts?): LazyhandHarnessRunResult
harness = {}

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
function check.record(name, passed, details) end

--- Group work under a named `lazyhand.step` telemetry span.
---@generic T
---@param name string
---@param fn fun(): T
---@return T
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
---@field stop_reason "finished"|"timeout"|"cancelled"|"invalid_output"

---@class LazyhandAgent
agent = {}

--- Run a tool-calling agent over `prompts/<prompt_id>.md`. Grant the tools, not `agent.run`.
--- `allow` is a narrow subset of the parent policy (`fs.*`, `fs.read`, `fs.write`, `fs.list`, `fs.exists`, `shell.run`, `http.request`, `judge`, `harness.run`, `drafts.write`, `introspect.*`, `introspect.run`, `introspect.spec`, `introspect.workspace`, `mcp.*`, `mcp.<server>`, `mcp.<server>.<tool>`), or grant objects with `when`.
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

--- Promoted harnesses and static graph summaries.
---@return table
function introspect.workspace() end

--- Effective grants, approval rules and channel, limits, providers, and mcp allowlist.
--- Grant `introspect` or `introspect.policy`. No secret values.
---@return table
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
