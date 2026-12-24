/// One capability the runtime can expose to Lua and to a model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CapabilityDoc {
    pub name: &'static str,
    pub signature: &'static str,
    pub notes: &'static str,
    /// Grant action this capability spends. `None` when it is not a grant.
    pub action: Option<&'static str>,
}

const DOCS: &[CapabilityDoc] = &[
    doc(
        "fs.read",
        "fs.read(path) -> string",
        "read a file; relative paths use the workspace root, workflow:// is workflow-local; directories must use fs.list",
        Some("fs.read"),
    ),
    doc(
        "fs.write",
        "fs.write(path, content) -> boolean",
        "cannot write live workflow source, manifest.yaml, overrides/, or _drafts/",
        Some("fs.write"),
    ),
    doc(
        "fs.list",
        "fs.list(path) -> string[]",
        "list a directory",
        Some("fs.read"),
    ),
    doc(
        "fs.exists",
        "fs.exists(path) -> boolean",
        "path exists",
        Some("fs.read"),
    ),
    doc(
        "shell.run",
        "shell.run(opts) -> { exit_code, stdout, stderr }",
        "run a program",
        Some("shell.run"),
    ),
    doc(
        "http.request",
        "http.request({ method?, url, headers?, body?, timeout? }) -> { status, headers, body }",
        "HTTP request; pass secret handles directly as whole header values (use secrets.bearer(secrets.ref(\"NAME\")) for Bearer auth, never concatenate)",
        Some("http.request"),
    ),
    doc(
        "judge",
        "judge({ prompt, inputs?, provider? }) -> { [question]: { value, probability?, probabilities? } }",
        "typed model call; prompts/<name>.md declares questions (noul->boolean, choice->string, score->number); grant action is judge.call",
        Some("judge.call"),
    ),
    doc(
        "workflow.run",
        "workflow.run(target, inputs?, opts?) -> { status, output, run_id, checks, error? }",
        "logical names resolve under workflows/; _drafts/ is rejected",
        Some("workflow.run"),
    ),
    doc(
        "agent.run",
        "agent.run(prompt_id, { inputs?, context?, allow?, max_steps?, max_tokens? }) -> { artifact, steps, turns_used, usage, stop_reason, validation_error? }",
        "not a grant; grant tools separately, opts.allow only narrows access; mcp.* exposes mcp.search and mcp.call; raises limit fault on max_steps/max_tokens; validation_error is set only for invalid_output",
        None,
    ),
    doc(
        "mcp.call",
        "mcp.call(server, tool, args) -> result",
        "direct MCP tool call, 0 model tokens",
        Some("mcp.call"),
    ),
    doc(
        "mcp.list",
        "mcp.list(server) -> tools",
        "allowlisted tools on one server",
        Some("mcp.list"),
    ),
    doc(
        "mcp.search",
        "mcp.search(query) -> matches",
        "compact matches across allowlisted tools",
        Some("mcp.search"),
    ),
    doc(
        "introspect.run",
        "introspect.run() -> trace",
        "read-only redacted run trace",
        Some("introspect.run"),
    ),
    doc(
        "introspect.spec",
        "introspect.spec(section?, name?) -> spec",
        "sections: capabilities, capability (name required), manifest (name optional), prompt, test, workspace; introspect.spec(\"prompt\") gives exact prompt file examples",
        Some("introspect.spec"),
    ),
    doc(
        "introspect.workspace",
        "introspect.workspace() -> summary",
        "promoted workflows and static graph summaries",
        Some("introspect.workspace"),
    ),
    doc(
        "introspect.policy",
        "introspect.policy() -> { grants, approvals, limits, providers, mcp }",
        "effective grants, approval rules and channel, limits, providers, and mcp allowlist; no secret values",
        Some("introspect.policy"),
    ),
    doc(
        "drafts.write",
        "drafts.write(name, path, content) -> boolean",
        "writes one file under _drafts/<name>/; allowed paths are manifest.yaml, workflow.lua, prompts/*.md, and tests/*.lua",
        Some("drafts.write"),
    ),
    doc(
        "drafts.check",
        "drafts.check(name) -> { ok, loadable, errors, warnings }",
        "static check of _drafts/<name>/ (manifest, prompts, Lua syntax)",
        Some("drafts.check"),
    ),
    doc(
        "drafts.test",
        "drafts.test(name) -> { ok, passed, failed, cases, error? }",
        "run _drafts/<name>/tests/*.test.lua in sandboxed test mode",
        Some("drafts.test"),
    ),
    doc(
        "input.ask",
        "input.ask({ prompt, type?, options?, default?, fallback_default?, secret?, timeout? }) -> { status, value? }",
        "ask for text (default), confirm (boolean), or choice (one of options); statuses: answered, cancelled, timeout, unavailable. No grant required. --approve allow does not answer input.ask. Without an interactive channel, status is unavailable unless fallback_default=true uses default. Secret answers are masked and redacted. Timeout is seconds or a duration such as '30s'.",
        None,
    ),
    doc(
        "input.plan",
        "input.plan({ title, summary?, content, path_hint? }) -> { decision, content, feedback? }",
        "review a plan before drafting; decision is accept or deny. Local edit and save stay in the UI and are not returned to Lua.",
        None,
    ),
    doc(
        "permissions.request",
        "permissions.request({ action, ... }) -> { status }",
        "request approval for the specified action; not itself a grant",
        None,
    ),
    doc(
        "secrets.ref",
        "secrets.ref(name) -> SecretRef",
        "opaque secret handle; pass directly as a whole header/env value, never concatenate or tostring",
        Some("secret.use"),
    ),
    doc(
        "secrets.bearer",
        "secrets.bearer(ref) -> SecretRef",
        "wrap a SecretRef as 'Bearer <value>' for Authorization headers",
        Some("secret.use"),
    ),
    doc(
        "json.encode",
        "json.encode(value) -> string",
        "encode Lua value to JSON string",
        None,
    ),
    doc(
        "json.validate",
        "json.validate(value, schema) -> true | false, errors",
        "pure JSON Schema check using the same conversion as json.encode; raises only when schema itself is invalid",
        None,
    ),
    doc(
        "json.decode",
        "json.decode(text) -> value",
        "decode JSON string to Lua value",
        None,
    ),
    doc(
        "json.array",
        "json.array(tbl?) -> array",
        "mark a Lua table (default empty) so json.encode and mocks emit [] instead of {}",
        None,
    ),
    doc(
        "json.null",
        "json.null",
        "sentinel for JSON null; json.decode(\"null\") returns it and json.encode emits null. json.is_null is true for nil and json.null",
        None,
    ),
    doc(
        "log.info",
        "log.info(message, fields?)",
        "redacted log event",
        None,
    ),
    doc(
        "check.record",
        "check.record(name, passed, details?, severity?)",
        "record a check; severity is info, warn, or fail (passed defaults to info, failed defaults to fail)",
        None,
    ),
    doc(
        "step",
        "step(name, fn) -> T | step(name, input, fn) -> T",
        "named step; the 3-arg form passes input into fn(input). Place consecutive --- comments immediately above the call: first line is the graph label, subsequent lines are the description, and --- @group Name sets the group. The literal name remains the step ID.",
        None,
    ),
    doc(
        "sensitive",
        "sensitive(value) -> userdata",
        "taint a value for redaction",
        None,
    ),
];

const fn doc(
    name: &'static str,
    signature: &'static str,
    notes: &'static str,
    action: Option<&'static str>,
) -> CapabilityDoc {
    CapabilityDoc {
        name,
        signature,
        notes,
        action,
    }
}

pub fn capability_docs() -> &'static [CapabilityDoc] {
    DOCS
}

pub fn capability_doc(name: &str) -> Option<&'static CapabilityDoc> {
    DOCS.iter().find(|doc| doc.name == name)
}

/// A grant or rule action covers a capability action, including `introspect` and `mcp` parents.
pub fn action_covers(granted: &str, tool_action: &str) -> bool {
    granted == tool_action
        || (granted == "introspect" && tool_action.starts_with("introspect."))
        || (granted == "mcp" && (tool_action == "mcp" || tool_action.starts_with("mcp.")))
}
