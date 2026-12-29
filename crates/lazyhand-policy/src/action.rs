use std::path::PathBuf;

use lazyhand_format::ActionKind;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Action {
    FsRead {
        path: PathBuf,
    },
    FsWrite {
        path: PathBuf,
    },
    ShellRun {
        program: PathBuf,
        program_name: String,
        args: Vec<String>,
        cwd: PathBuf,
    },
    HttpRequest {
        method: String,
        url: String,
        host: String,
    },
    JudgeCall {
        provider: String,
        prompt: String,
    },
    SecretUse {
        name: String,
    },
    DisableStrictMode,
    WorkflowRun {
        target: String,
    },
    Introspect {
        method: String,
    },
    DraftsWrite {
        name: String,
        rel: String,
        path: PathBuf,
    },
    DraftsCheck {
        name: String,
        path: PathBuf,
    },
    DraftsTest {
        name: String,
        path: PathBuf,
    },
    Mcp {
        method: String,
        server: String,
        tool: String,
    },
    Custom {
        name: String,
        details: Value,
    },
}

pub fn action_label(action: ActionKind) -> &'static str {
    use ActionKind::*;
    match action {
        FsRead => "Read files",
        FsWrite => "Write files",
        ShellRun => "Run commands",
        HttpRequest => "Make HTTP requests",
        JudgeCall => "Ask a model",
        SecretUse => "Use secrets",
        DisableStrictMode => "Disable strict mode",
        WorkflowRun => "Run child workflows",
        Introspect => "Inspect workflow, policy and run data",
        IntrospectRun => "Inspect this run",
        IntrospectSpec => "Read the workflow specification",
        IntrospectWorkspace => "List workspace workflows",
        IntrospectPolicy => "Inspect permissions",
        DraftsWrite => "Write drafts",
        DraftsCheck => "Check drafts",
        DraftsTest => "Test drafts",
        Mcp => "Use MCP",
        McpCall => "Call MCP tools",
        McpList => "List MCP tools",
        McpSearch => "Search MCP tools",
        Custom => "Custom action",
    }
}

impl Action {
    pub fn kind(&self) -> ActionKind {
        match self {
            Action::FsRead { .. } => ActionKind::FsRead,
            Action::FsWrite { .. } => ActionKind::FsWrite,
            Action::ShellRun { .. } => ActionKind::ShellRun,
            Action::HttpRequest { .. } => ActionKind::HttpRequest,
            Action::JudgeCall { .. } => ActionKind::JudgeCall,
            Action::SecretUse { .. } => ActionKind::SecretUse,
            Action::DisableStrictMode => ActionKind::DisableStrictMode,
            Action::WorkflowRun { .. } => ActionKind::WorkflowRun,
            Action::Introspect { method } => match method.as_str() {
                "spec" => ActionKind::IntrospectSpec,
                "workspace" => ActionKind::IntrospectWorkspace,
                "run" => ActionKind::IntrospectRun,
                "policy" => ActionKind::IntrospectPolicy,
                _ => ActionKind::Introspect,
            },
            Action::DraftsWrite { .. } => ActionKind::DraftsWrite,
            Action::DraftsCheck { .. } => ActionKind::DraftsCheck,
            Action::DraftsTest { .. } => ActionKind::DraftsTest,
            Action::Mcp { method, .. } => match method.as_str() {
                "list" => ActionKind::McpList,
                "search" => ActionKind::McpSearch,
                "call" => ActionKind::McpCall,
                _ => ActionKind::Mcp,
            },
            Action::Custom { .. } => ActionKind::Custom,
        }
    }

    pub fn target_summary(&self) -> String {
        match self {
            Action::FsRead { path } | Action::FsWrite { path } => path.display().to_string(),
            Action::ShellRun {
                program, args, cwd, ..
            } => format!("{} {:?} (cwd={})", program.display(), args, cwd.display()),
            Action::HttpRequest { method, url, .. } => format!("{method} {url}"),
            Action::JudgeCall { provider, prompt } => format!("{provider}:{prompt}"),
            Action::SecretUse { name } => name.clone(),
            Action::DisableStrictMode => "strict=false".into(),
            Action::WorkflowRun { target } => target.clone(),
            Action::Introspect { method } => format!("introspect.{method}"),
            Action::DraftsWrite { name, rel, .. } => format!("_drafts/{name}/{rel}"),
            Action::DraftsCheck { name, .. } | Action::DraftsTest { name, .. } => {
                format!("_drafts/{name}")
            }
            Action::Mcp {
                server,
                tool,
                method,
            } => {
                if tool.is_empty() {
                    if server.is_empty() {
                        method.clone()
                    } else {
                        server.clone()
                    }
                } else if server.is_empty() {
                    tool.clone()
                } else {
                    format!("{server}.{tool}")
                }
            }
            Action::Custom { name, .. } => name.clone(),
        }
    }

    pub(crate) fn glob_targets(&self) -> Vec<String> {
        let mut keys = Vec::new();
        match self {
            Action::FsRead { path } | Action::FsWrite { path } => {
                push_glob_key(&mut keys, path.file_name().and_then(|n| n.to_str()));
                push_glob_key(&mut keys, Some(path.display().to_string()));
            }
            Action::ShellRun {
                program,
                program_name,
                args,
                ..
            } => {
                push_glob_key(&mut keys, Some(program_name.clone()));
                push_glob_key(&mut keys, program.file_name().and_then(|n| n.to_str()));
                push_glob_key(&mut keys, Some(program.display().to_string()));
                if !args.is_empty() {
                    push_glob_key(
                        &mut keys,
                        Some(format!("{program_name} {}", args.join(" "))),
                    );
                }
            }
            Action::HttpRequest { url, host, .. } => {
                push_glob_key(&mut keys, Some(host.clone()));
                push_glob_key(&mut keys, Some(url.clone()));
            }
            Action::JudgeCall { provider, prompt } => {
                push_glob_key(&mut keys, Some(provider.clone()));
                if !prompt.is_empty() {
                    push_glob_key(&mut keys, Some(prompt.clone()));
                }
            }
            Action::SecretUse { name } | Action::Custom { name, .. } => {
                push_glob_key(&mut keys, Some(name.clone()));
            }
            Action::WorkflowRun { target } => push_glob_key(&mut keys, Some(target.clone())),
            Action::Introspect { method } => {
                push_glob_key(&mut keys, Some(method.clone()));
            }
            Action::DraftsWrite { name, rel, .. } => {
                push_glob_key(&mut keys, Some(name.clone()));
                push_glob_key(&mut keys, Some(rel.clone()));
            }
            Action::DraftsCheck { name, .. } | Action::DraftsTest { name, .. } => {
                push_glob_key(&mut keys, Some(name.clone()));
            }
            Action::Mcp {
                server,
                tool,
                method,
            } => {
                push_glob_key(&mut keys, Some(method.clone()));
                push_glob_key(&mut keys, Some(server.clone()));
                push_glob_key(&mut keys, Some(tool.clone()));
            }
            Action::DisableStrictMode => {}
        }
        push_glob_key(&mut keys, Some(self.target_summary()));
        keys
    }
}

fn push_glob_key(keys: &mut Vec<String>, value: Option<impl Into<String>>) {
    let Some(value) = value else {
        return;
    };
    let value = value.into();
    if !value.is_empty() && !keys.iter().any(|existing| existing == &value) {
        keys.push(value);
    }
}
