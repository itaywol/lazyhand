use std::collections::HashMap;

use async_trait::async_trait;
use indexmap::IndexMap;
use lazyhand_format::FolderLimitsSpec;
use lazyhand_mcp::{McpConfig, McpServerConfig};
use lazyhand_providers::{
    CallContext, CliAgent, DecisionRequest, DecisionResponse, ProviderCaps, ProviderError,
};

use super::*;

struct StubProvider {
    cli: Option<CliAgent>,
}

#[async_trait]
impl DecisionProvider for StubProvider {
    fn id(&self) -> &str {
        "stub"
    }

    fn capabilities(&self) -> ProviderCaps {
        ProviderCaps {
            native_probabilities: false,
            structured_output: true,
            max_context: None,
            max_context_tokens: None,
            max_output_tokens: None,
            uses_network: false,
        }
    }

    fn cli_agent(&self) -> Option<CliAgent> {
        self.cli.clone()
    }

    async fn decide(
        &self,
        _req: DecisionRequest,
        _cx: &CallContext,
    ) -> Result<DecisionResponse, ProviderError> {
        Err(ProviderError::Unsupported {
            provider: "stub".into(),
            message: "not invoked".into(),
        })
    }
}

fn arg_strings(spec: &SandboxCommandSpec) -> Vec<String> {
    spec.args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect()
}

fn find_pair(args: &[String], flag: &str, target: &str) -> Option<usize> {
    args.windows(2).position(|w| w[0] == flag && w[1] == target)
}

fn find_bind(args: &[String], flag: &str, path: &Path) -> Option<usize> {
    let p = path.display().to_string();
    args.windows(3)
        .position(|w| w[0] == flag && w[1] == p && w[2] == p)
}

#[test]
fn bwrap_plan_isolates_network_env_protects_git_and_honors_folder_limits() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    let src = project.join("src");
    let git_dir = project.join(".git");
    let wf_dir = project.join("workflows").join("factory");
    let runs_dir = project.join("runs");
    let personal = tmp.path().join("home").join(".config").join("lazyhand");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&git_dir).unwrap();
    std::fs::create_dir_all(&wf_dir).unwrap();
    std::fs::create_dir_all(&runs_dir).unwrap();
    std::fs::create_dir_all(&personal).unwrap();
    std::fs::write(project.join("lazyhand.toml"), "").unwrap();

    let canon_project = dunce::canonicalize(&project).unwrap();
    let canon_src = dunce::canonicalize(&src).unwrap();
    let canon_git = dunce::canonicalize(&git_dir).unwrap();
    let canon_wf = dunce::canonicalize(&wf_dir).unwrap();
    let canon_runs = dunce::canonicalize(&runs_dir).unwrap();
    let canon_personal = dunce::canonicalize(&personal).unwrap();

    let resolver = PathResolver::new(&canon_project, HashMap::new()).with_workflow_dir(&canon_wf);
    let limits = LimitsSpec {
        folders: FolderLimitsSpec {
            read: vec!["./".into()],
            write: vec!["./".into()],
        },
        ..Default::default()
    };

    let plain_env = vec![("CUSTOM_VAR".into(), "plain".into())];
    let secret_env = vec![("API_KEY".into(), "top-secret".into())];
    let protected = vec![canon_wf.clone()];
    let system_ro = vec![PathBuf::from("/usr"), PathBuf::from("/nix/store")];

    let req = ShellIsolationRequest {
        exec_path: Path::new("/usr/bin/env"),
        resolved_program: Path::new("/usr/bin/env"),
        args: &["sh".into()],
        cwd: &canon_src,
        run_dir: &canon_project,
        pkg_root: &canon_wf,
        workspace_root: Some(&canon_project),
        protected_roots: &protected,
        limits: &limits,
        resolver: &resolver,
        plain_env: &plain_env,
        secret_env: &secret_env,
    };

    let spec = plan_bwrap_command(
        Path::new("/usr/bin/bwrap"),
        &req,
        &system_ro,
        std::slice::from_ref(&canon_personal),
    )
    .expect("plan should succeed");
    let args = arg_strings(&spec);

    assert!(args.contains(&"--unshare-all".into()));
    assert!(args.contains(&"--unshare-net".into()));
    assert!(!args.contains(&"--share-net".into()));
    assert!(args.contains(&"--die-with-parent".into()));
    assert!(args.contains(&"--new-session".into()));
    assert!(!args.contains(&"--clearenv".into()));
    assert!(!args.iter().any(|arg| arg.contains("top-secret")));

    assert!(find_bind(&args, "--ro-bind", Path::new("/nix/store")).is_some());
    let rw_idx = find_bind(&args, "--bind", &canon_project).expect("project rw bind");
    let git_idx = find_bind(&args, "--ro-bind", &canon_git).expect(".git ro overlay");
    let wf_idx = find_bind(&args, "--ro-bind", &canon_wf).expect("workflow ro overlay");
    let runs_idx =
        find_pair(&args, "--tmpfs", &canon_runs.display().to_string()).expect("runs tmpfs overlay");
    assert!(git_idx > rw_idx, ".git overlay must follow rw bind");
    assert!(wf_idx > rw_idx, "workflow overlay must follow rw bind");
    assert!(runs_idx > rw_idx, "runs tmpfs must follow rw bind");

    assert!(
        !args
            .iter()
            .any(|arg| arg.contains(&canon_personal.display().to_string())),
        "personal state must never be mounted"
    );

    let env_pairs: Vec<(String, String)> = spec
        .env
        .iter()
        .map(|(key, value)| {
            (
                key.to_string_lossy().into_owned(),
                value.to_string_lossy().into_owned(),
            )
        })
        .collect();
    assert!(env_pairs.contains(&("HOME".into(), "/tmp".into())));
    assert!(env_pairs.contains(&("CUSTOM_VAR".into(), "plain".into())));
    assert!(env_pairs.contains(&("API_KEY".into(), "top-secret".into())));
    assert!(!args.iter().any(|arg| arg == "--setenv"));
}

