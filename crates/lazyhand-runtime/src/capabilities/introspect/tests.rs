use std::sync::Arc;

use async_trait::async_trait;
use camino::Utf8Path;
use lazyhand_format::WorkflowPackage;
use lazyhand_providers::ProviderRegistry;
use lazyhand_secrets::{Secret, SecretError, SecretName, SecretProvider};
use serde_json::{Value, json};

use crate::{ExecutionContext, RunOptions, RunStatus, Runtime};

struct PanicSecretProvider;

#[async_trait]
impl SecretProvider for PanicSecretProvider {
    fn id(&self) -> &str {
        "panic"
    }

    async fn resolve(&self, name: &SecretName) -> Result<Secret, SecretError> {
        panic!(
            "introspect.policy must never resolve secret `{}`",
            name.as_str()
        )
    }
}

const MANIFEST: &str = r#"
schema: lazyhand/1
name: introspect-eligibility
version: 0.1.0
mcp:
  docs_http: [read_doc, ask_doc, deny_doc, ungranted_doc]
  wild_http: "*"
  local_stdio: [run_tool]
  missing_server: [remote_tool]
grants:
  - action: introspect.policy
  - action: mcp.call
    when: { server: [docs_http], tool: [read_doc, deny_doc, undeclared_tool] }
    duration: once
  - action: mcp
    when: { server: [wild_http, undeclared_http, local_stdio, missing_server] }
approvals:
  default_channel: terminal
  rules:
    - action: mcp.call
      when: { server: [docs_http], tool: [ask_doc] }
      effect: ask
    - action: mcp.call
      when: { server: [docs_http], tool: [deny_doc] }
      effect: deny
"#;

const CONFIG: &str = r#"
[mcp.docs_http]
url = "https://private.example.invalid/mcp"
headers = { Authorization = { secret = "DOCS_API_SECRET_NAME" }, XStatic = "private-header" }
[mcp.wild_http]
url = "https://wild.example.invalid/mcp"
[mcp.undeclared_http]
url = "https://other.example.invalid/mcp"
[mcp.local_stdio]
command = "private-command"
args = ["private-argument"]
env = { TOKEN = { secret = "STDIO_SECRET_NAME" } }
"#;

async fn policy(config: &str, restricted: bool, authoring: bool, depth: u32) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("manifest.yaml"), MANIFEST).unwrap();
    std::fs::write(root.join("lazyhand.toml"), config).unwrap();
    std::fs::write(root.join("mcp.lock.json"), "not a valid lock").unwrap();
    std::fs::write(
        root.join("workflow.lua"),
        r#"
function workflow.main()
  local first, second = introspect.policy(), introspect.policy()
  assert(json.encode(first.mcp_inventory) == json.encode(second.mcp_inventory))
  return { inventory = first.mcp_inventory, present = first.mcp_inventory ~= nil }
end"#,
    )
    .unwrap();
    let pkg = WorkflowPackage::load(Utf8Path::from_path(root).unwrap()).unwrap();
    let execution = ExecutionContext {
        run_dir: root.into(),
        authoring,
        restricted,
        existing_workflow: None,
        provider_inventory: json!({}),
        roles: Default::default(),
    };
    let runtime = Runtime::new(ProviderRegistry::new(), Arc::new(PanicSecretProvider));
    let result = runtime
        .run(
            &pkg,
            RunOptions {
                execution: Some(Arc::new(execution)),
                depth,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(result.status, RunStatus::Ok, "{:?}", result.error);
    result.outputs
}

#[tokio::test]
async fn mcp_inventory_omitted_outside_top_level_restricted_authoring() {
    for (restricted, authoring, depth) in [
        (false, false, 0),
        (true, false, 0),
        (false, true, 0),
        (true, true, 1),
    ] {
        assert_eq!(
            policy(CONFIG, restricted, authoring, depth).await["present"],
            false
        );
    }
}

#[tokio::test]
async fn mcp_inventory_is_offline_and_only_reports_exact_eligible_tools() {
    let out = policy(CONFIG, true, true, 0).await;
    let inventory = &out["inventory"];
    for (name, configured, declared, transport_allowed, tools) in [
        ("docs_http", true, true, true, vec!["ask_doc", "read_doc"]),
        ("wild_http", true, true, true, vec![]),
        ("undeclared_http", true, false, true, vec![]),
        ("local_stdio", true, true, false, vec![]),
        ("missing_server", false, true, false, vec![]),
    ] {
        assert_eq!(
            inventory[name],
            json!({"configured":configured, "declared":declared, "transport_allowed":transport_allowed, "tools":tools}),
            "{name}"
        );
    }
    let text = inventory.to_string();
    for field in [
        "private",
        "example.invalid",
        "SECRET_NAME",
        "Authorization",
        "mcp.lock.json",
    ] {
        assert!(!text.contains(field));
    }
}

#[tokio::test]
async fn mcp_inventory_fails_closed_without_disclosing_config_errors() {
    let out = policy(
        "[mcp.docs_http]\ncommand='hidden'\nurl='https://invalid.example'",
        true,
        true,
        0,
    )
    .await;
    assert_eq!(
        out["inventory"]["docs_http"],
        json!({"configured":false,"declared":true,"transport_allowed":false,"tools":[]})
    );
}
