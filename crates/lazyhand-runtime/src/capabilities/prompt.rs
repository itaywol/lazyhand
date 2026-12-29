use std::time::{SystemTime, UNIX_EPOCH};

use lazyhand_format::{
    ActionKind, ApprovalRuleSpec, FolderLimitsSpec, GrantDuration, GrantSpec, RuleEffect,
    WorkflowPackage, Workspace, action_covers, capability_doc, format_grant,
};

use crate::capabilities::fault::{
    KIND_CAPABILITY, KIND_CHILD, KIND_DENIED, KIND_LIMIT, KIND_TIMEOUT, fault_table_shape,
    raises_fault_table,
};

pub(crate) struct AgentBrief<'a> {
    pub workflow: &'a str,
    pub workflow_version: &'a str,
    pub runtime_version: &'a str,
    pub utc_date: &'a str,
    pub model: &'a str,
    pub os_name: &'a str,
    pub prompt: &'a str,
    pub allow: &'a [String],
    pub grants: &'a [GrantSpec],
    pub rules: &'a [ApprovalRuleSpec],
    pub channel: &'a str,
    pub providers: &'a [String],
    pub judge_calls: u32,
    pub steps: u32,
    pub tokens: u64,
    pub timeout_ms: u64,
    pub depth_left: u32,
    pub folders: &'a FolderLimitsSpec,
    pub hosts: &'a [String],
    /// `(name, description)` for workflows this call may run. Description may be empty.
    pub workflows: &'a [(String, String)],
    pub fuller: bool,
}

pub(crate) struct ProjectSemantics<'a> {
    pub run_dir: &'a str,
    pub source: &'a str,
    pub restricted: bool,
    pub authoring: bool,
}

pub(crate) fn render_agent_brief(brief: &AgentBrief<'_>) -> String {
    let mut lines = Vec::new();
    lines.push(format!(
        "Workflow {} {}, prompt {}.",
        brief.workflow, brief.workflow_version, brief.prompt
    ));
    lines.push(format!(
        "lazyhand {}, {} UTC.",
        brief.runtime_version, brief.utc_date
    ));
    if !brief.model.is_empty() {
        lines.push(format!("Model: {}.", brief.model));
    }
    let mut budgets = format!(
        "Budgets: steps {}, tokens {}, timeout {}",
        brief.steps,
        brief.tokens,
        timeout_label(brief.timeout_ms)
    );
    if brief.allow.iter().any(|name| name == "judge") {
        budgets.push_str(&format!(", judge calls {}", brief.judge_calls));
    }
    budgets.push('.');
    lines.push(budgets);

    if !brief.allow.is_empty() {
        lines.push("Tools:".into());
        for name in brief.allow {
            lines.push(tool_line(name, brief));
        }
    }

    if let Some(line) = folder_line(brief) {
        lines.push(line);
    }
    if brief.allow.iter().any(|name| name == "http.request") {
        lines.push(format!("Hosts: {}.", join_paths(brief.hosts)));
    }
    if brief.allow.iter().any(|name| name == "shell.run") {
        lines.push(format!("OS: {}.", brief.os_name));
    }
    if brief.allow.iter().any(|name| name == "judge") && !brief.providers.is_empty() {
        lines.push(format!("Providers: {}.", brief.providers.join(", ")));
    }
    if let Some(line) = approval_line(brief) {
        lines.push(line);
    }
    if brief.allow.iter().any(|name| name == "workflow.run") {
        lines.push(format!("Depth left: {}.", brief.depth_left));
        lines.push("Workflows:".into());
        if brief.workflows.is_empty() {
            lines.push("- none".into());
        }
        for (name, description) in brief.workflows {
            if brief.fuller && !description.is_empty() {
                lines.push(format!("- {name}: {description}"));
            } else {
                lines.push(format!("- {name}"));
            }
        }
    }
    if let Some(line) = error_line(brief) {
        lines.push(line);
    }

    lines.join("\n")
}

pub(crate) fn render_agent_brief_with_project(
    brief: &AgentBrief<'_>,
    project: Option<&ProjectSemantics<'_>>,
) -> String {
    let mut text = render_agent_brief(brief);
    if let Some(project) = project {
        text.push('\n');
        text.push_str(&project_semantics_line(project));
    }
    text
}

