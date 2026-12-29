use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use lazyhand_format::{
    ActionKind, ApprovalConfigSpec, ApprovalRuleSpec, GrantDuration, GrantSpec, LimitsSpec,
    RuleEffect, WhenSpec,
};

use super::*;
use crate::approval::{ApprovalOutcome, AutoChannel, ScriptedChannel};
use crate::engine::PolicyEngine;
use crate::limits::{AccessMode, HostEnforcer};
use crate::{ApprovalScope, PathResolver, PermissionRequest};

fn engine_at(root: &Path, grants: &[GrantSpec], approvals: ApprovalConfigSpec) -> PolicyEngine {
    engine_with_channel(root, grants, approvals, None)
}

fn engine_with_channel(
    root: &Path,
    grants: &[GrantSpec],
    approvals: ApprovalConfigSpec,
    channel: Option<Arc<dyn crate::ApprovalChannel>>,
) -> PolicyEngine {
    let resolver = PathResolver::new(root, HashMap::new());
    let mut limits = LimitsSpec::default();
    limits.folders.read = vec!["./".into()];
    limits.folders.write = vec!["./".into()];
    let enforcer = Arc::new(HostEnforcer::new(&limits, &resolver));
    PolicyEngine::new(grants, &approvals, resolver, enforcer, channel, root).unwrap()
}

fn grant(action: ActionKind, path: Option<&str>) -> GrantSpec {
    GrantSpec {
        id: Some(format!("{action}")),
        action,
        when: WhenSpec {
            path_within: path.map(|p| vec![p.into()]),
            ..Default::default()
        },
        duration: GrantDuration::Ongoing,
        max_uses: None,
    }
}

fn ask_write() -> ApprovalConfigSpec {
    ApprovalConfigSpec {
        default_channel: Some("terminal".into()),
        channels: Default::default(),
        rules: vec![ApprovalRuleSpec {
            id: Some("ask-write".into()),
            action: ActionKind::FsWrite,
            when: WhenSpec::default(),
            channel: Some("terminal".into()),
            effect: RuleEffect::Ask,
            reason: None,
        }],
    }
}

fn empty_approvals() -> ApprovalConfigSpec {
    ApprovalConfigSpec {
        default_channel: Some("terminal".into()),
        channels: Default::default(),
        rules: Vec::new(),
    }
}

#[test]
fn restricted_reads_stay_in_project_or_package() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    let package = tmp.path().join("package");
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::create_dir_all(&package).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(project.join("src/lib.rs"), "ok").unwrap();
    std::fs::write(package.join("workflow.lua"), "ok").unwrap();
    std::fs::write(outside.join("secret.txt"), "nope").unwrap();

    let mut engine = engine_at(
        &project,
        &[grant(ActionKind::FsRead, Some("./"))],
        empty_approvals(),
    );
    engine.restrict_project(&project, &package, None, None, None);

    let project_file = engine.resolver().resolve_path("./src/lib.rs").unwrap();
    assert!(matches!(
        engine.evaluate(&Action::FsRead { path: project_file }),
        crate::Verdict::Allow { .. }
    ));

    let package_file = dunce::canonicalize(package.join("workflow.lua")).unwrap();
    engine
        .check_path_limit(&package_file, AccessMode::Read, false)
        .unwrap();
    assert!(
        engine
            .restricted_denial(&Action::FsRead {
                path: package_file.clone()
            })
            .is_none()
    );
    assert!(
        engine
            .check_path_limit(&package_file, AccessMode::Write, true)
            .is_err()
    );

    let leaked = dunce::canonicalize(outside.join("secret.txt")).unwrap();
    assert!(matches!(
        engine.evaluate(&Action::FsRead { path: leaked }),
        crate::Verdict::Deny { .. }
    ));
}

