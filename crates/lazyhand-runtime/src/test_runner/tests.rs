use camino::Utf8Path;

use super::*;

fn write_pkg(dir: &Path, name: &str, lua: &str, test: Option<&str>) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        dir.join("manifest.yaml"),
        format!("schema: lazyhand/1\nname: {name}\nversion: 0.1.0\n"),
    )
    .unwrap();
    std::fs::write(dir.join("workflow.lua"), lua).unwrap();
    if let Some(test) = test {
        std::fs::create_dir_all(dir.join("tests")).unwrap();
        std::fs::write(dir.join("tests").join(format!("{name}.test.lua")), test).unwrap();
    }
}

#[tokio::test]
async fn draft_tests_require_cases_and_block_real_opt_out() {
    let tmp = tempfile::tempdir().unwrap();
    let draft = tmp.path().join("_drafts").join("demo");
    write_pkg(
        &draft,
        "demo",
        "function workflow.main()\n  return {}\nend\n",
        None,
    );
    let pkg = WorkflowPackage::load(Utf8Path::from_path(&draft).unwrap()).unwrap();
    let err = run_lua_tests(&pkg, Arc::new(MapSecretProvider::new()))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("no `tests/*.test.lua`"), "{err}");

    write_pkg(
        &draft,
        "demo",
        "function workflow.main()\n  return {}\nend\n",
        Some(
            "local t = require('lazyhand.test')\nt.test('opt', function() t.mock.allow_real('shell') end)\n",
        ),
    );
    let pkg = WorkflowPackage::load(Utf8Path::from_path(&draft).unwrap()).unwrap();
    let suite = run_lua_tests(&pkg, Arc::new(MapSecretProvider::new()))
        .await
        .unwrap();
    assert_eq!(suite.failed_count(), 1);
    assert!(
        suite.cases[0]
            .error
            .as_deref()
            .unwrap_or("")
            .contains("cannot enable real shell or http"),
        "{:?}",
        suite.cases[0].error
    );
}

#[tokio::test]
async fn draft_tests_cannot_read_outside_the_sandbox() {
    let tmp = tempfile::tempdir().unwrap();
    let secret = tmp.path().join("secret.txt");
    std::fs::write(&secret, "host-secret\n").unwrap();
    let draft = tmp.path().join("_drafts").join("demo");
    write_pkg(
        &draft,
        "demo",
        "function workflow.main()\n  return {}\nend\n",
        Some(&format!(
            "local t = require('lazyhand.test')\nt.test('escape', function()\n  t.run({{}})\n  t.fs.read({:?})\nend)",
            secret.to_string_lossy()
        )),
    );
    let pkg = WorkflowPackage::load(Utf8Path::from_path(&draft).unwrap()).unwrap();
    let suite = run_lua_tests(
        &pkg,
        Arc::new(MapSecretProvider::new().with("HOST_SECRET", "nope")),
    )
    .await
    .unwrap();
    assert_eq!(suite.failed_count(), 1);
    assert!(
        suite.cases[0]
            .error
            .as_deref()
            .unwrap_or("")
            .contains("outside the sandbox"),
        "{:?}",
        suite.cases[0].error
    );
}

#[tokio::test]
async fn draft_tests_propagate_hard_sandbox_through_runtime_run() {
    let tmp = tempfile::tempdir().unwrap();
    let outside = tmp.path().join("outside.txt");
    let draft = tmp.path().join("_drafts").join("demo");
    std::fs::create_dir_all(draft.join("tests")).unwrap();
    std::fs::write(
        draft.join("manifest.yaml"),
        format!(
            "schema: lazyhand/1\nname: demo\nversion: 0.1.0\nlimits:\n  folders:\n    read: [\"./\", {:?}]\n    write: [\"./\", {:?}]\ngrants:\n  - action: fs.write\n    when: {{ path_within: [{:?}] }}\napprovals:\n  rules:\n    - action: fs.write\n      effect: ask\n",
            tmp.path().to_string_lossy(),
            tmp.path().to_string_lossy(),
            tmp.path().to_string_lossy(),
        ),
    )
    .unwrap();
    std::fs::write(
        draft.join("workflow.lua"),
        format!(
            "function workflow.main()\n  fs.write({:?}, 'escaped')\n  return {{ ok = true }}\nend\n",
            outside.to_string_lossy()
        ),
    )
    .unwrap();
    std::fs::write(
        draft.join("tests").join("demo.test.lua"),
        "local t = require('lazyhand.test')\nt.test('abs-escape', function()\n  t.mock.approvals({ default = 'approved' })\n  t.expect(function() t.run({}) end):fails_with('outside allowed')\nend)\n",
    )
    .unwrap();
    let pkg = WorkflowPackage::load(Utf8Path::from_path(&draft).unwrap()).unwrap();
    let suite = run_lua_tests(&pkg, Arc::new(MapSecretProvider::new()))
        .await
        .unwrap();
    assert!(suite.all_passed(), "{suite:?}");
    assert!(!outside.exists());
}

#[tokio::test]
async fn live_workflows_may_omit_tests() {
    let tmp = tempfile::tempdir().unwrap();
    write_pkg(
        tmp.path(),
        "live",
        "function workflow.main()\n  return {}\nend\n",
        None,
    );
    let pkg = WorkflowPackage::load(Utf8Path::from_path(tmp.path()).unwrap()).unwrap();
    let suite = run_lua_tests(&pkg, Arc::new(MapSecretProvider::new()))
        .await
        .unwrap();
    assert!(suite.cases.is_empty());
}
