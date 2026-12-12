mod action;
mod approval;
mod engine;
mod grants;
mod limits;
mod resolver;

pub use action::Action;
pub use approval::{
    ApprovalChannel, ApprovalDecision, ApprovalKind, ApprovalOutcome, ApprovalRequest,
    ApprovalScope, ApprovalScript, AutoChannel, ScriptRule, ScriptedChannel, TerminalChannel,
};
pub use engine::{
    AuthRecord, PermissionError, PermissionRequest, PolicyEngine, RequestOutcome, Verdict,
};
pub use grants::{GrantRecordSource, RecordedGrant, action_to_grant, constrain_grants};
pub use limits::{
    AccessMode, BoundedEnforcer, EnforcerHandle, FolderRule, HostEnforcer, LimitEnforcer,
    LimitError, narrow_limits,
};
pub use resolver::{PathResolver, ResolverError};

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::io::IsTerminal;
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
                    scope: ApprovalScope::Once,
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
                .await
                .outcome,
            ApprovalOutcome::Approved
        );
        assert_eq!(
            file_ch
                .ask(ask_req("/tmp/other.txt"), std::time::Duration::from_secs(1))
                .await
                .outcome,
            ApprovalOutcome::Denied
        );
    }

    fn judge_action(provider: &str, prompt: &str) -> Action {
        Action::JudgeCall {
            provider: provider.into(),
            prompt: prompt.into(),
        }
    }

    fn judge_ask_engine(channel: Arc<dyn ApprovalChannel>) -> PolicyEngine {
        let resolver = PathResolver::new(std::env::temp_dir(), HashMap::new());
        let enforcer = Arc::new(HostEnforcer::new(&LimitsSpec::default(), &resolver));
        let approvals = ApprovalConfigSpec {
            default_channel: Some("terminal".into()),
            channels: Default::default(),
            rules: vec![ApprovalRuleSpec {
                id: Some("ask-judge".into()),
                action: lazyhand_format::ActionKind::JudgeCall,
                when: WhenSpec::default(),
                channel: Some("terminal".into()),
                effect: RuleEffect::Ask,
                reason: None,
            }],
        };
        PolicyEngine::new(&[], &approvals, resolver, enforcer, Some(channel))
    }

    #[tokio::test]
    async fn empty_judge_prompt_matches_one_prompt_then_is_consumed() {
        let engine = judge_ask_engine(Arc::new(ScriptedChannel::from_queue([
            ApprovalOutcome::Approved,
            ApprovalOutcome::Denied,
        ])));
        let (outcome, _) = engine
            .request(
                PermissionRequest {
                    action: judge_action("ollama", ""),
                    reason: "any prompt once".into(),
                    details: Value::Null,
                    scope: ApprovalScope::Once,
                },
                "run",
            )
            .await;
        assert_eq!(outcome, RequestOutcome::Approved);

        engine
            .authorize(judge_action("ollama", "triage-finding"), "run", "judge")
            .await
            .unwrap();
        let err = engine
            .authorize(judge_action("ollama", "other"), "run", "judge")
            .await
            .unwrap_err();
        assert!(matches!(err, PermissionError::ApprovalRejected { .. }));
    }

    #[tokio::test]
    async fn run_scoped_empty_judge_prompt_covers_later_prompts() {
        let engine = judge_ask_engine(Arc::new(ScriptedChannel::from_queue([
            ApprovalOutcome::Approved,
        ])));
        let (outcome, _) = engine
            .request(
                PermissionRequest {
                    action: judge_action("ollama", ""),
                    reason: "any prompt this run".into(),
                    details: Value::Null,
                    scope: ApprovalScope::Run,
                },
                "run",
            )
            .await;
        assert_eq!(outcome, RequestOutcome::Approved);

        engine
            .authorize(judge_action("ollama", "one"), "run", "judge")
            .await
            .unwrap();
        engine
            .authorize(judge_action("ollama", "two"), "run", "judge")
            .await
            .unwrap();
        let err = engine
            .authorize(judge_action("jev", "one"), "run", "judge")
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            PermissionError::ApprovalRejected { .. } | PermissionError::Denied { .. }
        ));
    }

    struct CountingChannel {
        decision: ApprovalDecision,
        asks: std::sync::atomic::AtomicU32,
    }

    #[async_trait::async_trait]
    impl ApprovalChannel for CountingChannel {
        fn id(&self) -> &str {
            "counting"
        }

        async fn ask(
            &self,
            _req: ApprovalRequest,
            _deadline: std::time::Duration,
        ) -> ApprovalDecision {
            self.asks.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.decision
        }
    }

    #[tokio::test]
    async fn always_answer_sticks_for_the_run_and_yes_does_not() {
        let always = Arc::new(CountingChannel {
            decision: ApprovalDecision::approved(ApprovalScope::Run),
            asks: std::sync::atomic::AtomicU32::new(0),
        });
        let engine = judge_ask_engine(always.clone());
        engine
            .authorize(judge_action("ollama", "triage-finding"), "run", "judge")
            .await
            .unwrap();
        engine
            .authorize(judge_action("ollama", "triage-finding"), "run", "judge")
            .await
            .unwrap();
        assert_eq!(always.asks.load(std::sync::atomic::Ordering::SeqCst), 1);

        let once = Arc::new(CountingChannel {
            decision: ApprovalDecision::approved(ApprovalScope::Once),
            asks: std::sync::atomic::AtomicU32::new(0),
        });
        let engine = judge_ask_engine(once.clone());
        engine
            .authorize(judge_action("ollama", "triage-finding"), "run", "judge")
            .await
            .unwrap();
        engine
            .authorize(judge_action("ollama", "triage-finding"), "run", "judge")
            .await
            .unwrap();
        assert_eq!(once.asks.load(std::sync::atomic::Ordering::SeqCst), 2);

        let upgraded = Arc::new(CountingChannel {
            decision: ApprovalDecision::approved(ApprovalScope::Run),
            asks: std::sync::atomic::AtomicU32::new(0),
        });
        let engine = judge_ask_engine(upgraded.clone());
        let (outcome, _) = engine
            .request(
                PermissionRequest {
                    action: judge_action("ollama", ""),
                    reason: "always, even though the harness asked once".into(),
                    details: Value::Null,
                    scope: ApprovalScope::Once,
                },
                "run",
            )
            .await;
        assert_eq!(outcome, RequestOutcome::Approved);
        engine
            .authorize(judge_action("ollama", "one"), "run", "judge")
            .await
            .unwrap();
        engine
            .authorize(judge_action("ollama", "two"), "run", "judge")
            .await
            .unwrap();
        assert_eq!(upgraded.asks.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn terminal_channel_denies_immediately_when_stdin_is_not_a_tty() {
        for (line, scope) in [
            ("y", ApprovalScope::Once),
            ("yes", ApprovalScope::Once),
            ("YES ", ApprovalScope::Once),
            ("a", ApprovalScope::Run),
            ("always", ApprovalScope::Run),
        ] {
            let decision = crate::approval::parse_approval_choice(line);
            assert_eq!(decision.outcome, ApprovalOutcome::Approved, "line={line:?}");
            assert_eq!(decision.scope, scope, "line={line:?}");
        }
        for line in ["n", "no", "", "maybe"] {
            assert_eq!(
                crate::approval::parse_approval_choice(line).outcome,
                ApprovalOutcome::Denied,
                "line={line:?}"
            );
        }

        if std::io::stdin().is_terminal() {
            return;
        }
        let started = std::time::Instant::now();
        let decision = TerminalChannel::default()
            .ask(
                ApprovalRequest {
                    kind: ApprovalKind::Action,
                    action: Some(judge_action("ollama", "triage-finding")),
                    reason: "judge".into(),
                    run_id: "run".into(),
                    details: Value::Null,
                },
                std::time::Duration::from_secs(2),
            )
            .await;
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
        assert_eq!(decision.outcome, ApprovalOutcome::Denied);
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