pub(crate) fn project_semantics_line(project: &ProjectSemantics<'_>) -> String {
    let mut line = format!(
        "Project: run in `{}`; workflow source `{}`.",
        project.run_dir, project.source
    );
    if project.restricted {
        line.push_str(" Restricted project run.");
    }
    if project.authoring {
        line.push_str(
            " Authoring drafts into the confirmed destination workspace after plan approval.",
        );
    }
    line
}

pub(crate) fn use_fuller_block(window: u64, used: u64, reserve: u64, fuller: &str) -> bool {
    used.saturating_add(estimate_text(fuller))
        .saturating_add(reserve)
        <= window
}

pub(crate) fn estimate_text(text: &str) -> u64 {
    let chars = text.chars().count() as u64;
    if chars == 0 { 1 } else { chars.div_ceil(4) }
}

fn tool_line(name: &str, brief: &AgentBrief<'_>) -> String {
    let Some(doc) = capability_doc(name) else {
        return format!("- {name}");
    };
    if !brief.fuller {
        return format!("- {name}");
    }
    let mut line = format!("- {name}: {}. {}", doc.signature, doc.notes);
    if let Some(action) = doc.action {
        let hints: Vec<_> = brief
            .grants
            .iter()
            .filter(|grant| action_covers(&grant.action.to_string(), action))
            .map(grant_constraint)
            .filter(|hint| !hint.is_empty())
            .collect();
        if !hints.is_empty() {
            line.push_str(". ");
            line.push_str(&hints.join("; "));
        }
    }
    line
}

fn grant_constraint(grant: &GrantSpec) -> String {
    let full = format_grant(grant);
    let prefix = format!("{} ", grant.action);
    let rest = full.strip_prefix(&prefix).unwrap_or(full.as_str());
    let rest = if grant.duration == GrantDuration::Ongoing && grant.max_uses.is_none() {
        rest.trim_end_matches(" duration=ongoing")
            .trim_end_matches("duration=ongoing")
    } else {
        rest
    };
    rest.trim().to_string()
}

fn approval_line(brief: &AgentBrief<'_>) -> Option<String> {
    let mut actions = Vec::new();
    for name in brief.allow {
        let Some(doc) = capability_doc(name) else {
            continue;
        };
        let Some(action) = doc.action else {
            continue;
        };
        let granted = brief
            .grants
            .iter()
            .any(|grant| action_covers(&grant.action.to_string(), action));
        if granted {
            continue;
        }
        let asks = brief.rules.iter().any(|rule| {
            rule.effect != RuleEffect::Deny && action_covers(&rule.action.to_string(), action)
        });
        if asks {
            actions.push(name.as_str());
        }
    }
    if actions.is_empty() {
        return None;
    }
    Some(format!(
        "Approvals: {} via {}.",
        actions.join(", "),
        brief.channel
    ))
}

fn folder_line(brief: &AgentBrief<'_>) -> Option<String> {
    let read = brief
        .allow
        .iter()
        .any(|name| matches!(name.as_str(), "fs.read" | "fs.list" | "fs.exists"));
    let write = brief.allow.iter().any(|name| name == "fs.write");
    match (read, write) {
        (false, false) => None,
        (true, false) => Some(format!(
            "Folders: read {}.",
            quote_paths(&brief.folders.read)
        )),
        (false, true) => Some(format!(
            "Folders: write {}.",
            quote_paths(&brief.folders.write)
        )),
        (true, true) => Some(format!(
            "Folders: read {} write {}.",
            quote_paths(&brief.folders.read),
            quote_paths(&brief.folders.write)
        )),
    }
}

fn error_line(brief: &AgentBrief<'_>) -> Option<String> {
    if !brief.allow.iter().any(|name| raises_fault_table(name)) {
        return None;
    }
    let mut kinds = vec![KIND_DENIED, KIND_CAPABILITY, KIND_TIMEOUT, KIND_LIMIT];
    if brief.allow.iter().any(|name| name == "workflow.run") {
        kinds.push(KIND_CHILD);
    }
    let mut line = format!("Errors: {}.", fault_table_shape());
    if brief.fuller {
        line.push_str(" kind: ");
        line.push_str(&kinds.join(", "));
        line.push('.');
    }
    Some(line)
}

/// Other workspace members this call may `workflow.run`. An open grant lists every member
/// except this workflow. A `when.target` list keeps only those names.
pub(crate) fn callable_workflows(
    workspace: Option<&Workspace>,
    self_name: &str,
    grants: &[GrantSpec],
) -> Vec<(String, String)> {
    let Some(workspace) = workspace else {
        return Vec::new();
    };
    let Ok(members) = workspace.members() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for member in members {
        if member.name == self_name || !workflow_target_allowed(grants, &member.name) {
            continue;
        }
        let description = camino::Utf8Path::from_path(&member.dir)
            .and_then(|path| WorkflowPackage::load(path).ok())
            .and_then(|pkg| pkg.manifest.description)
            .unwrap_or_default();
        out.push((member.name, description));
    }
    out
}

