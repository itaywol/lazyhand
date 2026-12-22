use std::collections::HashSet;

use serde_json::{Map, Value, json};

use crate::manifest::generate_manifest_schema;
use crate::merge::ConfigOverride;
use crate::prompt::PromptMeta;
use crate::registry::{CapabilityDoc, capability_doc, capability_docs};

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
        "test_api": lazyhand_test_lines(),
        "workspace": workspace_layout(),
    })
}

pub fn api_spec_section(section: Option<&str>, name: Option<&str>) -> Result<Value, String> {
    match (section.map(str::trim).filter(|s| !s.is_empty()), name.map(str::trim).filter(|s| !s.is_empty())) {
        (None, None) => Ok(json!({
            "spec_version": API_SPEC_VERSION,
            "lazyhand_version": env!("CARGO_PKG_VERSION"),
            "manifest": compact_manifest_lines(),
            "capabilities": compact_capability_index(),
            "test_api": lazyhand_test_lines(),
            "workspace": workspace_layout(),
            "sections": ["capabilities", "capability", "manifest", "prompt", "test", "workspace"],
        })),
        (None, Some(name)) => Err(format!(
            "`name` (`{name}`) requires a `section` (`capability` or `manifest`)"
        )),
        (Some("full"), None) => Ok(api_spec_value()),
        (Some("capabilities"), None) => Ok(json!({
            "capabilities": compact_capability_index(),
            "test_api": lazyhand_test_lines(),
        })),
        (Some("capability"), Some(cap_name)) => capability_detail(cap_name),
        (Some("capability"), None) => Err(
            "section `capability` requires `name`, e.g. introspect.spec(\"capability\", \"http.request\")"
                .into(),
        ),
        (Some("manifest"), None) => Ok(json!({
            "manifest": compact_manifest_lines(),
        })),
        (Some("manifest"), Some(field)) => manifest_field_spec(field),
        (Some("prompt"), None) => Ok(json!({
            "prompt": compact_prompt_lines(),
        })),
        (Some("test"), None) => Ok(json!({
            "test_api": lazyhand_test_lines(),
        })),
        (Some("workspace"), None) => Ok(workspace_layout()),
        (Some(section @ ("capabilities" | "prompt" | "test" | "workspace" | "full")), Some(_)) => Err(format!(
            "section `{section}` does not accept `name`; use introspect.spec(\"{section}\")"
        )),
        (Some(other), _) => Err(format!(
            "unknown spec section `{other}`; expected one of: capabilities, capability, manifest, prompt, test, workspace, full"
        )),
    }
}

pub fn compact_capability_index() -> Vec<String> {
    capability_docs()
        .iter()
        .map(format_capability_line)
        .collect()
}

pub fn compact_manifest_lines() -> Vec<String> {
    let schema = generate_manifest_schema();
    render_object_fields(&schema, &schema, 2)
}

pub fn compact_prompt_lines() -> Vec<String> {
    let schema = schema_value(schemars::schema_for!(PromptMeta));
    let mut lines = render_object_fields(&schema, &schema, 3);
    lines.extend([
        "Use `questions` for judge or `output` (artifact JSON Schema) for agent.run.".into(),
        "Put `{{ input_name }}` for each input in the body, never triple braces.".into(),
        "prompts/<name>.md: YAML between `---` lines, then body. Judge example (prompts/review.md):".into(),
        r#"---
name: review
inputs: { text: { type: string } }
questions:
  clear: { type: noul, instructions: "Is the text clear?" }
---
Review: {{ text }}"#
            .into(),
        "Tool-free agent.run example (prompts/pick.md, manifest.yaml, workflow.lua; see test_api for tests). Set providers.default to the workspace alias from introspect.policy().".into(),
        r#"---
name: pick
inputs: { notes: { type: array, required: true } }
output:
  type: object
  additionalProperties: false
  required: [urgent, reason]
  properties:
    urgent: { type: array, items: { type: string } }
    reason: { type: string }
---
Copy urgent notes verbatim and explain your choice even if none: {{ notes }}"#
            .into(),
        r#"schema: lazyhand/1
name: pick
version: 0.1.0
providers: { default: alias, allow: [alias] }
inputs: { notes: { type: array, required: true } }
outputs: { urgent: { type: array }, reason: { type: string } }"#
            .into(),
        r#"function workflow.main(inputs)
  local result = agent.run("pick", { inputs = { notes = inputs.notes } })
  if result.stop_reason ~= "finished" then error("pick: " .. tostring(result.stop_reason)) end
  return result.artifact
end"#
            .into(),
    ]);
    lines
}

