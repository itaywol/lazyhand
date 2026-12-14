use lazyhand_format::{
    ApprovalRuleSpec, FolderLimitsSpec, GrantDuration, GrantSpec, RuleEffect, action_covers,
    capability_doc, format_grant,
};

use crate::capabilities::fault::{fault_kinds, fault_table_shape, raises_fault_table};

pub(crate) struct AgentBrief<'a> {
    pub harness: &'a str,
    pub prompt: &'a str,
    pub allow: &'a [String],
    pub grants: &'a [GrantSpec],
    pub rules: &'a [ApprovalRuleSpec],
    pub channel: &'a str,
    pub steps: u32,
    pub tokens: u64,
    pub timeout_ms: u64,
    pub depth_left: u32,
    pub folders: &'a FolderLimitsSpec,
    pub hosts: &'a [String],
    pub fuller: bool,
}

pub(crate) fn render_agent_brief(brief: &AgentBrief<'_>) -> String {
    let mut lines = Vec::new();
    lines.push(format!(
        "Harness {}, prompt {}.",
        brief.harness, brief.prompt
    ));
    lines.push(format!(
        "Budgets: steps {}, tokens {}, timeout {}.",
        brief.steps,
        brief.tokens,
        timeout_label(brief.timeout_ms)
    ));

    if !brief.allow.is_empty() {
        lines.push("Tools:".into());
        for name in brief.allow {
            lines.push(tool_line(name, brief));
        }
    }

    if allows_fs(brief.allow) {
        lines.push(format!(
            "Folders: read {} write {}.",
            join_paths(&brief.folders.read),
            join_paths(&brief.folders.write)
        ));
    }
    if brief.allow.iter().any(|name| name == "http.request") {
        lines.push(format!("Hosts: {}.", join_paths(brief.hosts)));
    }
    if let Some(line) = approval_line(brief) {
        lines.push(line);
    }
    if brief.allow.iter().any(|name| name == "harness.run") {
        lines.push(format!("Depth left: {}.", brief.depth_left));
    }
    if brief.allow.iter().any(|name| raises_fault_table(name)) {
        let mut line = format!("Errors: {}.", fault_table_shape());
        if brief.fuller {
            line.push_str(&format!(" kind: {}.", fault_kinds().join(", ")));
        }
        lines.push(line);
    }

    lines.join("\n")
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

fn allows_fs(allow: &[String]) -> bool {
    allow.iter().any(|name| name.starts_with("fs."))
}

fn join_paths(paths: &[String]) -> String {
    if paths.is_empty() {
        "none".into()
    } else {
        paths.join(", ")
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
                harness: "demo",
                prompt: "worker",
                allow: &self.allow,
                grants: &self.grants,
                rules: &self.rules,
                channel: "terminal",
                steps: 4,
                tokens: 1000,
                timeout_ms: 30_000,
                depth_left: 6,
                folders: &self.folders,
                hosts: &self.hosts,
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
        assert!(text.contains("Folders:"));
        assert!(text.contains("Errors:"));
        assert!(!text.contains("Depth left"));
        assert!(!text.contains("Hosts:"));
        assert!(!text.contains("Approvals:"));
    }

    #[test]
    fn no_tools_is_identity_and_budgets_only() {
        let narrow = render_agent_brief(&Fixture::new(vec![], vec![], vec![]).brief(false));
        assert!(narrow.starts_with("Harness demo, prompt worker."));
        assert!(narrow.contains("Budgets: steps 4, tokens 1000, timeout 30s."));
        assert!(!narrow.contains("Tools:"));
        assert!(!narrow.contains("Errors:"));
        assert!(!narrow.contains("Folders:"));
        assert!(!narrow.contains("shell.run"));
        let wide_allow = vec![
            "fs.read".into(),
            "drafts.write".into(),
            "harness.run".into(),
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
        let allow = vec!["shell.run".into(), "harness.run".into()];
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
        let granted = render_agent_brief(
            &Fixture::new(allow, vec![grant(ActionKind::ShellRun, None)], rules).brief(false),
        );
        assert!(!granted.contains("Approvals:"));
    }

    #[test]
    fn evolve_prompt_has_no_registry_signature() {
        let source = include_str!("../../../lazyhand-cli/templates/starter/prompts/evolve.md");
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
