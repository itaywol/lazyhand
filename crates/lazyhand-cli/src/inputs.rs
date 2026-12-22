use std::path::Path;

use anyhow::{Context, Result, bail};
use indexmap::IndexMap;
use lazyhand_format::{ParamType, WorkflowPackage};
use serde_json::Value;

pub(crate) fn parse_cli_inputs(
    raw_inputs: &[String],
    pkg: &WorkflowPackage,
) -> Result<IndexMap<String, Value>> {
    let mut map = IndexMap::new();
    for item in raw_inputs {
        let trimmed = item.trim();
        if trimmed.starts_with('{') {
            let parsed: Value = serde_json::from_str(trimmed)
                .with_context(|| format!("invalid JSON --input `{item}`"))?;
            let obj = parsed
                .as_object()
                .ok_or_else(|| anyhow::anyhow!("JSON --input must be an object, got `{item}`"))?;
            for (k, v) in obj {
                map.insert(k.clone(), coerce_json_input(k, v.clone(), pkg));
            }
            continue;
        }
        let Some((k, v)) = item.split_once('=') else {
            bail!("invalid --input `{item}`: expected KEY=VALUE or JSON object");
        };
        let coerced = match pkg.manifest.inputs.get(k).map(|s| s.param_type) {
            Some(ParamType::Boolean) => match v {
                "true" => Value::Bool(true),
                "false" => Value::Bool(false),
                _ => bail!("input `{k}` expects boolean (`true` or `false`), got `{v}`"),
            },
            Some(ParamType::Integer) => Value::Number(
                v.parse::<i64>()
                    .with_context(|| format!("input `{k}` expects integer, got `{v}`"))?
                    .into(),
            ),
            Some(ParamType::Number) => {
                let f: f64 = v
                    .parse()
                    .with_context(|| format!("input `{k}` expects number, got `{v}`"))?;
                serde_json::Number::from_f64(f)
                    .map(Value::Number)
                    .context("non-finite float")?
            }
            Some(ParamType::Array | ParamType::Object) => serde_json::from_str(v)
                .with_context(|| format!("input `{k}` expects JSON value"))?,
            Some(ParamType::Path) => resolve_cli_path(v),
            _ => Value::String(v.to_string()),
        };
        map.insert(k.to_string(), coerced);
    }
    Ok(map)
}

fn coerce_json_input(key: &str, value: Value, pkg: &WorkflowPackage) -> Value {
    if pkg.manifest.inputs.get(key).map(|s| s.param_type) == Some(ParamType::Path)
        && let Some(raw) = value.as_str()
    {
        return resolve_cli_path(raw);
    }
    value
}

fn resolve_cli_path(v: &str) -> Value {
    let p = Path::new(v);
    if !p.is_absolute() && p.exists() {
        let abs = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        Value::String(abs.display().to_string())
    } else {
        Value::String(v.to_string())
    }
}

#[cfg(test)]
mod tests {
    use camino::Utf8Path;
    use serde_json::json;

    use super::*;
    use crate::runtime_setup::parse_approval_channel;

    #[test]
    fn parses_typed_cli_inputs_and_approval_channels() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("manifest.yaml"),
            r#"
schema: lazyhand/1
name: input-test
version: 0.1.0
inputs:
  flag: { type: boolean }
  count: { type: integer }
  ratio: { type: number }
  items: { type: array }
  meta: { type: object }
  file: { type: path }
  note: { type: string }
"#,
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("workflow.lua"),
            "function workflow.main() return {} end\n",
        )
        .unwrap();
        let pkg = WorkflowPackage::load(Utf8Path::from_path(tmp.path()).unwrap()).unwrap();

        let parsed = parse_cli_inputs(
            &[
                "flag=true".into(),
                "count=42".into(),
                "ratio=1.5".into(),
                "items=[1,2]".into(),
                "meta={\"a\":1}".into(),
                "file=/nonexistent/path".into(),
                "note=hi".into(),
            ],
            &pkg,
        )
        .unwrap();
        assert_eq!(parsed["flag"], json!(true));
        assert_eq!(parsed["count"], json!(42));
        assert_eq!(parsed["ratio"], json!(1.5));
        assert_eq!(parsed["items"], json!([1, 2]));
        assert_eq!(parsed["meta"], json!({"a": 1}));
        assert_eq!(parsed["file"], json!("/nonexistent/path"));
        assert_eq!(parsed["note"], json!("hi"));

        let from_json =
            parse_cli_inputs(&[r#"{"note":"hi","flag":true,"count":7}"#.into()], &pkg).unwrap();
        assert_eq!(from_json["note"], json!("hi"));
        assert_eq!(from_json["flag"], json!(true));
        assert_eq!(from_json["count"], json!(7));

        for bad in [
            "no_equals",
            "{not json}",
            "flag=maybe",
            "count=abc",
            "ratio=NaN",
            "items=bad",
        ] {
            assert!(
                parse_cli_inputs(&[bad.into()], &pkg).is_err(),
                "expected error for {bad}"
            );
        }

        for mode in ["deny", "allow", "terminal"] {
            assert!(parse_approval_channel(mode).is_ok());
        }
        assert!(parse_approval_channel("/definitely/missing/script.yaml").is_err());
    }
}