#[test]
fn restricted_writes_protect_metadata_git_and_package() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    let package = project.join("workflows/root");
    std::fs::create_dir_all(package.join("prompts")).unwrap();
    std::fs::create_dir_all(project.join(".git")).unwrap();
    std::fs::create_dir_all(project.join("work")).unwrap();
    std::fs::write(package.join("manifest.yaml"), "name: root").unwrap();
    std::fs::write(project.join("manifest.yaml"), "ordinary").unwrap();
    std::fs::write(project.join("lazyhand.toml"), "[workspace]").unwrap();

    let mut engine = engine_at(
        &project,
        &[grant(ActionKind::FsWrite, Some("./"))],
        empty_approvals(),
    );
    engine.restrict_project(&project, &package, None, None, None);

    let ordinary = engine.resolver().resolve_path("./manifest.yaml").unwrap();
    assert!(matches!(
        engine.evaluate(&Action::FsWrite { path: ordinary }),
        crate::Verdict::Allow { .. }
    ));
    let work = engine.resolver().resolve_path("./work/out.txt").unwrap();
    assert!(matches!(
        engine.evaluate(&Action::FsWrite { path: work }),
        crate::Verdict::Allow { .. }
    ));

    for denied in [
        "./workflows/root/manifest.yaml",
        "./workflows/root/prompts/a.md",
        "./.git/config",
        "./lazyhand.toml",
        "./_drafts/x/workflow.lua",
    ] {
        let path = engine
            .resolver()
            .resolve_path(denied)
            .unwrap_or_else(|_| project.join(denied.trim_start_matches("./")));
        assert!(
            matches!(
                engine.evaluate(&Action::FsWrite { path }),
                crate::Verdict::Deny { .. }
            ),
            "{denied}"
        );
    }
}

#[cfg(unix)]
#[test]
fn restricted_symlink_escape_is_denied() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("secret.txt"), "nope").unwrap();
    std::os::unix::fs::symlink(outside.join("secret.txt"), project.join("link.txt")).unwrap();

    let mut engine = engine_at(
        &project,
        &[grant(ActionKind::FsRead, Some("./"))],
        empty_approvals(),
    );
    engine.restrict_project(&project, &project, None, None, None);
    let linked = engine.resolver().resolve_path("./link.txt").unwrap();
    assert!(matches!(
        engine.evaluate(&Action::FsRead {
            path: linked.clone()
        }),
        crate::Verdict::Deny { .. }
    ));
    assert!(
        engine
            .check_path_limit(&linked, AccessMode::Read, true)
            .is_err()
    );
}

#[tokio::test]
async fn restricted_channel_approval_cannot_bypass_folder_limits_or_ceiling() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    std::fs::create_dir_all(project.join("work")).unwrap();
    let outside = tmp.path().join("outside.txt");
    std::fs::write(&outside, "nope").unwrap();

    let resolver = PathResolver::new(&project, HashMap::new());
    let mut limits = LimitsSpec::default();
    limits.folders.read = vec!["./".into()];
    limits.folders.write = vec!["./work".into()];
    let enforcer = Arc::new(HostEnforcer::new(&limits, &resolver));
    let mut engine = PolicyEngine::new(
        &[],
        &ask_write(),
        resolver,
        enforcer,
        Some(Arc::new(AutoChannel::allow())),
        &project,
    )
    .unwrap();
    engine.restrict_project(&project, &project, None, None, None);

    let allowed = engine.resolver().resolve_path("./work/ok.txt").unwrap();
    let rec = engine
        .authorize(
            Action::FsWrite {
                path: allowed.clone(),
            },
            "run",
            "write",
        )
        .await
        .unwrap();
    assert!(rec.approved_by_channel);
    engine
        .check_path_limit(&allowed, AccessMode::Write, true)
        .unwrap();

    let blocked = engine.resolver().resolve_path("./secret.txt").unwrap();
    assert!(
        engine
            .authorize(
                Action::FsWrite {
                    path: blocked.clone()
                },
                "run",
                "write"
            )
            .await
            .is_err()
    );
    assert!(
        engine
            .check_path_limit(&blocked, AccessMode::Write, true)
            .is_err()
    );

    let escaped = dunce::canonicalize(&outside).unwrap();
    let err = engine
        .authorize(Action::FsWrite { path: escaped }, "run", "write")
        .await
        .unwrap_err();
    assert!(matches!(err, crate::PermissionError::Denied { .. }));
}

