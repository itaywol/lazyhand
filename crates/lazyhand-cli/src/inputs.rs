use std::path::Path;

use anyhow::{Context, Result, bail};
use indexmap::IndexMap;
use lazyhand_format::{HarnessPackage, ParamType};
use serde_json::Value;

pub(crate) fn parse_cli_inputs(
    raw_inputs: &[String],
    pkg: &HarnessPackage,
) -> Result<IndexMap<String, Value>> {
    let mut map = IndexMap::new();
    for item in raw_inputs {
        let Some((k, v)) = item.split_once('=') else {
            bail!("invalid --input `{item}`: expected KEY=VALUE");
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
            Some(ParamType::Path) => {
                let p = Path::new(v);
                if !p.is_absolute() && p.exists() {
                    let abs = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
                    Value::String(abs.display().to_string())
                } else {
                    Value::String(v.to_string())
                }
            }
            _ => Value::String(v.to_string()),
        };
        map.insert(k.to_string(), coerced);
    }
    Ok(map)
}