pub fn lazyhand_test_lines() -> Vec<String> {
    vec![
        "Use json.array() for [] in inputs and mock content; {} encodes as an object.".into(),
        "t.test(name, fn) — register a test case (do not use global test() or assert.equal)".into(),
        "t.run(inputs?) -> outputs — runs workflow.main in sandboxed test mode and populates t.calls, t.trace, t.checks, and t.history; a failed run still records them, then raises".into(),
        "t.expect(actual):equals(v) | :not_equals(v) | :contains(s) | :is_true() | :is_false() | :is_nil() | :not_nil() | t.expect(fn):fails_with(substr?)".into(),
        "t.spans(name) -> spans from the last t.run with that name, in trace order".into(),
        "t.calls.agent and t.calls.workflow count those calls. t.history is { capability, target?, args?, inputs?, prompt? } after permission checks, redacted".into(),
        "t.mock.input(answer) — queue a string, boolean, { status, value? }, or list of answers for input.ask. Each t.run replays the queue in order; missing answers return unavailable. t.calls.input counts requests.".into(),
        "t.mock.judge(prompt, answers) — a question map is sticky; a list of maps is consumed one call at a time and the last repeats. Unknown question keys error when the prompt exists. noul value must be boolean true/false (not \"yes\"/\"no\")".into(),
        "t.mock.http({ method?, url? }, { status?, headers?, body? }) | t.mock.shell({ program, args? }, { exit_code?, stdout?, stderr? }) | t.mock.allow_real(\"shell\"|\"http\", enabled?) — unmocked shell and http fail unless allow_real".into(),
        "t.mock.workflow({ target? }, result) | t.mock.agent(prompt, { turns = { { content?, tool_calls?, finish? = \"stop\"|\"length\", error? } } }) — unknown prompt errors; finish \"length\" is the max_tokens limit fault | t.mock.introspect({ run?, spec?, workspace? }) | t.mock.mcp({ tools?, calls? }) | t.mock.drafts({ check?, test? }) | t.mock.approvals({ default = ..., [action] = ... })".into(),
        "json.validate(value, schema) -> true | false, errors — same conversion as json.encode; raises only when schema is invalid".into(),
        "t.fixture(rel_path) -> string | t.fs.read(path) -> string | t.fs.exists(path) -> boolean".into(),
        r#"-- tests/pick.test.lua (see prompt section)
local t = require("lazyhand.test")
local function mock(urgent, reason)
  t.mock.agent("pick", { turns = { { content = { urgent = urgent, reason = reason } } } })
end
t.test("keeps empty arrays", function()
  mock(json.array(), "none")
  local out = t.run({ notes = json.array() })
  t.expect(json.encode(out.urgent)):equals("[]")
  t.expect(out.reason):equals("none")
end)
t.test("returns the model reason", function()
  mock({ "original" }, "kept")
  local out = t.run({ notes = { "original" } })
  t.expect(out.reason):equals("kept")
end)"#.into(),
    ]
}

fn format_capability_line(doc: &CapabilityDoc) -> String {
    match doc.action {
        Some(action) if action != doc.name => {
            format!("{} [grant: {}] — {}", doc.signature, action, doc.notes)
        }
        _ => format!("{} — {}", doc.signature, doc.notes),
    }
}

fn capability_detail(name: &str) -> Result<Value, String> {
    let lookup = if name == "judge.call" { "judge" } else { name };
    let Some(doc) = capability_doc(lookup) else {
        let names: Vec<&str> = capability_docs().iter().map(|d| d.name).collect();
        return Err(format!(
            "unknown capability `{name}`; valid capabilities: {}",
            names.join(", ")
        ));
    };
    Ok(json!({
        "name": doc.name,
        "signature": doc.signature,
        "notes": doc.notes,
        "grant_action": doc.action,
    }))
}