#[tokio::test]
async fn legacy_channel_approval_still_bypasses_own_folder_limits() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("work")).unwrap();
    let resolver = PathResolver::new(root, HashMap::new());
    let mut limits = LimitsSpec::default();
    limits.folders.write = vec!["./work".into()];
    let enforcer = Arc::new(HostEnforcer::new(&limits, &resolver));
    let engine = PolicyEngine::new(
        &[],
        &ask_write(),
        resolver.clone(),
        enforcer,
        Some(Arc::new(AutoChannel::allow())),
        root,
    )
    .unwrap();
    let outside = resolver.resolve_path("./secret.txt").unwrap();
    let rec = engine
        .authorize(
            Action::FsWrite {
                path: outside.clone(),
            },
            "run",
            "write",
        )
        .await
        .unwrap();
    assert!(rec.approved_by_channel);
    engine
        .check_path_limit(&outside, AccessMode::Write, true)
        .unwrap();
}

#[tokio::test]
async fn restricted_strict_mode_cannot_be_disabled() {
    let tmp = tempfile::tempdir().unwrap();
    let mut engine = engine_with_channel(
        tmp.path(),
        &[],
        empty_approvals(),
        Some(Arc::new(AutoChannel::allow())),
    );
    engine.restrict_project(tmp.path(), tmp.path(), None, None, None);
    assert!(matches!(
        engine.evaluate(&Action::DisableStrictMode),
        crate::Verdict::Deny { .. }
    ));
    assert!(
        engine
            .authorize(Action::DisableStrictMode, "run", "loosen")
            .await
            .is_err()
    );
    assert!(!engine.permits_action_kind(ActionKind::DisableStrictMode));
}

#[tokio::test]
async fn restricted_elevation_and_request_cannot_widen() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("note.txt"), "ok").unwrap();
    let mut engine = engine_with_channel(
        tmp.path(),
        &[grant(ActionKind::FsRead, Some("./"))],
        empty_approvals(),
        Some(Arc::new(AutoChannel::allow())),
    );
    engine.restrict_project(tmp.path(), tmp.path(), None, None, None);

    let path = engine.resolver().resolve_path("./note.txt").unwrap();
    let write = Action::FsWrite { path: path.clone() };
    assert!(
        engine
            .elevate(write.clone(), "elevate", "run")
            .await
            .is_err()
    );
    let (outcome, _) = engine
        .request(
            PermissionRequest {
                action: write,
                reason: "need write".into(),
                details: serde_json::Value::Null,
                scope: ApprovalScope::Once,
            },
            "run",
        )
        .await;
    assert_eq!(outcome, ApprovalOutcome::Denied);

    let mut asking = engine_with_channel(
        tmp.path(),
        &[],
        ask_write(),
        Some(Arc::new(ScriptedChannel::from_queue([
            ApprovalOutcome::Approved,
        ]))),
    );
    asking.restrict_project(tmp.path(), tmp.path(), None, None, None);
    asking
        .elevate(Action::FsWrite { path }, "declared ask may elevate", "run")
        .await
        .unwrap();
}

#[tokio::test]
async fn parent_deny_and_delegation_survive_child_elevation() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("work")).unwrap();
    std::fs::write(tmp.path().join("work/a.txt"), "a").unwrap();

    let parent_approvals = ApprovalConfigSpec {
        default_channel: Some("terminal".into()),
        channels: Default::default(),
        rules: vec![ApprovalRuleSpec {
            id: Some("deny-write".into()),
            action: ActionKind::FsWrite,
            when: WhenSpec::default(),
            channel: None,
            effect: RuleEffect::Deny,
            reason: Some("parent denies writes".into()),
        }],
    };
    let mut parent = engine_at(tmp.path(), &[], parent_approvals);
    parent.restrict_project(tmp.path(), tmp.path(), None, None, None);
    let parent = Arc::new(parent);

    let mut child = engine_with_channel(
        tmp.path(),
        &[grant(ActionKind::FsWrite, Some("./work"))],
        empty_approvals(),
        Some(Arc::new(AutoChannel::allow())),
    );
    let delegated = [grant(ActionKind::FsRead, Some("./"))];
    child.restrict_project(
        tmp.path(),
        tmp.path(),
        None,
        Some(Arc::clone(&parent)),
        Some(&delegated),
    );

    let path = child.resolver().resolve_path("./work/a.txt").unwrap();
    assert!(matches!(
        child.evaluate(&Action::FsWrite { path: path.clone() }),
        crate::Verdict::Deny { .. }
    ));
    assert!(
        child
            .elevate(Action::FsWrite { path }, "child write", "run")
            .await
            .is_err()
    );
    assert!(!child.permits_action_kind(ActionKind::FsWrite));
}

