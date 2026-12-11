pub mod action;
pub mod approval;
pub mod engine;
pub mod limits;
pub mod resolver;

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
    async fn policy_order_deny_grant_ask_default_and_once_grant() {
        let tmp = tempfile::tempdir().unwrap();
        let work = tmp.path().join("work");
        std::fs::create_dir_all(&work).unwrap();

        let resolver = PathResolver::new(tmp.path(), HashMap::new());
        let mut limits = LimitsSpec::default();
        limits.folders.write = vec!["./work".into()];
        let enforcer = Arc::new(HostEnforcer::new(&limits, &resolver));

        let grants = vec![
            GrantSpec {
                id: Some("write-work-once".into()),
                action: lazyhand_format::ActionKind::FsWrite,
                when: WhenSpec {
                    path_within: Some(vec!["./work".into()]),
                    ..Default::default()
                },
                duration: GrantDuration::Once,
                max_uses: None,
            },
        ];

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
        let engine = PolicyEngine::new(&grants, &approvals, resolver.clone(), enforcer, Some(scripted));

        // 1. Explicit deny beats grant
        let forbidden = resolver.resolve_path("./work/forbidden.txt").unwrap();
        assert!(matches!(
            engine.evaluate(&Action::FsWrite { path: forbidden }),
            Verdict::Deny { .. }
        ));

        // 2. First write in ./work matches Once grant
        let ok_file = resolver.resolve_path("./work/report.md").unwrap();
        assert!(matches!(
            engine.evaluate(&Action::FsWrite { path: ok_file.clone() }),
            Verdict::Allow { .. }
        ));
        engine
            .authorize(Action::FsWrite { path: ok_file.clone() }, "run-1", "write")
            .await
            .unwrap();

        // 3. Second write in ./work sees Once grant exhausted -> falls through to Ask!
        assert!(matches!(
            engine.evaluate(&Action::FsWrite { path: ok_file.clone() }),
            Verdict::Ask { .. }
        ));

        // 4. permissions.request outside ./work asks channel -> Approved (1st in queue),
        //    and allows immediate subsequent authorize once!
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
            .authorize(Action::FsWrite { path: outside.clone() }, "run-1", "write")
            .await
            .unwrap();
        assert!(rec.approved_by_channel);

        // Next write to `outside` asks again and gets Denied (2nd in queue)
        let err = engine
            .authorize(Action::FsWrite { path: outside }, "run-1", "write")
            .await
            .unwrap_err();
        assert!(matches!(err, PermissionError::ApprovalRejected { .. }));
    }

    #[test]
    fn path_resolver_blocks_dotdot_and_symlink_escape() {
        let tmp = tempfile::tempdir().unwrap();
        let allowed = tmp.path().join("allowed");
        let secret_dir = tmp.path().join("secret");
        std::fs::create_dir_all(&allowed).unwrap();
        std::fs::create_dir_all(&secret_dir).unwrap();
        let secret_file = secret_dir.join("key.txt");
        std::fs::write(&secret_file, "nope").unwrap();

        #[cfg(unix)]
        std::os::unix::fs::symlink(&secret_file, allowed.join("link.txt")).unwrap();

        let resolver = PathResolver::new(&allowed, HashMap::new());
        let mut limits = LimitsSpec::default();
        limits.folders.read = vec!["./".into()];
        let enforcer = HostEnforcer::new(&limits, &resolver);

        // `../secret/key.txt` must be rejected
        let escaped = resolver.resolve_path("../secret/key.txt").unwrap();
        assert!(enforcer.check_path(&escaped, AccessMode::Read).is_err());

        // Symlink inside allowed pointing outside must be rejected after canonicalization
        #[cfg(unix)]
        {
            let linked = resolver.resolve_path("./link.txt").unwrap();
            assert!(enforcer.check_path(&linked, AccessMode::Read).is_err());
        }
    }

    #[test]
    fn host_enforcer_checks_exact_wildcard_and_empty() {
        let tmp = tempfile::tempdir().unwrap();
        let resolver = PathResolver::new(tmp.path(), HashMap::new());

        let empty_limits = LimitsSpec::default();
        let enforcer = HostEnforcer::new(&empty_limits, &resolver);
        assert!(enforcer.check_host("localhost").is_err());

        let mut limits = LimitsSpec::default();
        limits.hosts = vec!["127.0.0.1".into(), "*.example.com".into()];
        let enforcer = HostEnforcer::new(&limits, &resolver);
        assert!(enforcer.check_host("127.0.0.1").is_ok());
        assert!(enforcer.check_host("api.example.com").is_ok());
        assert!(enforcer.check_host("example.com").is_err());
        assert!(enforcer.check_host("evil.com").is_err());
    }
}