fn manifest_field_spec(field: &str) -> Result<Value, String> {
    let schema = generate_manifest_schema();
    let Some(props) = schema.get("properties").and_then(Value::as_object) else {
        return Err("manifest schema has no properties".into());
    };
    let Some(prop_schema) = props.get(field) else {
        let keys: Vec<&str> = props.keys().map(String::as_str).collect();
        return Err(format!(
            "unknown manifest field `{field}`; valid fields: {}",
            keys.join(", ")
        ));
    };
    let required = required_set(&schema).contains(field);
    let summary = format!(
        "{field} ({}): {}",
        if required { "required" } else { "optional" },
        render_type(prop_schema, &schema, 3)
    );
    let resolved = deref_schema(prop_schema, &schema);
    let inner = match resolved.get("type") {
        Some(Value::String(t)) if t == "array" => resolved
            .get("items")
            .map(|item| deref_schema(item, &schema))
            .unwrap_or(resolved),
        Some(Value::String(t)) if t == "object" && resolved.get("properties").is_none() => resolved
            .get("additionalProperties")
            .filter(|v| v.is_object())
            .map(|v| deref_schema(v, &schema))
            .unwrap_or(resolved),
        _ => resolved,
    };
    let fields = render_object_fields(inner, &schema, 3);
    Ok(json!({
        "field": field,
        "required": required,
        "summary": summary,
        "fields": fields,
    }))
}

fn render_object_fields(obj: &Value, root: &Value, depth: usize) -> Vec<String> {
    let resolved = deref_schema(obj, root);
    let Some(props) = resolved.get("properties").and_then(Value::as_object) else {
        return Vec::new();
    };
    let req = required_set(resolved);
    let mut lines = Vec::with_capacity(props.len());
    for (name, prop) in props {
        let req_label = if req.contains(name.as_str()) {
            "required"
        } else {
            "optional"
        };
        let rendered = render_type(prop, root, depth);
        let mut line = format!("{name} ({req_label}): {rendered}");
        if let Some(desc) = prop.get("description").and_then(Value::as_str) {
            let trimmed = desc.trim();
            if !trimmed.is_empty() {
                line.push_str(" — ");
                line.push_str(trimmed);
            }
        }
        lines.push(line);
    }
    lines
}

fn render_type(node: &Value, root: &Value, depth: usize) -> String {
    let resolved = deref_schema(node, root);

    if let Some(vals) = collect_string_literals(resolved) {
        return vals
            .into_iter()
            .map(|v| format!("\"{v}\""))
            .collect::<Vec<_>>()
            .join("|");
    }

    if let Some(variants) = resolved
        .get("oneOf")
        .or_else(|| resolved.get("anyOf"))
        .and_then(Value::as_array)
    {
        let parts: Vec<String> = variants
            .iter()
            .filter(|v| !is_null_schema(v))
            .map(|v| render_type(v, root, depth))
            .collect();
        if !parts.is_empty() {
            return parts.join("|");
        }
    }

    if let Some(ty) = primary_type(resolved) {
        return match ty {
            "array" => {
                let item = resolved
                    .get("items")
                    .map(|it| render_type(it, root, depth))
                    .unwrap_or_else(|| "any".into());
                if item.contains('{') || item.contains('|') {
                    format!("list<{item}>")
                } else {
                    format!("{item}[]")
                }
            }
            "object" => {
                if let Some(props) = resolved.get("properties").and_then(Value::as_object) {
                    if depth == 0 {
                        return ref_name(node).unwrap_or_else(|| "object".into());
                    }
                    let req = required_set(resolved);
                    let fields: Vec<String> = props
                        .iter()
                        .map(|(k, v)| {
                            let opt = if req.contains(k.as_str()) { "" } else { "?" };
                            format!("{k}{opt}: {}", render_type(v, root, depth - 1))
                        })
                        .collect();
                    format!("{{ {} }}", fields.join(", "))
                } else if let Some(addl) = resolved
                    .get("additionalProperties")
                    .filter(|v| v.is_object())
                {
                    format!("map<string, {}>", render_type(addl, root, depth))
                } else {
                    "object".into()
                }
            }
            other => other.to_string(),
        };
    }

    "any".into()
}

