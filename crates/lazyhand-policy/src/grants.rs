use std::path::Path;

use lazyhand_format::{GrantDuration, GrantSpec, WhenSpec, grant_is_covered};
use serde::{Deserialize, Serialize};

use crate::action::Action;
use crate::approval::ApprovalScope;
use crate::limits::{narrow_host_list, narrow_path_list};

/// Why a grant is on the end-of-run promotion list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GrantRecordSource {
    Approval,
    Proposal,
}

/// A grant approved or nominated during a run, ready to keep or persist.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecordedGrant {
    pub grant: GrantSpec,
    pub reason: String,
    pub source: GrantRecordSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<ApprovalScope>,
    #[serde(skip)]
    pub persist: Option<crate::PersistTarget>,
    pub workflow: String,
    pub workflow_dir: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub run_id: String,
    #[serde(skip, default)]
    pub workflow_root: std::path::PathBuf,
}

/// Turn a runtime action into a portable grant relative to `base`.
pub fn action_to_grant(action: &Action, scope: ApprovalScope, base: &Path) -> GrantSpec {
    let duration = match scope {
        ApprovalScope::Once => GrantDuration::Once,
        ApprovalScope::Run => GrantDuration::Ongoing,
    };
    let when = match action {
        Action::FsRead { path } | Action::FsWrite { path } => WhenSpec {
            path_within: Some(vec![rel_display(base, path)]),
            ..Default::default()
        },
        Action::ShellRun {
            program_name, cwd, ..
        } => WhenSpec {
            program: Some(vec![program_name.clone()]),
            dir: Some(vec![rel_display(base, cwd)]),
            ..Default::default()
        },
        Action::HttpRequest { host, .. } => WhenSpec {
            host: Some(vec![host.clone()]),
            ..Default::default()
        },
        Action::JudgeCall { provider, prompt } => WhenSpec {
            provider: Some(vec![provider.clone()]),
            prompt: (!prompt.is_empty()).then(|| vec![prompt.clone()]),
            ..Default::default()
        },
        Action::SecretUse { name } => WhenSpec {
            secret: Some(vec![name.clone()]),
            ..Default::default()
        },
        Action::WorkflowRun { target } => WhenSpec {
            target: Some(vec![target.clone()]),
            ..Default::default()
        },
        Action::Introspect { method } => WhenSpec {
            target: Some(vec![method.clone()]),
            ..Default::default()
        },
        Action::DraftsWrite { name, .. }
        | Action::DraftsCheck { name, .. }
        | Action::DraftsTest { name, .. } => WhenSpec {
            target: Some(vec![name.clone()]),
            ..Default::default()
        },
        Action::Mcp { server, tool, .. } => WhenSpec {
            server: (!server.is_empty()).then(|| vec![server.clone()]),
            tool: (!tool.is_empty()).then(|| vec![tool.clone()]),
            ..Default::default()
        },
        Action::Custom { name, .. } => WhenSpec {
            custom_name: Some(vec![name.clone()]),
            ..Default::default()
        },
        Action::DisableStrictMode => WhenSpec::default(),
    };
    GrantSpec {
        id: None,
        action: action.kind(),
        when,
        duration,
        max_uses: (scope == ApprovalScope::Once).then_some(1),
    }
}

/// Drop or narrow `grants` so each one stays inside `allow`. `allow` cannot add actions.
pub fn constrain_grants(grants: &[GrantSpec], allow: &[GrantSpec]) -> Vec<GrantSpec> {
    let mut out = Vec::new();
    for grant in grants {
        let caps: Vec<_> = allow
            .iter()
            .filter(|cap| cap.action == grant.action)
            .collect();
        if caps.is_empty() {
            continue;
        }
        if caps.iter().any(|cap| grant_is_covered(grant, cap)) {
            out.push(grant.clone());
            continue;
        }
        for cap in caps {
            out.push(intersect_grant(grant, cap));
        }
    }
    out
}

fn intersect_grant(grant: &GrantSpec, cap: &GrantSpec) -> GrantSpec {
    let duration = match (grant.duration, cap.duration) {
        (GrantDuration::Once, _) | (_, GrantDuration::Once) => GrantDuration::Once,
        _ => GrantDuration::Ongoing,
    };
    let max_uses = match (grant.max_uses, cap.max_uses) {
        (Some(left), Some(right)) => Some(left.min(right)),
        (Some(only), None) | (None, Some(only)) => Some(only),
        (None, None) => None,
    };
    GrantSpec {
        id: grant.id.clone(),
        action: grant.action,
        when: intersect_when(&grant.when, &cap.when),
        duration,
        max_uses,
    }
}

fn intersect_when(grant: &WhenSpec, cap: &WhenSpec) -> WhenSpec {
    WhenSpec {
        program: intersect_names(&grant.program, &cap.program),
        dir: intersect_paths(&grant.dir, &cap.dir),
        path_within: intersect_paths(&grant.path_within, &cap.path_within),
        host: intersect_hosts(&grant.host, &cap.host),
        provider: intersect_names(&grant.provider, &cap.provider),
        secret: intersect_names(&grant.secret, &cap.secret),
        custom_name: intersect_names(&grant.custom_name, &cap.custom_name),
        target: intersect_names(&grant.target, &cap.target),
        prompt: intersect_names(&grant.prompt, &cap.prompt),
        server: intersect_names(&grant.server, &cap.server),
        tool: intersect_names(&grant.tool, &cap.tool),
    }
}

fn intersect_paths(grant: &Option<Vec<String>>, cap: &Option<Vec<String>>) -> Option<Vec<String>> {
    match (grant, cap) {
        (None, None) => None,
        (Some(grant), None) => Some(grant.clone()),
        (None, Some(cap)) => Some(cap.clone()),
        (Some(grant), Some(cap)) => Some(narrow_path_list(cap, grant)),
    }
}

fn intersect_hosts(grant: &Option<Vec<String>>, cap: &Option<Vec<String>>) -> Option<Vec<String>> {
    match (grant, cap) {
        (None, None) => None,
        (Some(grant), None) => Some(grant.clone()),
        (None, Some(cap)) => Some(cap.clone()),
        (Some(grant), Some(cap)) => Some(narrow_host_list(cap, grant)),
    }
}

fn intersect_names(grant: &Option<Vec<String>>, cap: &Option<Vec<String>>) -> Option<Vec<String>> {
    match (grant, cap) {
        (None, None) => None,
        (Some(grant), None) => Some(grant.clone()),
        (None, Some(cap)) => Some(cap.clone()),
        (Some(grant), Some(cap)) => {
            if cap.iter().any(|item| item == "*") {
                Some(grant.clone())
            } else if grant.iter().any(|item| item == "*") {
                Some(cap.clone())
            } else {
                Some(
                    grant
                        .iter()
                        .filter(|item| cap.iter().any(|allowed| allowed == *item))
                        .cloned()
                        .collect(),
                )
            }
        }
    }
}

fn rel_display(base: &Path, path: &Path) -> String {
    match path.strip_prefix(base) {
        Ok(rel) => {
            let text = rel.to_string_lossy().replace('\\', "/");
            if text.is_empty() {
                "./".into()
            } else {
                format!("./{text}")
            }
        }
        Err(_) => path.display().to_string().replace('\\', "/"),
    }
}
