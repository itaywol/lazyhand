use serde_json::{Value, json};

use crate::manifest::generate_manifest_schema;
use crate::merge::ConfigOverride;
use crate::prompt::PromptMeta;
use crate::registry::capability_docs;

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
