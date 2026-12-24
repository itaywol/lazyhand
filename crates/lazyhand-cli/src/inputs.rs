use anyhow::Result;
use indexmap::IndexMap;
use lazyhand_format::{InputSchema, WorkflowPackage};
use serde_json::Value;

pub(crate) fn parse_cli_inputs(
    raw_inputs: &[String],
    pkg: &WorkflowPackage,
) -> Result<IndexMap<String, Value>> {
    parse_schema_inputs(raw_inputs, &InputSchema::from_package(pkg))
}

pub(crate) fn parse_schema_inputs(
    raw_inputs: &[String],
    schema: &InputSchema,
) -> Result<IndexMap<String, Value>> {
    schema
        .parse_cli_inputs(raw_inputs)
        .map_err(anyhow::Error::msg)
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

        let coerced =
            parse_schema_inputs(&["note=42".into()], &InputSchema::from_package(&pkg)).unwrap();
        assert_eq!(coerced["note"], json!("42"));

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