#[test]
fn drafts_require_authorized_staging() {
    let tmp = tempfile::tempdir().unwrap();
    let drafts = tmp.path().join("_drafts");
    std::fs::create_dir_all(drafts.join("demo")).unwrap();
    let mut engine = engine_at(
        tmp.path(),
        &[grant(ActionKind::DraftsWrite, None)],
        empty_approvals(),
    );
    engine.restrict_project(tmp.path(), tmp.path(), None, None, None);
    let path = drafts.join("demo/workflow.lua");
    assert!(matches!(
        engine.evaluate(&Action::DraftsWrite {
            name: "demo".into(),
            rel: "workflow.lua".into(),
            path: path.clone(),
        }),
        crate::Verdict::Deny { .. }
    ));

    engine.restrict_project(tmp.path(), tmp.path(), Some(&drafts), None, None);
    assert!(matches!(
        engine.evaluate(&Action::DraftsWrite {
            name: "demo".into(),
            rel: "workflow.lua".into(),
            path,
        }),
        crate::Verdict::Allow { .. }
    ));
    assert!(matches!(
        engine.evaluate(&Action::DraftsWrite {
            name: "demo".into(),
            rel: "workflow.lua".into(),
            path: tmp.path().join("outside.lua"),
        }),
        crate::Verdict::Deny { .. }
    ));
}

#[test]
fn restricted_shell_cwd_must_stay_in_project() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let mut engine = engine_at(
        &project,
        &[GrantSpec {
            id: Some("shell".into()),
            action: ActionKind::ShellRun,
            when: WhenSpec::default(),
            duration: GrantDuration::Ongoing,
            max_uses: None,
        }],
        empty_approvals(),
    );
    engine.restrict_project(&project, &project, None, None, None);
    let inside = engine.resolver().resolve_path("./").unwrap();
    assert!(matches!(
        engine.evaluate(&Action::ShellRun {
            program: PathBuf::from("/bin/echo"),
            program_name: "echo".into(),
            args: vec![],
            cwd: inside,
        }),
        crate::Verdict::Allow { .. }
    ));
    assert!(matches!(
        engine.evaluate(&Action::ShellRun {
            program: PathBuf::from("/bin/echo"),
            program_name: "echo".into(),
            args: vec![],
            cwd: dunce::canonicalize(&outside).unwrap(),
        }),
        crate::Verdict::Deny { .. }
    ));
}

#[tokio::test]
async fn once_grant_is_consumed_only_on_authorize() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("note.txt"), "ok").unwrap();
    let mut engine = engine_at(
        tmp.path(),
        &[GrantSpec {
            id: Some("read-once".into()),
            action: ActionKind::FsRead,
            when: WhenSpec {
                path_within: Some(vec!["./".into()]),
                ..Default::default()
            },
            duration: GrantDuration::Once,
            max_uses: None,
        }],
        empty_approvals(),
    );
    engine.restrict_project(tmp.path(), tmp.path(), None, None, None);
    let path = engine.resolver().resolve_path("./note.txt").unwrap();
    let action = Action::FsRead { path };
    assert!(matches!(
        engine.evaluate(&action),
        crate::Verdict::Allow { .. }
    ));
    assert!(matches!(
        engine.evaluate(&action),
        crate::Verdict::Allow { .. }
    ));
    let engine = Arc::new(engine);
    let mut child = engine_at(
        tmp.path(),
        &[grant(ActionKind::FsRead, Some("./"))],
        empty_approvals(),
    );
    child.restrict_project(
        tmp.path(),
        tmp.path(),
        None,
        Some(Arc::clone(&engine)),
        None,
    );
    child
        .authorize(action.clone(), "run", "read")
        .await
        .unwrap();
    assert!(
        child
            .authorize(action.clone(), "run", "read")
            .await
            .is_err()
    );
    assert!(matches!(
        engine.evaluate(&action),
        crate::Verdict::Deny { .. }
    ));
}

