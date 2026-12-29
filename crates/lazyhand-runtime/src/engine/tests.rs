use std::path::Path;
use std::sync::Arc;

use camino::Utf8Path;
use lazyhand_format::WorkflowPackage;
use lazyhand_secrets::MapSecretProvider;
use serde_json::json;

use super::*;
use crate::Runtime;

fn write_pkg(dir: &Path, manifest: &str, lua: &str) -> WorkflowPackage {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("manifest.yaml"), manifest).unwrap();
    std::fs::write(dir.join("workflow.lua"), lua).unwrap();
    WorkflowPackage::load(Utf8Path::from_path(dir).unwrap()).unwrap()
}

#[tokio::test]
async fn legacy_run_span_records_dir_and_source() {
    let tmp = tempfile::tempdir().unwrap();
    let pkg = write_pkg(
        tmp.path(),
        "schema: lazyhand/1\nname: span-legacy\nversion: 0.1.0\n",
        "function workflow.main() return {} end\n",
    );
    let rt = Runtime::new(ProviderRegistry::new(), Arc::new(MapSecretProvider::new()));
    let res = rt.run(&pkg, RunOptions::default()).await.unwrap();
    let span = res
        .spans
        .iter()
        .find(|span| span.name == "lazyhand.run")
        .unwrap();
    let source = canonical_path_string(pkg.root.as_std_path());
    assert_eq!(span.attributes["workflow.source"], json!(source));
    assert_eq!(span.attributes["run.dir"], json!(source));
}

#[tokio::test]
async fn execution_context_retargets_project_reads_and_keeps_package_source() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("source");
    let project = tmp.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let pkg = write_pkg(
        &source,
        r#"
schema: lazyhand/1
name: retarget
version: 0.1.0
outputs:
  body: { type: string }
limits:
  folders:
    read: ["./"]
grants:
  - action: fs.read
    when: { path_within: ["./"] }
  - action: introspect
"#,
        r#"
function workflow.main()
  local policy = introspect.policy()
  return { body = fs.read("./marker.txt") .. "|" .. policy.run_dir }
end
"#,
    );
    std::fs::write(source.join("marker.txt"), "from-source").unwrap();
    std::fs::write(project.join("marker.txt"), "from-project").unwrap();
    let mut ctx = ExecutionContext::resolve(&source, &project, Some(&project), false).unwrap();
    ctx.roles.insert("planner".into(), "mock".into());
    let rt = Runtime::new(ProviderRegistry::new(), Arc::new(MapSecretProvider::new()));
    let res = rt
        .run(
            &pkg,
            RunOptions {
                execution: Some(Arc::new(ctx)),
                ..RunOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(res.status, RunStatus::Ok, "{:?}", res.error);
    let body = res.outputs["body"].as_str().unwrap();
    assert!(body.starts_with("from-project|"), "{body}");
    assert!(body.contains(&canonical_path_string(&project)), "{body}");
    let span = res
        .spans
        .iter()
        .find(|span| span.name == "lazyhand.run")
        .unwrap();
    assert_eq!(
        span.attributes["run.dir"],
        json!(canonical_path_string(&project))
    );
    assert_eq!(
        span.attributes["workflow.source"],
        json!(canonical_path_string(&source))
    );
}

#[tokio::test]
async fn work_base_override_still_wins_over_execution() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("source");
    let project = tmp.path().join("project");
    let sandbox = tmp.path().join("sandbox");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&sandbox).unwrap();
    std::fs::write(project.join("marker.txt"), "from-project").unwrap();
    std::fs::write(sandbox.join("marker.txt"), "from-sandbox").unwrap();
    let pkg = write_pkg(
        &source,
        r#"
schema: lazyhand/1
name: override
version: 0.1.0
outputs:
  body: { type: string }
limits:
  folders:
    read: ["./"]
grants:
  - action: fs.read
    when: { path_within: ["./"] }
"#,
        r#"
function workflow.main()
  return { body = fs.read("./marker.txt") }
end
"#,
    );
    let ctx = ExecutionContext::resolve(&source, &project, Some(&project), false).unwrap();
    let rt = Runtime::new(ProviderRegistry::new(), Arc::new(MapSecretProvider::new()));
    let res = rt
        .run(
            &pkg,
            RunOptions {
                execution: Some(Arc::new(ctx)),
                work_base_override: Some(sandbox.clone()),
                ..RunOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(res.outputs["body"], json!("from-sandbox"));
}

#[tokio::test]
async fn restricted_run_denies_non_strict_before_effects() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("source");
    let project = tmp.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let pkg = write_pkg(
        &source,
        "schema: lazyhand/1\nname: loose\nversion: 0.1.0\nstrict: false\n",
        "function workflow.main() return { wrote = true } end\n",
    );
    let ctx = ExecutionContext::resolve(&source, &project, Some(&project), false).unwrap();
    let rt = Runtime::new(ProviderRegistry::new(), Arc::new(MapSecretProvider::new()));
    let err = rt
        .run(
            &pkg,
            RunOptions {
                execution: Some(Arc::new(ctx)),
                ..RunOptions::default()
            },
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("restricted project runs require strict mode"),
        "{err}"
    );
}

#[tokio::test]
async fn ordinary_project_manifest_is_writable_when_retargeted() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("source");
    let project = tmp.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let pkg = write_pkg(
        &source,
        r#"
schema: lazyhand/1
name: project-manifest
version: 0.1.0
limits:
  folders:
    read: ["./"]
    write: ["./"]
grants:
  - action: fs.write
    when: { path_within: ["./"] }
  - action: fs.read
    when: { path_within: ["./"] }
"#,
        r#"
function workflow.main()
  fs.write("./manifest.yaml", "name: app\n")
  local blocked = false
  local ok, err = pcall(function()
    fs.write("workflow://manifest.yaml", "hack")
  end)
  if not ok then blocked = tostring(err):find("manifest.yaml") ~= nil end
  return { body = fs.read("./manifest.yaml"), blocked = blocked }
end
"#,
    );
    let ctx = ExecutionContext::resolve(&source, &project, Some(&project), false).unwrap();
    let rt = Runtime::new(ProviderRegistry::new(), Arc::new(MapSecretProvider::new()));
    let res = rt
        .run(
            &pkg,
            RunOptions {
                execution: Some(Arc::new(ctx)),
                ..RunOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(res.status, RunStatus::Ok, "{:?}", res.error);
    assert_eq!(res.outputs["body"], json!("name: app\n"));
    assert_eq!(res.outputs["blocked"], json!(true));
    let live = std::fs::read_to_string(source.join("manifest.yaml")).unwrap();
    assert!(live.contains("project-manifest"), "{live}");
}
