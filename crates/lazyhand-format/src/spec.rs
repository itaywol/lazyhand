use serde_json::{Value, json};

use crate::manifest::generate_manifest_schema;
use crate::merge::ConfigOverride;
use crate::prompt::PromptMeta;

pub const API_SPEC_VERSION: u32 = 1;

pub fn api_spec_value() -> Value {
    json!({
        "spec_version": API_SPEC_VERSION,
        "lazyhand_version": env!("CARGO_PKG_VERSION"),
        "schemas": {
            "manifest": generate_manifest_schema(),
            "overrides": schema_value(schemars::schema_for!(ConfigOverride)),
            "prompt": schema_value(schemars::schema_for!(PromptMeta)),
        },
        "capabilities": capability_signatures(),
        "workspace": {
            "harnesses": "harnesses/<name>/",
            "drafts": "_drafts/<name>/",
            "runs": "runs/<run_id>.jsonl",
        },
    })
}

pub fn api_spec_json() -> String {
    serde_json::to_string_pretty(&api_spec_value()).unwrap_or_else(|_| "{}".into())
}

pub fn api_spec_markdown() -> String {
    let spec = api_spec_value();
    let version = spec["lazyhand_version"].as_str().unwrap_or("0.1.0");
    let mut out = String::new();
    out.push_str("# Lazyhand API spec\n\n");
    out.push_str("Version-locked to lazyhand `");
    out.push_str(version);
    out.push_str("` (spec ");
    out.push_str(&API_SPEC_VERSION.to_string());
    out.push_str(").\n\n");
    out.push_str("## Workspace\n\n");
    out.push_str("- `harnesses/<name>/` promoted harnesses\n");
    out.push_str("- `_drafts/<name>/` staged harnesses\n");
    out.push_str("- `runs/<run_id>.jsonl` run traces\n\n");
    out.push_str("## Capabilities\n\n");
    out.push_str("| name | signature | notes |\n");
    out.push_str("| --- | --- | --- |\n");
    if let Some(caps) = spec["capabilities"].as_array() {
        for cap in caps {
            let name = cap["name"].as_str().unwrap_or("");
            let signature = cap["signature"].as_str().unwrap_or("");
            let notes = cap["notes"].as_str().unwrap_or("");
            out.push_str("| `");
            out.push_str(name);
            out.push_str("` | `");
            out.push_str(signature);
            out.push_str("` | ");
            out.push_str(notes);
            out.push_str(" |\n");
        }
    }
    out.push_str("\n## Schemas\n\n");
    out.push_str("`manifest.yaml`, `overrides/*.yaml`, and `prompts/*.md` front matter are the `schemas` object in `lazyhand spec --format json`.\n");
    out
}

fn schema_value(schema: schemars::Schema) -> Value {
    serde_json::to_value(schema).unwrap_or(Value::Null)
}

fn capability_signatures() -> Value {
    json!([
        { "name": "fs.read", "signature": "fs.read(path) -> string", "notes": "read a file" },
        { "name": "fs.write", "signature": "fs.write(path, content) -> boolean", "notes": "cannot write live harness source, manifest.yaml, overrides/, or _drafts/" },
        { "name": "fs.list", "signature": "fs.list(path) -> string[]", "notes": "list a directory" },
        { "name": "fs.exists", "signature": "fs.exists(path) -> boolean", "notes": "path exists" },
        { "name": "shell.run", "signature": "shell.run(opts) -> { exit_code, stdout, stderr }", "notes": "run a program" },
        { "name": "http.request", "signature": "http.request(opts) -> { status, headers, body }", "notes": "HTTP request" },
        { "name": "judge", "signature": "judge(opts) -> answers", "notes": "typed model call" },
        { "name": "harness.run", "signature": "harness.run(target, inputs, opts) -> result", "notes": "logical names resolve under harnesses/; _drafts/ is rejected" },
        { "name": "agent.run", "signature": "agent.run(prompt_id, opts) -> result", "notes": "opts.allow is narrow-only; mcp.* exposes mcp.search and mcp.call" },
        { "name": "mcp.call", "signature": "mcp.call(server, tool, args) -> result", "notes": "direct MCP tool call, 0 model tokens" },
        { "name": "mcp.list", "signature": "mcp.list(server) -> tools", "notes": "allowlisted tools on one server" },
        { "name": "mcp.search", "signature": "mcp.search(query) -> matches", "notes": "compact matches across allowlisted tools" },
        { "name": "introspect.run", "signature": "introspect.run() -> trace", "notes": "read-only redacted run trace" },
        { "name": "introspect.spec", "signature": "introspect.spec() -> spec", "notes": "read-only version-locked API spec" },
        { "name": "introspect.workspace", "signature": "introspect.workspace() -> summary", "notes": "promoted harnesses and static graph summaries" },
        { "name": "drafts.write", "signature": "drafts.write(name, path, content) -> boolean", "notes": "writes only under _drafts/<name>/" },
        { "name": "permissions.request", "signature": "permissions.request(action, opts) -> outcome", "notes": "ask for a grant" },
        { "name": "secrets.ref", "signature": "secrets.ref(name) -> handle", "notes": "secret handle, never the value" },
        { "name": "log.info", "signature": "log.info(message, fields?)", "notes": "redacted log event" },
        { "name": "check.record", "signature": "check.record(name, passed, details)", "notes": "record a check" },
        { "name": "step", "signature": "step(name, fn) -> T", "notes": "named step" },
        { "name": "sensitive", "signature": "sensitive(value) -> userdata", "notes": "taint a value for redaction" }
    ])
}

pub fn spec_document(format: &str) -> Result<String, String> {
    match format {
        "json" => Ok(api_spec_json()),
        "md" => Ok(api_spec_markdown()),
        other => Err(format!(
            "unknown spec format `{other}`; expected `json` or `md`"
        )),
    }
}