#[test]
fn host_store_inside_project_stays_denied() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    let store = project.join("host-state");
    std::fs::create_dir_all(store.join("nested")).unwrap();
    std::fs::write(store.join("nested/secret.txt"), "nope").unwrap();
    std::fs::write(project.join("ok.txt"), "ok").unwrap();

    let previous = std::env::var_os("LAZYHAND_STATE_DIR");
    unsafe {
        std::env::set_var("LAZYHAND_STATE_DIR", &store);
    }

    let mut engine = engine_at(
        &project,
        &[
            grant(ActionKind::FsRead, Some("./")),
            grant(ActionKind::FsWrite, Some("./")),
        ],
        empty_approvals(),
    );
    engine.restrict_project(&project, &project, None, None, None);

    let allowed = engine.resolver().resolve_path("./ok.txt").unwrap();
    assert!(matches!(
        engine.evaluate(&Action::FsRead {
            path: allowed.clone()
        }),
        crate::Verdict::Allow { .. }
    ));
    let secret = engine
        .resolver()
        .resolve_path("./host-state/nested/secret.txt")
        .unwrap();
    assert!(matches!(
        engine.evaluate(&Action::FsRead {
            path: secret.clone()
        }),
        crate::Verdict::Deny { .. }
    ));
    assert!(matches!(
        engine.evaluate(&Action::FsWrite { path: secret }),
        crate::Verdict::Deny { .. }
    ));

    unsafe {
        match previous {
            Some(value) => std::env::set_var("LAZYHAND_STATE_DIR", value),
            None => std::env::remove_var("LAZYHAND_STATE_DIR"),
        }
    }
}

#[test]
fn personal_package_and_drafts_do_not_exempt_nested_host_stores() {
    let tmp = tempfile::tempdir().unwrap();
    let data = canonical_root(tmp.path());
    let package = data.join("workflows/evolve");
    let drafts = data.join("_drafts");
    let mut ceiling = ProjectCeiling::new(&data, &package, Some(&drafts));
    ceiling.host_roots = vec![data.clone(), package.join("state"), drafts.join("config")];
    let resolver = PathResolver::new(&data, HashMap::new());

    assert!(
        ceiling
            .check_read(&package.join("workflow.lua"), &resolver)
            .is_ok()
    );
    assert!(
        ceiling
            .check_drafts(&drafts.join("demo/workflow.lua"), &resolver)
            .is_ok()
    );
    assert!(
        ceiling
            .check_read(&data.join("lazyhand.toml"), &resolver)
            .is_err()
    );
    assert!(
        ceiling
            .check_read(&package.join("state/history"), &resolver)
            .is_err()
    );
    assert!(
        ceiling
            .check_drafts(&drafts.join("config/workflow.lua"), &resolver)
            .is_err()
    );
}

#[test]
fn ordinary_repo_filenames_stay_writable_without_workspace() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("repo");
    let package = tmp.path().join("source");
    std::fs::create_dir_all(project.join("runs")).unwrap();
    std::fs::create_dir_all(project.join("_drafts")).unwrap();
    std::fs::create_dir_all(project.join("workflows/ci")).unwrap();
    std::fs::create_dir_all(project.join(".git")).unwrap();
    std::fs::create_dir_all(&package).unwrap();

    let mut engine = engine_at(
        &project,
        &[grant(ActionKind::FsWrite, Some("./"))],
        empty_approvals(),
    );
    engine.restrict_project(&project, &package, None, None, None);

    for allowed in [
        "./manifest.yaml",
        "./runs/exp1.json",
        "./_drafts/post.md",
        "./workflows/ci/manifest.yaml",
    ] {
        let path = engine.resolver().resolve_path(allowed).unwrap();
        assert!(
            matches!(
                engine.evaluate(&Action::FsWrite { path }),
                crate::Verdict::Allow { .. }
            ),
            "{allowed}"
        );
    }

    let git = engine.resolver().resolve_path("./.git/config").unwrap();
    assert!(matches!(
        engine.evaluate(&Action::FsWrite { path: git }),
        crate::Verdict::Deny { .. }
    ));
}