fn workflow_target_allowed(grants: &[GrantSpec], name: &str) -> bool {
    let run_grants: Vec<_> = grants
        .iter()
        .filter(|grant| grant.action == ActionKind::WorkflowRun)
        .collect();
    if run_grants.is_empty() || run_grants.iter().any(|grant| grant.when.target.is_none()) {
        return true;
    }
    run_grants.iter().any(|grant| {
        grant.when.target.as_ref().is_some_and(|targets| {
            targets
                .iter()
                .any(|target| target.trim().trim_start_matches("./") == name)
        })
    })
}

pub(crate) fn utc_date() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    utc_date_from_unix(secs)
}

fn utc_date_from_unix(secs: u64) -> String {
    let z = (secs / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!("{year:04}-{month:02}-{day:02}")
}

fn join_paths(paths: &[String]) -> String {
    if paths.is_empty() {
        "none".into()
    } else {
        paths.join(", ")
    }
}

fn quote_paths(paths: &[String]) -> String {
    if paths.is_empty() {
        "none".into()
    } else {
        paths
            .iter()
            .map(|path| format!("\"{path}\""))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn timeout_label(ms: u64) -> String {
    if ms.is_multiple_of(1000) {
        format!("{}s", ms / 1000)
    } else {
        format!("{ms}ms")
    }
}

#[cfg(test)]
mod tests {
    use lazyhand_format::{
        ActionKind, ApprovalRuleSpec, FolderLimitsSpec, GrantDuration, GrantSpec, RuleEffect,
        WhenSpec, capability_docs,
    };

    use super::*;

    fn grant(action: ActionKind, path: Option<&str>) -> GrantSpec {
        GrantSpec {
            id: None,
            action,
            when: WhenSpec {
                path_within: path.map(|value| vec![value.into()]),
                ..WhenSpec::default()
            },
            duration: GrantDuration::Ongoing,
            max_uses: None,
        }
    }

    struct Fixture {
        allow: Vec<String>,
        grants: Vec<GrantSpec>,
        rules: Vec<ApprovalRuleSpec>,
        folders: FolderLimitsSpec,
        hosts: Vec<String>,
    }

    impl Fixture {
        fn new(allow: Vec<String>, grants: Vec<GrantSpec>, rules: Vec<ApprovalRuleSpec>) -> Self {
            Self {
                allow,
                grants,
                rules,
                folders: FolderLimitsSpec {
                    read: vec!["./".into()],
                    write: vec!["./work".into()],
                },
                hosts: vec!["api.example.com".into()],
            }
        }

        fn brief(&self, fuller: bool) -> AgentBrief<'_> {
            AgentBrief {
                workflow: "demo",
                workflow_version: "0.1.0",
                runtime_version: "0.1.0",
                utc_date: "2026-12-14",
                model: "",
                os_name: "linux",
                prompt: "worker",
                allow: &self.allow,
                grants: &self.grants,
                rules: &self.rules,
                channel: "terminal",
                providers: &[],
                judge_calls: 20,
                steps: 4,
                tokens: 1000,
                timeout_ms: 30_000,
                depth_left: 6,
                folders: &self.folders,
                hosts: &self.hosts,
                workflows: &[],
                fuller,
            }
        }
    }

    #[test]
    fn fs_read_and_drafts_write_lists_those_tools_only() {
        let allow = vec!["fs.read".into(), "drafts.write".into()];
        let grants = vec![
            grant(ActionKind::FsRead, Some("./")),
            grant(ActionKind::DraftsWrite, None),
        ];
        let text = render_agent_brief(&Fixture::new(allow, grants, vec![]).brief(true));
        assert!(text.contains("- fs.read:"));
        assert!(text.contains("path_within=./"));
        assert!(!text.contains("duration="));
        assert!(text.contains("- drafts.write:"));
        assert!(text.contains("manifest.yaml"));
        assert!(!text.contains("shell.run"));
        assert_eq!(text.matches("\n- ").count(), 2);
        assert!(text.contains("Folders: read \"./\""));
        assert!(!text.contains("write "));
        assert!(text.contains("Errors:"));
        assert!(!text.contains("child_failed"));
        assert!(!text.contains("Depth left"));
        assert!(!text.contains("Hosts:"));
        assert!(!text.contains("Approvals:"));
    }

    #[test]
    fn no_tools_is_identity_and_budgets_only() {
        let narrow = render_agent_brief(&Fixture::new(vec![], vec![], vec![]).brief(false));
        assert!(narrow.starts_with("Workflow demo 0.1.0, prompt worker."));
        assert!(narrow.contains("lazyhand 0.1.0, 2026-12-14 UTC."));
        assert!(narrow.contains("Budgets: steps 4, tokens 1000, timeout 30s."));
        assert!(!narrow.contains("Tools:"));
        assert!(!narrow.contains("Errors:"));
        assert!(!narrow.contains("Folders:"));
        assert!(!narrow.contains("shell.run"));
        let wide_allow = vec![
            "fs.read".into(),
            "drafts.write".into(),
            "workflow.run".into(),
        ];
        let wide = render_agent_brief(&Fixture::new(wide_allow, vec![], vec![]).brief(true));
        assert!(narrow.len() < wide.len() / 2);
    }

    #[test]
    fn compact_when_headroom_is_low() {
        let fuller = "x".repeat(400);
        assert!(!use_fuller_block(100, 40, 20, &fuller));
        assert!(use_fuller_block(10_000, 40, 20, &fuller));
        let allow = vec!["fs.read".into()];
        let fixture = Fixture::new(allow, vec![], vec![]);
        let compact = render_agent_brief(&fixture.brief(false));
        let full = render_agent_brief(&fixture.brief(true));
        assert!(compact.contains("- fs.read\n") || compact.ends_with("- fs.read"));
        assert!(!compact.contains("fs.read(path)"));
        assert!(full.contains("fs.read(path) -> string"));
        assert!(estimate_text(&full) > estimate_text(&compact));
    }

    #[test]
    fn approval_and_depth_follow_the_allow_list() {
        let allow = vec!["shell.run".into(), "workflow.run".into()];
        let rules = vec![ApprovalRuleSpec {
            id: None,
            action: ActionKind::ShellRun,
            when: WhenSpec::default(),
            channel: Some("terminal".into()),
            effect: RuleEffect::Ask,
            reason: None,
        }];
        let text =
            render_agent_brief(&Fixture::new(allow.clone(), vec![], rules.clone()).brief(false));
        assert!(text.contains("Approvals: shell.run via terminal."));
        assert!(text.contains("Depth left: 6."));
        assert!(text.contains("OS: linux."));
        assert!(text.contains("Workflows:\n- none"));
        let granted = render_agent_brief(
            &Fixture::new(allow, vec![grant(ActionKind::ShellRun, None)], rules).brief(false),
        );
        assert!(!granted.contains("Approvals:"));
    }

    #[test]
    fn project_semantics_describe_target_and_source() {
        let fixture = Fixture::new(vec![], vec![], vec![]);
        let brief = fixture.brief(false);
        let plain = render_agent_brief(&brief);
        let with_project = render_agent_brief_with_project(
            &brief,
            Some(&ProjectSemantics {
                run_dir: "/tmp/project",
                source: "/tmp/ws/workflows/demo",
                restricted: true,
                authoring: true,
            }),
        );
        assert!(!plain.contains("Project:"));
        assert!(with_project.starts_with(&plain));
        assert!(with_project.contains("run in `/tmp/project`"));
        assert!(with_project.contains("workflow source `/tmp/ws/workflows/demo`"));
        assert!(with_project.contains("Restricted project run."));
        assert!(with_project.contains(
            "Authoring drafts into the confirmed destination workspace after plan approval."
        ));
    }

    #[test]
    fn utc_date_is_days_since_epoch() {
        assert_eq!(utc_date_from_unix(0), "1970-01-01");
        assert_eq!(utc_date_from_unix(86_400), "1970-01-02");
    }

    #[test]
    fn evolve_prompt_has_no_registry_signature() {
        let source = include_str!(
            "../../../lazyhand-cli/templates/self-evolving-workflow/workflows/root/prompts/evolve.md"
        );
        let system = source
            .split_once("## System\n")
            .and_then(|(_, rest)| rest.split_once("\n## User"))
            .map(|(system, _)| system)
            .unwrap_or(source);
        for doc in capability_docs() {
            assert!(
                !system.contains(doc.signature),
                "evolve.md repeats `{}`",
                doc.signature
            );
        }
    }
}