#[test]
fn bwrap_plan_rejects_unimplementable_globs_missing_write_dirs_and_personal_state() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let personal = home.join(".config").join("lazyhand");
    let project = home.join("work").join("repo");
    std::fs::create_dir_all(&personal).unwrap();
    std::fs::create_dir_all(&project).unwrap();
    let canon_project = dunce::canonicalize(&project).unwrap();
    let canon_personal = dunce::canonicalize(&personal).unwrap();
    let canon_home = dunce::canonicalize(&home).unwrap();
    let resolver = PathResolver::new(&canon_project, HashMap::new());
    let system_ro = vec![PathBuf::from("/usr")];

    let run_plan = |folders: FolderLimitsSpec| {
        let limits = LimitsSpec {
            folders,
            ..Default::default()
        };
        let req = ShellIsolationRequest {
            exec_path: Path::new("/usr/bin/true"),
            resolved_program: Path::new("/usr/bin/true"),
            args: &[],
            cwd: &canon_project,
            run_dir: &canon_project,
            pkg_root: &canon_project,
            workspace_root: None,
            protected_roots: &[],
            limits: &limits,
            resolver: &resolver,
            plain_env: &[],
            secret_env: &[],
        };
        plan_bwrap_command(
            Path::new("/usr/bin/bwrap"),
            &req,
            &system_ro,
            std::slice::from_ref(&canon_personal),
        )
    };

    let glob_err = run_plan(FolderLimitsSpec {
        read: vec!["./src/**".into()],
        write: vec![],
    })
    .unwrap_err();
    assert!(glob_err.contains("glob"), "{glob_err}");

    let missing_write_err = run_plan(FolderLimitsSpec {
        read: vec!["./".into()],
        write: vec!["./does-not-exist".into()],
    })
    .unwrap_err();
    assert!(
        missing_write_err.contains("nonexistent"),
        "{missing_write_err}"
    );

    let home_err = run_plan(FolderLimitsSpec {
        read: vec![canon_home.display().to_string()],
        write: vec![],
    })
    .unwrap_err();
    assert!(home_err.contains("personal state"), "{home_err}");

    let empty_err = run_plan(FolderLimitsSpec::default()).unwrap_err();
    assert!(empty_err.contains("not covered"), "{empty_err}");

    std::fs::create_dir_all(canon_project.join(".git")).unwrap();
    let git_write_err = run_plan(FolderLimitsSpec {
        read: vec!["./".into()],
        write: vec!["./.git".into()],
    })
    .unwrap_err();
    assert!(git_write_err.contains(".git"), "{git_write_err}");
}

