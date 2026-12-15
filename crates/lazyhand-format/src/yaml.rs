use camino::Utf8Path;
use serde::de::DeserializeOwned;

use crate::error::{FormatError, SourceLocation};
use crate::manifest::Manifest;

/// Parse YAML into a strongly-typed Rust structure using serde-saphyr,
/// preserving file, line, and column information on error.
pub fn parse_yaml<T: DeserializeOwned>(
    file: &Utf8Path,
    input: &str,
    line_offset: usize,
) -> Result<T, FormatError> {
    serde_saphyr::from_str::<T>(input).map_err(|err| {
        let loc = if let Some(l) = err.location() {
            let line = (l.line() as usize).saturating_add(line_offset);
            let col = l.column() as usize;
            SourceLocation::with_pos(file.to_path_buf(), line, col)
        } else {
            SourceLocation::file(file.to_path_buf())
        };
        FormatError::Yaml {
            location: loc,
            message: err.without_snippet().to_string(),
        }
    })
}

/// Parse `manifest.yaml` and attach concrete fix hints for common authoring mistakes.
pub fn parse_manifest_yaml(file: &Utf8Path, input: &str) -> Result<Manifest, FormatError> {
    parse_yaml::<Manifest>(file, input, 0).map_err(|err| match err {
        FormatError::Yaml { location, message } => {
            let ctx = location.line.map(|l| nearby_lines(input, l));
            let hint = manifest_yaml_hint(&message, ctx.as_deref());
            FormatError::Yaml {
                location,
                message: match hint {
                    Some(h) => format!("{message} — {h}"),
                    None => message,
                },
            }
        }
        other => other,
    })
}

fn nearby_lines(input: &str, line: usize) -> String {
    let lines: Vec<&str> = input.lines().collect();
    let idx = line.saturating_sub(1);
    let mut out = String::new();
    for i in idx.saturating_sub(2)..=idx {
        if let Some(text) = lines.get(i) {
            out.push_str(text);
            out.push('\n');
        }
    }
    out
}

fn manifest_yaml_hint(message: &str, context: Option<&str>) -> Option<&'static str> {
    let lower = message.to_ascii_lowercase();
    let ctx_lower = context.unwrap_or("").to_ascii_lowercase();

    if lower.contains("whenspec")
        || (ctx_lower.contains("when:") && lower.contains("expected") && lower.contains("map"))
    {
        return Some(
            "fix: `when` must be a map of field -> list of strings, e.g. `when: { host: [\"api.github.com\"] }`",
        );
    }

    let is_when_field = [
        "program:",
        "dir:",
        "path_within:",
        "host:",
        "provider:",
        "secret:",
        "custom_name:",
        "target:",
        "prompt:",
        "server:",
        "tool:",
    ]
    .iter()
    .any(|field| ctx_lower.contains(field));

    if is_when_field && (lower.contains("sequence") || lower.contains("vec")) {
        return Some(
            "fix: each `when` field must be a list of strings, e.g. `when: { host: [\"api.github.com\"] }` or `when: { path_within: [\"./\"] }`",
        );
    }

    if lower.contains("schemaversion")
        || (ctx_lower.contains("schema:") && lower.contains("lazyhand/1"))
    {
        return Some("fix: set `schema: lazyhand/1`");
    }

    if lower.contains("missing field `schema`") {
        return Some("fix: add `schema: lazyhand/1` at the top of manifest.yaml");
    }

    if lower.contains("actionkind")
        || (ctx_lower.contains("action:") && lower.contains("unknown variant"))
    {
        return Some(
            "fix: use a valid grant action from `introspect.spec(\"manifest\", \"grants\")`",
        );
    }

    if lower.contains("paramtype") {
        return Some(
            "fix: valid input/output types are string, number, integer, boolean, path, array, object, any",
        );
    }

    if lower.contains("grantspec") || (ctx_lower.contains("grants:") && lower.contains("sequence"))
    {
        return Some(
            "fix: `grants` must be a list of objects, e.g. `grants: [{ action: judge.call, when: { provider: [\"ollama\"] } }]`",
        );
    }

    None
}