#[tokio::test]
async fn restricted_child_cannot_broaden_beyond_parent_grants_or_asks() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("work")).unwrap();
    std::fs::write(tmp.path().join("work/a.txt"), "a").unwrap();

    let mut parent = engine_with_channel(
        tmp.path(),
        &[grant(ActionKind::FsRead, Some("./work"))],
        ask_write(),
        Some(Arc::new(AutoChannel::deny())),
    );
    parent.restrict_project(tmp.path(), tmp.path(), None, None, None);
    let parent = Arc::new(parent);

    let mut child = engine_with_channel(
        tmp.path(),
        &[
            grant(ActionKind::FsRead, Some("./")),
            grant(ActionKind::FsWrite, Some("./work")),
            GrantSpec {
                id: Some("shell".into()),
                action: ActionKind::ShellRun,
                when: WhenSpec::default(),
                duration: GrantDuration::Ongoing,
                max_uses: None,
            },
        ],
        empty_approvals(),
        Some(Arc::new(AutoChannel::deny())),
    );
    child.restrict_project(
        tmp.path(),
        tmp.path(),
        None,
        Some(Arc::clone(&parent)),
        None,
    );

    let work_file = child.resolver().resolve_path("./work/a.txt").unwrap();
    let outside_work = child.resolver().resolve_path("./other.txt").unwrap();
    assert!(matches!(
        child.evaluate(&Action::FsRead {
            path: work_file.clone()
        }),
        crate::Verdict::Allow { .. }
    ));
    assert!(matches!(
        child.evaluate(&Action::FsRead { path: outside_work }),
        crate::Verdict::Deny { .. }
    ));
    assert!(matches!(
        child.evaluate(&Action::FsWrite {
            path: work_file.clone()
        }),
        crate::Verdict::Ask { .. }
    ));
    assert!(
        child
            .authorize(Action::FsWrite { path: work_file }, "run", "write")
            .await
            .is_err()
    );
    assert!(!child.permits_action_kind(ActionKind::ShellRun));
    assert!(matches!(
        child.evaluate(&Action::ShellRun {
            program: PathBuf::from("/bin/echo"),
            program_name: "echo".into(),
            args: vec![],
            cwd: child.resolver().resolve_path("./").unwrap(),
        }),
        crate::Verdict::Deny { .. }
    ));
}

#[tokio::test]
async fn restricted_authoring_forbids_fs_write_shell_and_workflow_run() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("note.txt"), "ok").unwrap();

    let approvals = ApprovalConfigSpec {
        default_channel: Some("terminal".into()),
        channels: Default::default(),
        rules: [
            ActionKind::FsWrite,
            ActionKind::ShellRun,
            ActionKind::WorkflowRun,
        ]
        .into_iter()
        .map(|action| ApprovalRuleSpec {
            id: Some(format!("ask-{action}")),
            action,
            when: WhenSpec::default(),
            channel: Some("terminal".into()),
            effect: RuleEffect::Ask,
            reason: None,
        })
        .collect(),
    };
    let mut engine = engine_with_channel(
        &project,
        &[
            grant(ActionKind::FsRead, Some("./")),
            grant(ActionKind::FsWrite, Some("./")),
            grant(ActionKind::ShellRun, None),
            grant(ActionKind::WorkflowRun, None),
        ],
        approvals,
        Some(Arc::new(AutoChannel::allow())),
    );
    engine.restrict_project(&project, &project, None, None, None);
    engine.restrict_authoring(Arc::new(OnceLock::new()));

    let file = engine.resolver().resolve_path("./note.txt").unwrap();
    assert!(matches!(
        engine.evaluate(&Action::FsRead { path: file.clone() }),
        crate::Verdict::Allow { .. }
    ));

    let forbidden = [
        (ActionKind::FsWrite, Action::FsWrite { path: file.clone() }),
        (
            ActionKind::ShellRun,
            Action::ShellRun {
                program: PathBuf::from("/bin/echo"),
                program_name: "echo".into(),
                args: vec![],
                cwd: engine.resolver().resolve_path("./").unwrap(),
            },
        ),
        (
            ActionKind::WorkflowRun,
            Action::WorkflowRun {
                target: "child".into(),
            },
        ),
    ];
    for (kind, action) in forbidden {
        assert!(!engine.permits_action_kind(kind), "{kind}");
        assert!(
            matches!(engine.evaluate(&action), crate::Verdict::Deny { .. }),
            "{kind}"
        );
        assert!(
            engine
                .authorize(action.clone(), "run", "test")
                .await
                .is_err(),
            "{kind}"
        );
        assert!(
            engine.elevate(action.clone(), "test", "run").await.is_err(),
            "{kind}"
        );
        let (outcome, _) = engine
            .request(
                PermissionRequest {
                    action,
                    reason: "test".into(),
                    details: serde_json::Value::Null,
                    scope: ApprovalScope::Once,
                },
                "run",
            )
            .await;
        assert_eq!(outcome, ApprovalOutcome::Denied, "{kind}");
    }
    assert!(
        engine
            .check_path_limit(&file, AccessMode::Write, true)
            .is_err()
    );
}

