mod action;
mod approval;
mod engine;
mod limits;
mod resolver;

pub use action::Action;
pub use approval::{
    ApprovalChannel, ApprovalKind, ApprovalOutcome, ApprovalRequest, ApprovalScript, AutoChannel,
    ScriptRule, ScriptedChannel, TerminalChannel,
};
pub use engine::{
    AuthRecord, PermissionError, PermissionRequest, PolicyEngine, RequestOutcome, Verdict,
};
pub use limits::{AccessMode, EnforcerHandle, FolderRule, HostEnforcer, LimitEnforcer, LimitError};
pub use resolver::{PathResolver, ResolverError};

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use lazyhand_format::{
        ApprovalConfigSpec, ApprovalRuleSpec, GrantDuration, GrantSpec, LimitsSpec, RuleEffect,
        WhenSpec,
    };
    use serde_json::Value;

    use super::*;

    #[tokio::test]
    async fn policy_order_grants_approvals_and_scripted_channel() {
        let tmp = tempfile::tempdir().unwrap();
        let work = tmp.path().join("work");
        std::fs::create_dir_all(&work).unwrap();

        let resolver = PathResolver::new(tmp.path(), HashMap::new());
        let mut limits = LimitsSpec::default();
        limits.folders.write = vec!["./work".into()];
        let enforcer = Arc::new(HostEnforcer::new(&limits, &resolver));

        let grants = vec![GrantSpec {
            id: Some("write-work-once".into()),
            action: lazyhand_format::ActionKind::FsWrite,
            when: WhenSpec {
                path_within: Some(vec!["./work".into()]),
                ..Default::default()
            },
            duration: GrantDuration::Once,
            max_uses: None,
        }];

        let approvals = ApprovalConfigSpec {
            default_channel: Some("terminal".into()),
            channels: Default::default(),
            rules: vec![
                ApprovalRuleSpec {
                    id: Some("deny-secret-file".into()),
                    action: lazyhand_format::ActionKind::FsWrite,
                    when: WhenSpec {
                        path_within: Some(vec!["./work/forbidden.txt".into()]),
                        ..Default::default()
                    },
                    channel: None,
                    effect: RuleEffect::Deny,
                    reason: Some("forbidden file".into()),
                },
                ApprovalRuleSpec {
                    id: Some("ask-write".into()),
                    action: lazyhand_format::ActionKind::FsWrite,
                    when: WhenSpec::default(),
                    channel: Some("terminal".into()),
                    effect: RuleEffect::Ask,
                    reason: None,
                },
            ],
        };

        let scripted = Arc::new(ScriptedChannel::from_queue([
            ApprovalOutcome::Approved,
            ApprovalOutcome::Denied,
        ]));
        let engine = PolicyEngine::new(
            &grants,
            &approvals,
            resolver.clone(),
            enforcer,
            Some(scripted),
        );

        let forbidden = resolver.resolve_path("./work/forbidden.txt").unwrap();
        assert!(matches!(
            engine.evaluate(&Action::FsWrite { path: forbidden }),
            Verdict::Deny { .. }
        ));

        let ok_file = resolver.resolve_path("./work/report.md").unwrap();
        assert!(matches!(
            engine.evaluate(&Action::FsWrite {
                path: ok_file.clone()
            }),
            Verdict::Allow { .. }
        ));
        engine
            .authorize(
                Action::FsWrite {
                    path: ok_file.clone(),
                },
                "run-1",
                "write",
            )
            .await
            .unwrap();
        assert!(matches!(
            engine.evaluate(&Action::FsWrite { path: ok_file }),
            Verdict::Ask { .. }
        ));

        let outside = tmp.path().join("outside.md");
        let (outcome, _) = engine
            .request(
                PermissionRequest {
                    action: Action::FsWrite {
                        path: outside.clone(),
                    },
                    reason: "write outside".into(),
                    details: Value::Null,
                },
                "run-1",
            )
            .await;
        assert_eq!(outcome, RequestOutcome::Approved);

        let rec = engine
            .authorize(
                Action::FsWrite {
                    path: outside.clone(),
                },
                "run-1",
                "write",
            )
            .await
            .unwrap();
        assert!(rec.approved_by_channel);

        let err = engine
            .authorize(Action::FsWrite { path: outside }, "run-1", "write")
            .await
            .unwrap_err();
        assert!(matches!(err, PermissionError::ApprovalRejected { .. }));

        let script_path = tmp.path().join("approvals.yaml");
        std::fs::write(
            &script_path,
            "default: denied\nrules:\n  - action: fs.write\n    target_glob: \"*allowed*\"\n    outcome: approved\n",
        )
        .unwrap();
        let file_ch = ScriptedChannel::from_file(&script_path).unwrap();
        let ask_req = |p: &str| ApprovalRequest {
            kind: ApprovalKind::Action,
            action: Some(Action::FsWrite { path: p.into() }),
            reason: "test".into(),
            run_id: "r1".into(),
            details: Value::Null,
        };
        assert_eq!(
            file_ch
                .ask(
                    ask_req("/tmp/allowed.txt"),
                    std::time::Duration::from_secs(1)
                )
                .await,
            ApprovalOutcome::Approved
        );
        assert_eq!(
            file_ch
                .ask(ask_req("/tmp/other.txt"), std::time::Duration::from_secs(1))
                .await,
            ApprovalOutcome::Denied
        );
    }

    #[test]
    fn resolver_and_host_enforcer_limits() {
        let tmp = tempfile::tempdir().unwrap();
        let allowed = tmp.path().join("allowed");
        let secret_dir = tmp.path().join("secret");
        std::fs::create_dir_all(&allowed).unwrap();
        std::fs::create_dir_all(&secret_dir).unwrap();
        let secret_file = secret_dir.join("key.txt");
        std::fs::write(&secret_file, "nope").unwrap();

        #[cfg(unix)]
        std::os::unix::fs::symlink(&secret_file, allowed.join("link.txt")).unwrap();

        let resolver = PathResolver::new(
            &allowed,
            HashMap::from([("repo".into(), allowed.display().to_string())]),
        );
        let limits = LimitsSpec {
            folders: lazyhand_format::FolderLimitsSpec {
                read: vec!["@input.repo".into()],
                write: vec!["./*.md".into()],
            },
            hosts: vec!["127.0.0.1".into(), "*.example.com".into()],
            max_output_bytes: 100,
            max_judge_calls: 1,
            ..Default::default()
        };
        let enforcer = HostEnforcer::new(&limits, &resolver);

        let escaped = resolver.resolve_path("../secret/key.txt").unwrap();
        assert!(enforcer.check_path(&escaped, AccessMode::Read).is_err());
        assert!(resolver.expand_input_ref("@input.missing").is_err());
        assert!(resolver.resolve_program("").is_err());

        #[cfg(unix)]
        {
            let linked = resolver.resolve_path("./link.txt").unwrap();
            assert!(enforcer.check_path(&linked, AccessMode::Read).is_err());
        }

        let md_path = resolver.resolve_path("./notes.md").unwrap();
        assert!(enforcer.check_path(&md_path, AccessMode::Write).is_ok());

        for (host, expected_ok) in [
            ("127.0.0.1", true),
            ("api.example.com", true),
            ("API.EXAMPLE.COM", true),
            ("example.com", false),
            ("evil.com", false),
        ] {
            assert_eq!(
                enforcer.check_host(host).is_ok(),
                expected_ok,
                "host={host}"
            );
        }

        assert!(enforcer.check_judge_call().is_ok());
        assert!(enforcer.check_judge_call().is_err());
        assert!(enforcer.check_output_bytes(100).is_ok());
        assert!(enforcer.check_output_bytes(101).is_err());
    }
}