#[test]
fn bwrap_plan_falls_back_to_nix_store_exec_and_rejects_unmounted_exec() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("repo");
    let personal = tmp.path().join("home").join(".config").join("lazyhand");
    let home_bin = tmp.path().join("home").join(".nix-profile").join("bin");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&personal).unwrap();
    std::fs::create_dir_all(&home_bin).unwrap();
    let canon_project = dunce::canonicalize(&project).unwrap();
    let canon_personal = dunce::canonicalize(&personal).unwrap();
    let resolver = PathResolver::new(&canon_project, HashMap::new());
    let limits = LimitsSpec {
        folders: FolderLimitsSpec {
            read: vec!["./".into()],
            write: vec![],
        },
        ..Default::default()
    };
    let system_ro = vec![PathBuf::from("/nix/store")];

    let nix_bin = PathBuf::from("/nix/store/abc123-rg/bin/rg");
    let req = ShellIsolationRequest {
        exec_path: &home_bin.join("rg"),
        resolved_program: &nix_bin,
        args: &["--version".into()],
        cwd: &canon_project,
        run_dir: &canon_project,
        pkg_root: &canon_project,
        workspace_root: None,
        protected_roots: &[],
        limits: &limits,
        resolver: &resolver,
        plain_env: &[],
        secret_env: &[],
    };
    let spec = plan_bwrap_command(
        Path::new("/usr/bin/bwrap"),
        &req,
        &system_ro,
        std::slice::from_ref(&canon_personal),
    )
    .expect("should fall back to /nix/store binary");
    let args = arg_strings(&spec);
    let sep = args.iter().position(|a| a == "--").unwrap();
    assert_eq!(args[sep + 1], nix_bin.display().to_string());

    let unmounted = tmp.path().join("other-bin").join("tool");
    let bad_req = ShellIsolationRequest {
        exec_path: &unmounted,
        resolved_program: &unmounted,
        ..req
    };
    let err = plan_bwrap_command(
        Path::new("/usr/bin/bwrap"),
        &bad_req,
        &system_ro,
        &[canon_personal],
    )
    .unwrap_err();
    assert!(err.contains("outside mounted"), "{err}");
}

#[test]
fn restricted_mcp_blocks_stdio_and_allows_http() {
    let mut servers = IndexMap::new();
    servers.insert(
        "local".into(),
        McpServerConfig {
            command: Some("mcp-server".into()),
            args: vec!["--stdio".into()],
            env: IndexMap::new(),
            url: None,
            headers: IndexMap::new(),
        },
    );
    servers.insert(
        "remote".into(),
        McpServerConfig {
            command: None,
            args: vec![],
            env: IndexMap::new(),
            url: Some("https://mcp.example/v1".into()),
            headers: IndexMap::new(),
        },
    );
    let config = McpHub::from_config(
        McpConfig { servers },
        std::sync::Arc::new(lazyhand_secrets::MapSecretProvider::new()),
        reqwest::Client::new(),
    );

    let stdio_err = ensure_mcp_server_allowed(&config, "local").unwrap_err();
    assert!(stdio_err.contains("stdio"), "{stdio_err}");
    assert!(ensure_mcp_server_allowed(&config, "remote").is_ok());
    assert!(ensure_mcp_server_allowed(&config, "missing").is_err());
}

#[test]
fn restricted_cli_provider_blocks_cli_and_allows_api_provider() {
    let cli_provider = StubProvider {
        cli: Some(CliAgent {
            command: "grok".into(),
            model: "grok-4.7".into(),
        }),
    };
    let api_provider = StubProvider { cli: None };

    let judge_err = ensure_cli_provider_allowed("grok", &cli_provider, "judge").unwrap_err();
    assert!(judge_err.contains("grok"), "{judge_err}");
    assert!(judge_err.contains("judge"), "{judge_err}");

    let agent_err = ensure_cli_provider_allowed("grok", &cli_provider, "agent.run").unwrap_err();
    assert!(agent_err.contains("agent.run"), "{agent_err}");

    assert!(ensure_cli_provider_allowed("openai", &api_provider, "judge").is_ok());
    assert!(ensure_cli_provider_allowed("openai", &api_provider, "agent.run").is_ok());
}
