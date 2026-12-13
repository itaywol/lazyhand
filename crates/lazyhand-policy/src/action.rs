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
    HarnessRun {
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
            Action::HarnessRun { .. } => ActionKind::HarnessRun,
            Action::Introspect { method } => match method.as_str() {
                "spec" => ActionKind::IntrospectSpec,
                "workspace" => ActionKind::IntrospectWorkspace,
                "run" => ActionKind::IntrospectRun,
                _ => ActionKind::Introspect,
            },
            Action::DraftsWrite { .. } => ActionKind::DraftsWrite,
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
            Action::HarnessRun { target } => target.clone(),
            Action::Introspect { method } => format!("introspect.{method}"),
            Action::DraftsWrite { name, rel, .. } => format!("_drafts/{name}/{rel}"),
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
}
