mod action;
mod approval;
mod channel;
mod composite;
mod engine;
mod grants;
mod interaction;
mod limits;
mod resolver;
mod terminal;

pub use action::{Action, action_label};
pub use approval::{
    ApprovalDecision, ApprovalKind, ApprovalOutcome, ApprovalRequest, ApprovalScope,
    ApprovalScript, AutoChannel, ScriptRule, ScriptedChannel, TerminalChannel,
    UnavailableTerminalChannel,
};
pub use channel::{
    NON_TTY_TERMINAL_NOTE, ResolvedApprovalChannel, TELEGRAM_HEADLESS_NOTE, TerminalLeg,
    approval_override_type, config_script_path, parse_approval_channel, resolve_approval_channel,
};
pub use composite::CompositeInteractionChannel;
pub use engine::{
    AuthRecord, PermissionError, PermissionRequest, PolicyEngine, RequestOutcome, Verdict,
};
pub use grants::{GrantRecordSource, RecordedGrant, action_to_grant, constrain_grants};
pub use interaction::{
    INTERACTION_VERSION, InputKind, InputSpec, InputStatus, InteractionChannel,
    InteractionChannel as ApprovalChannel, InteractionPayload, InteractionRequest,
    InteractionResponse, PROMPT_CLEANUP_CAP, PersistTarget, PlanDecision, ProjectAccess, PromptEnd,
    StepDebugAction, await_prompt, interaction_resolution, settle_prompt,
};
pub use limits::{
    AccessMode, BoundedEnforcer, EnforcerHandle, FolderRule, HostEnforcer, LimitEnforcer,
    LimitError, narrow_limits,
};
pub use resolver::{PathResolver, ResolverError, strip_workflow_prefix};

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::io::IsTerminal;
    use std::sync::Arc;

    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use indexmap::IndexMap;
    use lazyhand_format::{
        ActionKind, ApprovalChannelSpec, ApprovalChannelType, ApprovalConfigSpec, ApprovalRuleSpec,
        DurationSpec, GrantDuration, GrantSpec, LimitsSpec, RuleEffect, WhenSpec,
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
            tmp.path(),
        )
        .unwrap();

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

    #[tokio::test]
    async fn terminal_replacement_preserves_scripted_and_auto_overrides() {
        let scripted = ScriptedChannel::from_queue([ApprovalOutcome::Denied]).with_id("terminal");
        let channels: [Arc<dyn InteractionChannel>; 3] = [
            Arc::new(scripted),
            Arc::new(AutoChannel::deny()),
            Arc::new(TerminalChannel::new("review")),
        ];
        for channel in channels {
            let expect_prompt = channel.is_terminal();
            let mut engine = judge_ask_engine(channel);
            engine.replace_terminal_channel(Arc::new(AutoChannel::allow()));
            let result = engine
                .authorize(judge_action("p", "q"), "run", "test")
                .await;
            assert_eq!(result.is_ok(), expect_prompt);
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
        let root = std::env::temp_dir();
        PolicyEngine::new(&[], &approvals, resolver, enforcer, Some(channel), &root).unwrap()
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

    struct TuiDeny;

    #[async_trait::async_trait]
    impl ApprovalChannel for TuiDeny {
        fn id(&self) -> &str {
            "tui"
        }

        fn records_answer(&self) -> bool {
            true
        }

        async fn request(
            &self,
            _req: InteractionRequest,
            _deadline: std::time::Duration,
        ) -> InteractionResponse {
            ApprovalDecision::once(ApprovalOutcome::Denied).into()
        }

        async fn finish(&self, _request_id: &str, _end: PromptEnd) {}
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

        async fn request(
            &self,
            _req: InteractionRequest,
            _deadline: std::time::Duration,
        ) -> InteractionResponse {
            self.asks.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.decision.clone().into()
        }

        async fn finish(&self, _request_id: &str, _end: PromptEnd) {}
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
                    reason: "always, even though the workflow asked once".into(),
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

    #[test]
    fn relative_paths_use_workspace_root_and_workflow_urls_stay_local() {
        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path();
        let workflow = workspace.join("workflows").join("root");
        std::fs::create_dir_all(&workflow).unwrap();
        std::fs::write(workspace.join("readme.md"), "workspace").unwrap();
        std::fs::write(workflow.join("state.txt"), "local").unwrap();

        let resolver = PathResolver::new(workspace, HashMap::new()).with_workflow_dir(&workflow);
        assert_eq!(
            resolver.resolve_path("./readme.md").unwrap(),
            dunce::canonicalize(workspace.join("readme.md")).unwrap()
        );
        assert_eq!(
            resolver.resolve_path("workflow://state.txt").unwrap(),
            dunce::canonicalize(workflow.join("state.txt")).unwrap()
        );
        assert_eq!(
            resolver.resolve_path("workflow://").unwrap(),
            dunce::canonicalize(&workflow).unwrap()
        );

        let rule = FolderRule::compile("workflow://", &resolver).unwrap();
        assert!(rule.matches(&dunce::canonicalize(workflow.join("state.txt")).unwrap()));
        assert!(!rule.matches(&dunce::canonicalize(workspace.join("readme.md")).unwrap()));
    }

    fn shell_action(program: &str) -> Action {
        Action::ShellRun {
            program: PathBuf::from(format!("/usr/bin/{program}")),
            program_name: program.into(),
            args: vec!["hi".into()],
            cwd: PathBuf::from("/tmp/work"),
        }
    }

    fn scripted_approvals(script: Option<&str>, extra_write: bool) -> ApprovalConfigSpec {
        let mut channels = IndexMap::new();
        channels.insert(
            "sim".into(),
            ApprovalChannelSpec {
                channel_type: ApprovalChannelType::Scripted,
                timeout: DurationSpec(Duration::from_secs(5)),
                script: script.map(str::to_string),
            },
        );
        let mut rules = vec![ApprovalRuleSpec {
            id: Some("ask-shell".into()),
            action: ActionKind::ShellRun,
            when: WhenSpec::default(),
            channel: Some("sim".into()),
            effect: RuleEffect::Ask,
            reason: None,
        }];
        if extra_write {
            rules.push(ApprovalRuleSpec {
                id: Some("ask-write".into()),
                action: ActionKind::FsWrite,
                when: WhenSpec::default(),
                channel: Some("sim".into()),
                effect: RuleEffect::Ask,
                reason: None,
            });
        }
        ApprovalConfigSpec {
            default_channel: Some("sim".into()),
            channels,
            rules,
        }
    }

    fn engine_with(
        root: &Path,
        approvals: &ApprovalConfigSpec,
        channel: Option<Arc<dyn ApprovalChannel>>,
    ) -> Result<PolicyEngine, String> {
        let resolver = PathResolver::new(root, HashMap::new());
        let enforcer = Arc::new(HostEnforcer::new(&LimitsSpec::default(), &resolver));
        PolicyEngine::new(&[], approvals, resolver, enforcer, channel, root)
    }

    #[tokio::test]
    async fn manifest_scripted_channel_approves_program_or_path_and_denies_the_rest() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("approvals.yaml"),
            r#"
default: denied
rules:
  - action: shell.run
    target_glob: echo
    outcome: approved
  - action: fs.write
    target_glob: "*allowed*"
    outcome: approved
"#,
        )
        .unwrap();
        let approvals = scripted_approvals(Some("approvals.yaml"), true);
        let engine = engine_with(tmp.path(), &approvals, None).unwrap();

        let echo = engine
            .authorize(shell_action("echo"), "run", "shell")
            .await
            .unwrap();
        assert_eq!(echo.approval_outcome, Some(ApprovalOutcome::Approved));
        assert!(echo.channel_used.is_none());

        let denied = engine
            .authorize(shell_action("rm"), "run", "shell")
            .await
            .unwrap_err();
        match denied {
            PermissionError::ApprovalRejected {
                channel, outcome, ..
            } => {
                assert_eq!(channel, "sim");
                assert_eq!(outcome, ApprovalOutcome::Denied);
            }
            other => panic!("expected a scripted deny, got {other}"),
        }

        engine
            .authorize(
                Action::FsWrite {
                    path: tmp.path().join("allowed.txt"),
                },
                "run",
                "write",
            )
            .await
            .unwrap();
        let other = engine
            .authorize(
                Action::FsWrite {
                    path: tmp.path().join("secret.txt"),
                },
                "run",
                "write",
            )
            .await
            .unwrap_err();
        assert!(matches!(
            other,
            PermissionError::ApprovalRejected {
                outcome: ApprovalOutcome::Denied,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn approve_override_beats_a_manifest_script_that_would_approve() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("approvals.yaml"), "default: approved\n").unwrap();
        let approvals = scripted_approvals(Some("approvals.yaml"), false);
        let engine =
            engine_with(tmp.path(), &approvals, Some(Arc::new(AutoChannel::deny()))).unwrap();
        let err = engine
            .authorize(shell_action("echo"), "run", "shell")
            .await
            .unwrap_err();
        match err {
            PermissionError::ApprovalRejected {
                channel,
                outcome,
                answer_source: source,
                ..
            } => {
                assert_eq!(channel, "auto-deny");
                assert_eq!(outcome, ApprovalOutcome::Denied);
                assert!(source.is_none());
            }
            other => panic!("expected the override deny, got {other}"),
        }
    }

    #[tokio::test]
    async fn scripted_channel_is_not_recorded_as_an_answerer() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("approvals.yaml"), "default: denied\n").unwrap();
        let approvals = scripted_approvals(Some("approvals.yaml"), true);
        let engine = engine_with(tmp.path(), &approvals, None).unwrap();
        let err = engine
            .authorize(shell_action("rm"), "run", "shell")
            .await
            .unwrap_err();
        match &err {
            PermissionError::ApprovalRejected {
                outcome,
                answer_source,
                ..
            } => {
                assert_eq!(*outcome, ApprovalOutcome::Denied);
                assert!(answer_source.is_none());
            }
            other => panic!("expected a scripted deny, got {other}"),
        }
        let text = err.to_string();
        assert!(text.contains("approval denied"), "{text}");
        assert!(!text.contains("via channel"), "{text}");
        assert!(!text.contains("scripted"), "{text}");
    }

    #[tokio::test]
    async fn denied_approval_names_the_answering_channel() {
        let tmp = tempfile::tempdir().unwrap();
        let approvals = ApprovalConfigSpec {
            default_channel: Some("terminal".into()),
            channels: Default::default(),
            rules: vec![ApprovalRuleSpec {
                id: Some("ask-shell".into()),
                action: ActionKind::ShellRun,
                when: WhenSpec::default(),
                channel: Some("terminal".into()),
                effect: RuleEffect::Ask,
                reason: None,
            }],
        };
        let engine = engine_with(tmp.path(), &approvals, Some(Arc::new(TuiDeny))).unwrap();
        let err = engine
            .authorize(shell_action("echo"), "run", "shell")
            .await
            .unwrap_err();
        let text = err.to_string();
        assert!(text.contains("via channel `tui`"), "{text}");
        assert!(!text.contains("composite"), "{text}");
        assert!(!text.contains("counting"), "{text}");
    }

    #[tokio::test]
    async fn timed_out_approval_does_not_credit_a_channel() {
        let tmp = tempfile::tempdir().unwrap();
        let approvals = ApprovalConfigSpec {
            default_channel: Some("terminal".into()),
            channels: Default::default(),
            rules: vec![ApprovalRuleSpec {
                id: Some("ask-shell".into()),
                action: ActionKind::ShellRun,
                when: WhenSpec::default(),
                channel: Some("terminal".into()),
                effect: RuleEffect::Ask,
                reason: None,
            }],
        };
        let engine = engine_with(
            tmp.path(),
            &approvals,
            Some(Arc::new(CountingChannel {
                decision: ApprovalDecision::once(ApprovalOutcome::Timeout),
                asks: std::sync::atomic::AtomicU32::new(0),
            })),
        )
        .unwrap();
        let err = engine
            .authorize(shell_action("echo"), "run", "shell")
            .await
            .unwrap_err();
        let text = err.to_string();
        assert!(text.contains("approval timeout"), "{text}");
        assert!(!text.contains("via channel"), "{text}");
    }

    #[test]
    fn invalid_manifest_script_is_a_startup_error() {
        let tmp = tempfile::tempdir().unwrap();
        let missing = scripted_approvals(Some("missing.yaml"), false);
        let err = engine_with(tmp.path(), &missing, None)
            .map(|_| ())
            .unwrap_err();
        assert!(
            err.contains("sim") && err.contains("missing.yaml") && err.contains("failed to read"),
            "{err}"
        );
        let hidden = engine_with(tmp.path(), &missing, Some(Arc::new(AutoChannel::allow())))
            .map(|_| ())
            .unwrap_err();
        assert!(
            hidden.contains("missing.yaml"),
            "override must not hide a missing script: {hidden}"
        );

        std::fs::write(tmp.path().join("bad.yaml"), "default: sometimes\n").unwrap();
        let invalid = scripted_approvals(Some("bad.yaml"), false);
        let err = engine_with(tmp.path(), &invalid, None)
            .map(|_| ())
            .unwrap_err();
        assert!(err.contains("sim") && err.contains("bad.yaml"), "{err}");

        let absent = scripted_approvals(None, false);
        let err = engine_with(tmp.path(), &absent, None)
            .map(|_| ())
            .unwrap_err();
        assert!(err.contains("no `script` path"), "{err}");

        let mut channels = IndexMap::new();
        channels.insert(
            "term".into(),
            ApprovalChannelSpec {
                channel_type: ApprovalChannelType::Terminal,
                timeout: DurationSpec(Duration::from_secs(5)),
                script: Some("approvals.yaml".into()),
            },
        );
        let wrong_type = ApprovalConfigSpec {
            default_channel: Some("term".into()),
            channels,
            rules: Vec::new(),
        };
        let err = engine_with(tmp.path(), &wrong_type, None)
            .map(|_| ())
            .unwrap_err();
        assert!(err.contains("only valid when type is scripted"), "{err}");
    }
}