#[test]
fn restricted_authoring_binds_drafts_once_and_denies_before_binding() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("source");
    let dest = tmp.path().join("dest");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(source.join("lazyhand.toml"), "[workspace]\n").unwrap();
    std::fs::write(dest.join("lazyhand.toml"), "[workspace]\n").unwrap();

    let dest_ws = Workspace::discover(&dest).unwrap();
    let binding = Arc::new(OnceLock::new());
    let mut engine = engine_at(
        &source,
        &[
            grant(ActionKind::DraftsWrite, None),
            grant(ActionKind::DraftsCheck, None),
            grant(ActionKind::DraftsTest, None),
            grant(ActionKind::FsWrite, Some("./")),
        ],
        empty_approvals(),
    );
    engine.restrict_project(&source, &source, None, None, None);
    engine.restrict_authoring(Arc::clone(&binding));

    let dest_file = dest.join("_drafts/demo/workflow.lua");
    let dest_dir = dest.join("_drafts/demo");
    let source_file = source.join("_drafts/demo/workflow.lua");

    for action in [
        Action::DraftsWrite {
            name: "demo".into(),
            rel: "workflow.lua".into(),
            path: dest_file.clone(),
        },
        Action::DraftsCheck {
            name: "demo".into(),
            path: dest_dir.clone(),
        },
        Action::DraftsTest {
            name: "demo".into(),
            path: dest_dir.clone(),
        },
        Action::DraftsWrite {
            name: "demo".into(),
            rel: "workflow.lua".into(),
            path: source_file.clone(),
        },
    ] {
        assert!(matches!(
            engine.evaluate(&action),
            crate::Verdict::Deny { .. }
        ));
    }

    assert!(binding.set(dest_ws).is_ok());

    for action in [
        Action::DraftsWrite {
            name: "demo".into(),
            rel: "workflow.lua".into(),
            path: dest_file.clone(),
        },
        Action::DraftsCheck {
            name: "demo".into(),
            path: dest_dir.clone(),
        },
        Action::DraftsTest {
            name: "demo".into(),
            path: dest_dir,
        },
    ] {
        assert!(matches!(
            engine.evaluate(&action),
            crate::Verdict::Allow { .. }
        ));
    }
    assert!(matches!(
        engine.evaluate(&Action::DraftsWrite {
            name: "demo".into(),
            rel: "workflow.lua".into(),
            path: source_file,
        }),
        crate::Verdict::Deny { .. }
    ));
    assert!(matches!(
        engine.evaluate(&Action::DraftsWrite {
            name: "demo".into(),
            rel: ".git/config".into(),
            path: dest.join("_drafts/demo/.git/config"),
        }),
        crate::Verdict::Deny { .. }
    ));
    assert!(matches!(
        engine.evaluate(&Action::FsWrite { path: dest_file }),
        crate::Verdict::Deny { .. }
    ));

    #[cfg(unix)]
    {
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::create_dir_all(dest.join("_drafts")).unwrap();
        std::os::unix::fs::symlink(&outside, dest.join("_drafts/escape")).unwrap();
        assert!(matches!(
            engine.evaluate(&Action::DraftsWrite {
                name: "escape".into(),
                rel: "workflow.lua".into(),
                path: dest.join("_drafts/escape/workflow.lua"),
            }),
            crate::Verdict::Deny { .. }
        ));
    }
}
