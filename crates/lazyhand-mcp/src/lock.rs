use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use indexmap::IndexMap;
use lazyhand_format::{McpAllow, WorkflowPackage};
use lazyhand_secrets::{Redactor, SecretProvider};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::drift::{self, SchemaShape};
use crate::session::McpHub;

pub const LOCK_FILE: &str = "mcp.lock.json";
pub const LOCK_SCHEMA: &str = "lazyhand/mcp-lock/1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolPin {
    pub schema_sha256: String,
    #[serde(default)]
    pub required: Vec<String>,
    #[serde(default)]
    pub optional: Vec<String>,
    #[serde(default)]
    pub types: BTreeMap<String, String>,
}

impl ToolPin {
    pub fn from_schema(schema: &Value) -> Self {
        let (schema_sha256, shape) = drift::pin_from_schema(schema);
        Self::from_parts(schema_sha256, shape)
    }

    fn from_parts(schema_sha256: String, shape: SchemaShape) -> Self {
        Self {
            schema_sha256,
            required: shape.required,
            optional: shape.optional,
            types: shape.types,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerLock {
    pub tools: BTreeMap<String, ToolPin>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpLock {
    pub schema: String,
    pub servers: BTreeMap<String, ServerLock>,
}

impl McpLock {
    pub fn tool(&self, server: &str, tool: &str) -> Option<&ToolPin> {
        self.servers.get(server)?.tools.get(tool)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockIssue {
    pub error: bool,
    pub code: &'static str,
    pub message: String,
}

pub fn read_lock(dir: &Path) -> Result<Option<McpLock>, String> {
    let path = dir.join(LOCK_FILE);
    if !path.is_file() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(&path)
        .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
    let lock: McpLock =
        serde_json::from_str(&text).map_err(|err| format!("invalid {}: {err}", path.display()))?;
    Ok(Some(lock))
}

pub fn write_lock(dir: &Path, lock: &McpLock) -> Result<(), String> {
    let path = dir.join(LOCK_FILE);
    let mut text = serde_json::to_string_pretty(lock)
        .map_err(|err| format!("failed to encode {LOCK_FILE}: {err}"))?;
    text.push('\n');
    std::fs::write(&path, text).map_err(|err| format!("failed to write {}: {err}", path.display()))
}

pub fn build_lock(
    allow: &IndexMap<String, McpAllow>,
    catalog: &IndexMap<String, Vec<crate::McpToolInfo>>,
) -> Result<McpLock, String> {
    let mut servers = BTreeMap::new();
    for (server, spec) in allow {
        let live = catalog
            .get(server)
            .ok_or_else(|| format!("mcp server `{server}` returned no tool list"))?;
        let mut tools = BTreeMap::new();
        match spec {
            McpAllow::All => {
                for tool in live {
                    tools.insert(tool.name.clone(), ToolPin::from_schema(&tool.input_schema));
                }
            }
            McpAllow::Tools(names) => {
                for name in names {
                    let tool = live.iter().find(|tool| tool.name == *name).ok_or_else(|| {
                        format!("mcp server `{server}` has no tool `{name}` to pin")
                    })?;
                    tools.insert(name.clone(), ToolPin::from_schema(&tool.input_schema));
                }
            }
        }
        servers.insert(server.clone(), ServerLock { tools });
    }
    Ok(McpLock {
        schema: LOCK_SCHEMA.into(),
        servers,
    })
}

pub fn verify_declared(
    allow: &IndexMap<String, McpAllow>,
    lock: Option<&McpLock>,
) -> Vec<LockIssue> {
    if allow.is_empty() {
        return Vec::new();
    }
    let Some(lock) = lock else {
        return vec![LockIssue {
            error: true,
            code: "mcp.lock_missing",
            message:
                "workflow declares mcp tools but mcp.lock.json is missing; run `lazyhand mcp lock`"
                    .into(),
        }];
    };
    let mut issues = Vec::new();
    if lock.schema != LOCK_SCHEMA {
        issues.push(LockIssue {
            error: true,
            code: "mcp.lock_schema",
            message: format!(
                "mcp.lock.json schema is `{}`; expected `{LOCK_SCHEMA}`",
                lock.schema
            ),
        });
    }
    for (server, spec) in allow {
        let Some(pinned) = lock.servers.get(server) else {
            issues.push(LockIssue {
                error: true,
                code: "mcp.lock_server",
                message: format!("mcp.lock.json does not pin server `{server}`"),
            });
            continue;
        };
        match spec {
            McpAllow::All if pinned.tools.is_empty() => issues.push(LockIssue {
                error: false,
                code: "mcp.lock_empty",
                message: format!("mcp.lock.json pins no tools for wildcard server `{server}`"),
            }),
            McpAllow::Tools(names) => {
                for name in names {
                    if !pinned.tools.contains_key(name) {
                        issues.push(LockIssue {
                            error: true,
                            code: "mcp.lock_tool",
                            message: format!("mcp.lock.json does not pin `{server}.{name}`"),
                        });
                    }
                }
            }
            McpAllow::All => {}
        }
        for (name, pin) in &pinned.tools {
            if !valid_sha(&pin.schema_sha256) {
                issues.push(LockIssue {
                    error: true,
                    code: "mcp.lock_digest",
                    message: format!("mcp.lock.json digest for `{server}.{name}` is not sha256"),
                });
            }
            if pin.required.iter().any(|item| pin.optional.contains(item)) {
                issues.push(LockIssue {
                    error: true,
                    code: "mcp.lock_shape",
                    message: format!(
                        "mcp.lock.json required and optional overlap for `{server}.{name}`"
                    ),
                });
            }
        }
    }
    issues
}

pub async fn write_workflow_lock(
    dir: &Path,
    secrets: Arc<dyn SecretProvider>,
) -> Result<McpLock, String> {
    let utf8 = camino::Utf8Path::from_path(dir)
        .ok_or_else(|| format!("workflow path `{}` is not UTF-8", dir.display()))?;
    let pkg = WorkflowPackage::load(utf8).map_err(|err| err.to_string())?;
    if pkg.manifest.mcp.is_empty() {
        return Err("workflow declares no mcp tools".into());
    }
    let hub = McpHub::load(dir, secrets);
    if let Some(err) = hub.load_error() {
        return Err(err.to_string());
    }
    let redactor = Redactor::new();
    let cancel = CancellationToken::new();
    let mut catalog = IndexMap::new();
    for server in pkg.manifest.mcp.keys() {
        let tools = hub.list_tools(server, &redactor, &cancel).await?;
        catalog.insert(server.clone(), tools);
    }
    let lock = build_lock(&pkg.manifest.mcp, &catalog)?;
    write_lock(dir, &lock)?;
    Ok(lock)
}

fn valid_sha(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}
