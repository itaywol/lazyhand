pub(crate) fn toml_schema_text() -> String {
    let text = include_str!("../../schema/lazyhand.toml.schema.json");
    if text.ends_with('\n') {
        text.to_string()
    } else {
        format!("{text}\n")
    }
}

pub(crate) fn ensure_schema_header(toml_text: &str) -> String {
    let body = strip_schema_header(toml_text);
    format!("#:schema ./lazyhand.toml.schema.json\n\n{body}")
}

pub(crate) fn omit_schema_header(toml_text: &str) -> String {
    strip_schema_header(toml_text).to_string()
}

pub(crate) fn ensure_shared_schema_header(toml_text: &str) -> String {
    let body = strip_schema_header(toml_text);
    match lazyhand_format::schema_header_path("lazyhand.toml.schema.json") {
        Some(path) => format!("#:schema {path}\n\n{body}"),
        None => body.to_string(),
    }
}

fn strip_schema_header(text: &str) -> &str {
    let Some(rest) = text.strip_prefix("#:schema ") else {
        return text;
    };
    let after = match rest.find('\n') {
        Some(index) => &rest[index + 1..],
        None => "",
    };
    after.strip_prefix('\n').unwrap_or(after)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn validator() -> jsonschema::Validator {
        let schema: Value = serde_json::from_str(&toml_schema_text()).unwrap();
        jsonschema::validator_for(&schema).expect("schema compiles")
    }

    fn toml_to_json(value: toml::Value) -> Value {
        match value {
            toml::Value::String(value) => json!(value),
            toml::Value::Integer(value) => json!(value),
            toml::Value::Float(value) => json!(value),
            toml::Value::Boolean(value) => json!(value),
            toml::Value::Datetime(value) => json!(value.to_string()),
            toml::Value::Array(value) => {
                Value::Array(value.into_iter().map(toml_to_json).collect())
            }
            toml::Value::Table(value) => {
                let mut map = serde_json::Map::new();
                for (key, value) in value {
                    map.insert(key, toml_to_json(value));
                }
                Value::Object(map)
            }
        }
    }

    fn assert_valid(validator: &jsonschema::Validator, instance: &Value) {
        let errors: Vec<String> = validator
            .iter_errors(instance)
            .map(|err| format!("{}: {err}", err.instance_path()))
            .collect();
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn schema_accepts_workspace_provider_defaults_and_mcp() {
        let validator = validator();
        for raw in [
            include_str!("../../templates/self-evolving-workflow/lazyhand.toml"),
            include_str!("../../templates/bare/lazyhand.toml"),
            include_str!("../../templates/daemon/lazyhand.toml"),
            include_str!("../../templates/agent/lazyhand.toml"),
            include_str!("../../templates/judge/lazyhand.toml"),
            include_str!("../../../../examples/ci-issue-triage/lazyhand.toml"),
        ] {
            let with_header = ensure_schema_header(raw);
            assert!(with_header.starts_with("#:schema ./lazyhand.toml.schema.json\n\n"));
            let parsed: toml::Value = toml::from_str(&with_header).unwrap();
            assert_valid(&validator, &toml_to_json(parsed));
        }

        let sample = json!({
            "defaults": { "provider": "ollama" },
            "providers": {
                "openai": {
                    "kind": "openai_compat",
                    "model": "gpt-4o-mini",
                    "base_url": "https://api.openai.com/v1",
                    "api_key": { "secret": "OPENAI_API_KEY" },
                    "reasoning_effort": "low",
                    "max_context_tokens": 128000,
                    "max_output_tokens": 16384
                }
            },
            "mcp": {
                "github": {
                    "command": "npx",
                    "args": ["-y", "server"],
                    "env": { "GITHUB_TOKEN": { "secret": "GITHUB_TOKEN" } }
                }
            }
        });
        assert_valid(&validator, &sample);
        let daemon = json!({
            "workspace": { "workflows": ["."], "promote_to": "workflows" },
            "approvals": { "channel": "terminal" },
            "daemon": {
                "bind": "127.0.0.1:7420",
                "state_dir": "/var/lib/lazyhand",
                "roots": [{ "id": "local", "path": "." }],
                "max_concurrent_runs": 4,
                "shutdown_drain": "30s",
                "event_retention_runs": 100,
                "auth": {
                    "methods": ["bearer"],
                    "bearer": { "token_secret": "LAZYHAND_DAEMON_TOKEN" }
                }
            }
        });
        assert_valid(&validator, &daemon);

        let with_refs = json!({
            "secrets": {
                "order": ["env", "1password", "keychain", "file"],
                "onepassword": {
                    "enabled": true,
                    "vault": "Example",
                    "account": "example.1password.com",
                    "field": "credential",
                    "op_bin": "op",
                    "timeout": "10s",
                    "cache_ttl": "5m",
                    "refs": { "OPENAI_API_KEY": "op://Example/OpenAI/credential" }
                }
            }
        });
        assert_valid(&validator, &with_refs);

        let mut unknown = json!({});
        unknown["not_a_real_table"] = json!({});
        assert!(!validator.is_valid(&unknown));

        let mut invalid = sample;
        invalid["providers"]["openai"]["kind"] = json!("nope");
        assert!(!validator.is_valid(&invalid));
    }

    #[test]
    fn header_is_project_local_and_can_be_omitted() {
        let header = ensure_schema_header("[workspace]\n");
        assert!(header.starts_with("#:schema ./lazyhand.toml.schema.json\n\n[workspace]\n"));
        let again = ensure_schema_header(&header);
        assert_eq!(again.matches("#:schema ").count(), 1);
        let omitted = omit_schema_header(&header);
        assert_eq!(omitted, "[workspace]\n");
        assert!(!omitted.contains("#:schema"));
    }
}