fn collect_string_literals(node: &Value) -> Option<Vec<String>> {
    if let Some(c) = node.get("const").and_then(Value::as_str) {
        return Some(vec![c.to_string()]);
    }
    if let Some(arr) = node.get("enum").and_then(Value::as_array) {
        let strings: Option<Vec<String>> =
            arr.iter().map(|v| v.as_str().map(str::to_string)).collect();
        if let Some(s) = strings
            && !s.is_empty()
        {
            return Some(s);
        }
    }
    if let Some(variants) = node.get("oneOf").and_then(Value::as_array) {
        let mut all = Vec::new();
        for variant in variants {
            let mut vals = collect_string_literals(variant)?;
            all.append(&mut vals);
        }
        if !all.is_empty() {
            return Some(all);
        }
    }
    None
}

fn primary_type(node: &Value) -> Option<&str> {
    match node.get("type") {
        Some(Value::String(s)) => Some(s.as_str()),
        Some(Value::Array(arr)) => arr.iter().filter_map(Value::as_str).find(|t| *t != "null"),
        _ => None,
    }
}

fn is_null_schema(node: &Value) -> bool {
    node.get("type").and_then(Value::as_str) == Some("null")
}

fn ref_name(node: &Value) -> Option<String> {
    node.get("$ref")
        .and_then(Value::as_str)
        .and_then(|r| r.strip_prefix("#/$defs/"))
        .map(str::to_string)
}

fn deref_schema<'a>(node: &'a Value, root: &'a Value) -> &'a Value {
    let mut cur = node;
    for _ in 0..8 {
        let Some(name) = cur
            .get("$ref")
            .and_then(Value::as_str)
            .and_then(|r| r.strip_prefix("#/$defs/"))
        else {
            break;
        };
        let Some(target) = root
            .get("$defs")
            .and_then(Value::as_object)
            .and_then(|defs: &Map<String, Value>| defs.get(name))
        else {
            break;
        };
        cur = target;
    }
    cur
}

fn required_set(obj: &Value) -> HashSet<&str> {
    obj.get("required")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

fn workspace_layout() -> Value {
    json!({
        "workflows": "workflows/<name>/",
        "drafts": "_drafts/<name>/",
        "runs": "runs/<run_id>.jsonl",
    })
}

pub fn api_spec_json() -> String {
    serde_json::to_string_pretty(&api_spec_value()).unwrap_or_else(|_| "{}".into())
}

pub fn api_spec_markdown() -> String {
    let spec = api_spec_value();
    let version = spec["lazyhand_version"]
        .as_str()
        .unwrap_or(env!("CARGO_PKG_VERSION"));
    let mut out = String::new();
    out.push_str("# Lazyhand API spec\n\n");
    out.push_str("Version-locked to lazyhand `");
    out.push_str(version);
    out.push_str("` (spec ");
    out.push_str(&API_SPEC_VERSION.to_string());
    out.push_str(").\n\n");
    out.push_str("## Workspace\n\n");
    out.push_str("- `workflows/<name>/` promoted workflows\n");
    out.push_str("- `_drafts/<name>/` staged workflows\n");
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
    out.push_str("\n## Lua tests\n\n");
    for line in lazyhand_test_lines() {
        if line.contains('\n') {
            out.push_str(&format!("\n```lua\n{line}\n```\n"));
        } else {
            out.push_str(&format!("- {line}\n"));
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
    Value::Array(
        capability_docs()
            .iter()
            .map(|doc| {
                json!({
                    "name": doc.name,
                    "signature": doc.signature,
                    "notes": doc.notes,
                })
            })
            .collect(),
    )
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interactions_and_step_docs_are_in_both_spec_formats() {
        for format in ["json", "md"] {
            let spec = spec_document(format).unwrap();
            for needle in [
                "input.ask",
                "fallback_default",
                "t.mock.input",
                "--- @group",
            ] {
                assert!(spec.contains(needle), "missing {needle} in {format}");
            }
        }
        let input = api_spec_section(Some("capability"), Some("input.ask")).unwrap();
        assert!(input["grant_action"].is_null());
    }
}
