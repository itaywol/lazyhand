use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;

use lazyhand_format::{LimitsSpec, RUNS_DIR, WORKFLOWS_DIR};
use lazyhand_mcp::McpHub;
use lazyhand_policy::PathResolver;
use lazyhand_providers::DecisionProvider;
use tokio::process::Command;

use crate::capabilities::CapabilityCx;

const SYSTEM_RO_PATHS: &[&str] = &[
    "/usr",
    "/bin",
    "/sbin",
    "/lib",
    "/lib64",
    "/nix/store",
    "/run/current-system",
    "/etc/passwd",
    "/etc/group",
    "/etc/nsswitch.conf",
    "/etc/hosts",
    "/etc/resolv.conf",
    "/etc/localtime",
    "/etc/ld.so.cache",
    "/etc/ld.so.conf",
    "/etc/ld.so.conf.d",
    "/etc/ssl",
    "/etc/ssl/certs",
    "/etc/ca-certificates",
    "/etc/pki",
    "/etc/profiles",
];

const SYSTEM_WRITE_FORBIDDEN: &[&str] = &[
    "/", "/usr", "/bin", "/sbin", "/lib", "/lib64", "/etc", "/nix", "/proc", "/dev", "/sys",
    "/run", "/var", "/boot", "/root",
];

const WORKFLOW_SOURCE_ENTRIES: &[&str] = &[
    "manifest.yaml",
    "workflow.lua",
    "overrides",
    "prompts",
    "tests",
    "mcp.lock.json",
    "lazyhand.toml",
];

const HIDDEN_STATE_DIRS: &[&str] = &[".lazyhand", RUNS_DIR, "_drafts"];

const DEFAULT_SANDBOX_BIN_DIRS: &[&str] = &[
    "/run/current-system/sw/bin",
    "/usr/local/bin",
    "/usr/bin",
    "/bin",
];

pub(crate) fn is_restricted(cx: &CapabilityCx) -> bool {
    cx.execution.as_ref().is_some_and(|exec| exec.restricted)
}

pub(crate) fn restricted_run_dir(cx: &CapabilityCx) -> &Path {
    cx.execution
        .as_ref()
        .map(|exec| exec.run_dir.as_path())
        .unwrap_or_else(|| cx.policy.resolver().base_dir())
}

pub(crate) fn restricted_cli_provider_error(alias: &str, command: &str, surface: &str) -> String {
    format!(
        "restricted runs do not support CLI model provider `{alias}` (`{command}`) for {surface} because CLI backend subprocess isolation is unsupported; configure an API provider (e.g. openai, anthropic, ollama) or run without restricted mode"
    )
}

pub(crate) fn ensure_cli_provider_allowed(
    alias: &str,
    provider: &dyn DecisionProvider,
    surface: &str,
) -> Result<(), String> {
    if let Some(cli) = provider.cli_agent() {
        return Err(restricted_cli_provider_error(alias, &cli.command, surface));
    }
    Ok(())
}

pub(crate) fn ensure_mcp_server_allowed(hub: &McpHub, server: &str) -> Result<(), String> {
    if hub.is_http_server(server) {
        return Ok(());
    }
    Err(format!(
        "restricted runs require HTTP MCP; server {server} is unconfigured or uses unsupported stdio"
    ))
}

pub(crate) struct ShellIsolationRequest<'a> {
    pub exec_path: &'a Path,
    pub resolved_program: &'a Path,
    pub args: &'a [String],
    pub cwd: &'a Path,
    pub run_dir: &'a Path,
    pub pkg_root: &'a Path,
    pub workspace_root: Option<&'a Path>,
    pub protected_roots: &'a [PathBuf],
    pub limits: &'a LimitsSpec,
    pub resolver: &'a PathResolver,
    pub plain_env: &'a [(String, String)],
    pub secret_env: &'a [(String, String)],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SandboxCommandSpec {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub cwd: PathBuf,
    pub env: Vec<(OsString, OsString)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OverlayKind {
    ReadOnlyBind,
    Tmpfs,
}

pub(crate) fn build_restricted_shell_command(
    req: &ShellIsolationRequest<'_>,
) -> Result<Command, String> {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = req;
        Err(format!(
            "restricted shell execution requires Linux bubblewrap (bwrap) isolation, which is unsupported on {}; run on Linux with bwrap installed or without restricted mode",
            std::env::consts::OS
        ))
    }

    #[cfg(target_os = "linux")]
    {
        let bwrap_path = which::which("bwrap").map_err(|_| {
            "restricted shell execution requires `bwrap` (bubblewrap) on PATH, but it was not found; install bubblewrap or disable restricted shell execution".to_string()
        })?;
        let system_ro = existing_system_ro_paths();
        let personal_roots = personal_state_roots();
        let spec = plan_bwrap_command(&bwrap_path, req, &system_ro, &personal_roots)?;

        let mut cmd = Command::new(&spec.program);
        cmd.env_clear()
            .envs(spec.env.iter().map(|(key, value)| (key, value)))
            .args(&spec.args)
            .current_dir(&spec.cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        crate::process::isolate_process_group(&mut cmd);
        Ok(cmd)
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn existing_system_ro_paths() -> Vec<PathBuf> {
    SYSTEM_RO_PATHS
        .iter()
        .map(PathBuf::from)
        .filter(|path| path.exists())
        .collect()
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn personal_state_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let mut push = |path: PathBuf| {
        if let Ok(canon) = dunce::canonicalize(&path)
            && canon != path
        {
            roots.push(canon);
        }
        roots.push(path);
    };

    if let Some(dir) = lazyhand_secrets::user_config_dir() {
        push(dir);
    }
    if let Some(dir) = lazyhand_secrets::state_dir() {
        push(dir);
    }
    if let Some(dir) = lazyhand_format::personal_workspace_dir() {
        push(dir);
    }
    if let Some(val) = std::env::var_os(lazyhand_secrets::CONFIG_DIR_ENV)
        && !val.is_empty()
    {
        push(PathBuf::from(val));
    }
    if let Some(val) = std::env::var_os(lazyhand_secrets::STATE_DIR_ENV)
        && !val.is_empty()
    {
        push(PathBuf::from(val));
    }
    if let Ok(val) = std::env::var("LAZYHAND_DATA_DIR")
        && !val.trim().is_empty()
    {
        push(PathBuf::from(val.trim()));
    }
    for var in [
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_STATE_HOME",
        "XDG_CACHE_HOME",
    ] {
        if let Some(val) = std::env::var_os(var)
            && !val.is_empty()
        {
            push(PathBuf::from(val).join("lazyhand"));
        }
    }
    if let Some(home) = std::env::var_os("HOME")
        && !home.is_empty()
    {
        let home = PathBuf::from(home);
        for rel in [
            ".config/lazyhand",
            ".local/share/lazyhand",
            ".local/state/lazyhand",
            ".cache/lazyhand",
            ".grok",
            ".ssh",
            ".gnupg",
            ".aws",
            ".kube",
            ".docker",
            ".netrc",
            ".git-credentials",
            ".npmrc",
            ".pypirc",
            ".cargo/credentials",
            ".cargo/credentials.toml",
        ] {
            push(home.join(rel));
        }
    }

    dedup_paths(roots)
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn plan_bwrap_command(
    bwrap_path: &Path,
    req: &ShellIsolationRequest<'_>,
    system_ro_paths: &[PathBuf],
    personal_roots: &[PathBuf],
) -> Result<SandboxCommandSpec, String> {
    let run_dir = dunce::canonicalize(req.run_dir).map_err(|err| {
        format!(
            "restricted shell cannot resolve run directory `{}`: {err}",
            req.run_dir.display()
        )
    })?;
    let cwd = dunce::canonicalize(req.cwd).map_err(|err| {
        format!(
            "restricted shell cannot resolve working directory `{}`: {err}",
            req.cwd.display()
        )
    })?;
    if !cwd.is_dir() {
        return Err(format!(
            "restricted shell working directory `{}` is not a directory",
            cwd.display()
        ));
    }
    if !cwd.starts_with(&run_dir) {
        return Err(format!(
            "restricted shell working directory `{}` lies outside run target `{}`",
            cwd.display(),
            run_dir.display()
        ));
    }
    if overlaps_personal_state(&cwd, personal_roots) {
        return Err(format!(
            "restricted shell working directory `{}` overlaps protected personal state",
            cwd.display()
        ));
    }

    let pkg_root = canonicalize_best_effort(req.pkg_root);
    let workspace_root = req.workspace_root.map(canonicalize_best_effort);
    let mut protected_roots: Vec<PathBuf> = req
        .protected_roots
        .iter()
        .map(|root| canonicalize_best_effort(root))
        .collect();
    if !protected_roots.iter().any(|root| root == &pkg_root) {
        protected_roots.push(pkg_root.clone());
    }

    let read_mounts = resolve_read_mounts(
        &req.limits.folders.read,
        req.resolver,
        &run_dir,
        &pkg_root,
        personal_roots,
    )?;
    let write_mounts = resolve_write_mounts(
        &req.limits.folders.write,
        req.resolver,
        &run_dir,
        workspace_root.as_deref(),
        &protected_roots,
        personal_roots,
    )?;

    let cwd_covered = read_mounts
        .iter()
        .chain(write_mounts.iter())
        .any(|mount| mount.is_dir() && cwd.starts_with(mount));
    if !cwd_covered {
        return Err(format!(
            "restricted shell working directory `{}` is not covered by limits.folders.read or limits.folders.write",
            cwd.display()
        ));
    }

    let sandbox_exec = select_sandbox_exec(
        req.exec_path,
        req.resolved_program,
        system_ro_paths,
        &read_mounts,
        &write_mounts,
        personal_roots,
    )?;

    let env_map = build_minimal_env(
        system_ro_paths,
        &sandbox_exec,
        req.plain_env,
        req.secret_env,
    )?;

    let overlays = collect_protection_overlays(
        &run_dir,
        workspace_root.as_deref(),
        &protected_roots,
        &write_mounts,
    );

    let mut args: Vec<OsString> = Vec::new();
    for flag in [
        "--unshare-all",
        "--unshare-net",
        "--die-with-parent",
        "--new-session",
    ] {
        args.push(OsString::from(flag));
    }

    push_pair(&mut args, "--proc", "/proc");
    push_pair(&mut args, "--dev", "/dev");
    push_pair(&mut args, "--tmpfs", "/tmp");
    push_pair(&mut args, "--tmpfs", "/run");

    for path in system_ro_paths {
        push_bind(&mut args, "--ro-bind", path);
    }
    for path in &read_mounts {
        push_bind(&mut args, "--ro-bind", path);
    }
    for path in &write_mounts {
        push_bind(&mut args, "--bind", path);
    }
    for (path, kind) in overlays {
        match kind {
            OverlayKind::ReadOnlyBind => push_bind(&mut args, "--ro-bind", &path),
            OverlayKind::Tmpfs => push_pair(&mut args, "--tmpfs", path.as_os_str()),
        }
    }

    push_pair(&mut args, "--chdir", cwd.as_os_str());

    args.push(OsString::from("--"));
    args.push(sandbox_exec.into_os_string());
    for arg in req.args {
        args.push(OsString::from(arg));
    }

    Ok(SandboxCommandSpec {
        program: bwrap_path.to_path_buf(),
        args,
        cwd,
        env: env_map
            .into_iter()
            .map(|(key, value)| (OsString::from(key), OsString::from(value)))
            .collect(),
    })
}

fn resolve_read_mounts(
    entries: &[String],
    resolver: &PathResolver,
    run_dir: &Path,
    pkg_root: &Path,
    personal_roots: &[PathBuf],
) -> Result<Vec<PathBuf>, String> {
    let mut mounts = Vec::new();
    for raw in entries {
        let resolved = resolve_concrete_folder(raw, resolver, "read")?;
        if resolved == Path::new("/") {
            return Err(format!(
                "restricted shell refuses filesystem root `{raw}` in limits.folders.read"
            ));
        }
        if overlaps_personal_state(&resolved, personal_roots) {
            return Err(format!(
                "restricted shell refuses limits.folders.read `{raw}` because it overlaps personal state"
            ));
        }
        if !resolved.starts_with(run_dir) && !resolved.starts_with(pkg_root) {
            return Err(format!(
                "restricted shell refuses limits.folders.read `{raw}` (`{}`) outside run target `{}`",
                resolved.display(),
                run_dir.display()
            ));
        }
        if resolved.exists() {
            let canon = dunce::canonicalize(&resolved).map_err(|err| {
                format!("restricted shell cannot canonicalize read folder `{raw}`: {err}")
            })?;
            if overlaps_personal_state(&canon, personal_roots)
                || (!canon.starts_with(run_dir) && !canon.starts_with(pkg_root))
            {
                return Err(format!(
                    "restricted shell refuses limits.folders.read `{raw}` resolving to `{}` outside allowed scope",
                    canon.display()
                ));
            }
            mounts.push(canon);
        }
    }
    Ok(sort_and_dedup_mounts(mounts))
}

fn resolve_write_mounts(
    entries: &[String],
    resolver: &PathResolver,
    run_dir: &Path,
    workspace_root: Option<&Path>,
    protected_roots: &[PathBuf],
    personal_roots: &[PathBuf],
) -> Result<Vec<PathBuf>, String> {
    let mut mounts = Vec::new();
    for raw in entries {
        let resolved = resolve_concrete_folder(raw, resolver, "write")?;
        if is_forbidden_system_write(&resolved) {
            return Err(format!(
                "restricted shell refuses system path `{raw}` in limits.folders.write"
            ));
        }
        if overlaps_personal_state(&resolved, personal_roots) {
            return Err(format!(
                "restricted shell refuses limits.folders.write `{raw}` because it overlaps personal state"
            ));
        }
        if !resolved.starts_with(run_dir) {
            return Err(format!(
                "restricted shell refuses limits.folders.write `{raw}` (`{}`) outside run target `{}`",
                resolved.display(),
                run_dir.display()
            ));
        }
        if !resolved.exists() {
            return Err(format!(
                "restricted shell cannot safely bind nonexistent write folder `{raw}` (`{}`); create it first or narrow limits.folders.write",
                resolved.display()
            ));
        }
        let canon = dunce::canonicalize(&resolved).map_err(|err| {
            format!("restricted shell cannot canonicalize write folder `{raw}`: {err}")
        })?;
        if !canon.starts_with(run_dir) || overlaps_personal_state(&canon, personal_roots) {
            return Err(format!(
                "restricted shell refuses limits.folders.write `{raw}` resolving to `{}` outside run target",
                canon.display()
            ));
        }
        if has_git_component(&canon) {
            return Err(format!(
                "restricted shell refuses limits.folders.write `{raw}` targeting protected `.git` metadata"
            ));
        }
        if targets_protected_metadata(&canon, run_dir, workspace_root, protected_roots) {
            return Err(format!(
                "restricted shell refuses limits.folders.write `{raw}` targeting protected workflow or workspace metadata"
            ));
        }
        mounts.push(canon);
    }
    Ok(sort_and_dedup_mounts(mounts))
}

fn resolve_concrete_folder(
    raw: &str,
    resolver: &PathResolver,
    kind: &str,
) -> Result<PathBuf, String> {
    let expanded = resolver.expand_input_ref(raw).map_err(|err| {
        format!("restricted shell cannot resolve limits.folders.{kind} `{raw}`: {err}")
    })?;
    if expanded.contains('*') || expanded.contains('?') || expanded.contains('[') {
        return Err(format!(
            "restricted shell cannot safely enforce glob pattern `{raw}` in limits.folders.{kind}; use explicit directory paths instead"
        ));
    }
    resolver.resolve_path(raw).map_err(|err| {
        format!("restricted shell cannot resolve limits.folders.{kind} `{raw}`: {err}")
    })
}

fn collect_protection_overlays(
    run_dir: &Path,
    workspace_root: Option<&Path>,
    protected_roots: &[PathBuf],
    write_mounts: &[PathBuf],
) -> Vec<(PathBuf, OverlayKind)> {
    let mut map: BTreeMap<PathBuf, OverlayKind> = BTreeMap::new();
    let mut add_overlay = |path: PathBuf, kind: OverlayKind| {
        if !path.exists() {
            return;
        }
        let target = canonicalize_best_effort(&path);
        if !write_mounts.iter().any(|mount| target.starts_with(mount)) {
            return;
        }
        match map.get(&target) {
            Some(OverlayKind::Tmpfs) => {}
            _ => {
                map.insert(target, kind);
            }
        }
    };

    add_overlay(run_dir.join(".git"), OverlayKind::ReadOnlyBind);
    for mount in write_mounts {
        add_overlay(mount.join(".git"), OverlayKind::ReadOnlyBind);
    }

    for root in protected_roots {
        if !root.exists() {
            continue;
        }
        let is_exact_write_root = write_mounts.iter().any(|mount| mount == root);
        if is_exact_write_root {
            for entry in WORKFLOW_SOURCE_ENTRIES {
                add_overlay(root.join(entry), OverlayKind::ReadOnlyBind);
            }
        } else {
            add_overlay(root.clone(), OverlayKind::ReadOnlyBind);
        }
    }

    if run_dir.join("lazyhand.toml").is_file() {
        add_overlay(run_dir.join("lazyhand.toml"), OverlayKind::ReadOnlyBind);
        add_overlay(run_dir.join(WORKFLOWS_DIR), OverlayKind::ReadOnlyBind);
        for rel in HIDDEN_STATE_DIRS {
            let candidate = run_dir.join(rel);
            if candidate.is_dir() {
                add_overlay(candidate, OverlayKind::Tmpfs);
            } else if candidate.exists() {
                add_overlay(candidate, OverlayKind::ReadOnlyBind);
            }
        }
    }

    if let Some(ws) = workspace_root {
        add_overlay(ws.join("lazyhand.toml"), OverlayKind::ReadOnlyBind);
        add_overlay(ws.join(WORKFLOWS_DIR), OverlayKind::ReadOnlyBind);
        for rel in HIDDEN_STATE_DIRS {
            let candidate = ws.join(rel);
            if candidate.is_dir() {
                add_overlay(candidate, OverlayKind::Tmpfs);
            } else if candidate.exists() {
                add_overlay(candidate, OverlayKind::ReadOnlyBind);
            }
        }
    }

    let mut out: Vec<(PathBuf, OverlayKind)> = map.into_iter().collect();
    out.sort_by(|(a, _), (b, _)| {
        a.components()
            .count()
            .cmp(&b.components().count())
            .then_with(|| a.cmp(b))
    });
    out
}

fn targets_protected_metadata(
    target: &Path,
    run_dir: &Path,
    workspace_root: Option<&Path>,
    protected_roots: &[PathBuf],
) -> bool {
    if target == run_dir.join("lazyhand.toml") {
        return true;
    }
    for rel in HIDDEN_STATE_DIRS {
        if target.starts_with(run_dir.join(rel)) {
            return true;
        }
    }
    if let Some(ws) = workspace_root {
        if target == ws.join("lazyhand.toml") || target.starts_with(ws.join(WORKFLOWS_DIR)) {
            return true;
        }
        for rel in HIDDEN_STATE_DIRS {
            if target.starts_with(ws.join(rel)) {
                return true;
            }
        }
    }
    for root in protected_roots {
        if root == run_dir {
            for entry in WORKFLOW_SOURCE_ENTRIES {
                if target.starts_with(root.join(entry)) {
                    return true;
                }
            }
        } else if target.starts_with(root) {
            return true;
        }
    }
    false
}

fn select_sandbox_exec(
    exec_path: &Path,
    resolved_program: &Path,
    system_ro_paths: &[PathBuf],
    read_mounts: &[PathBuf],
    write_mounts: &[PathBuf],
    personal_roots: &[PathBuf],
) -> Result<PathBuf, String> {
    if is_path_accessible(
        exec_path,
        system_ro_paths,
        read_mounts,
        write_mounts,
        personal_roots,
    ) {
        return Ok(exec_path.to_path_buf());
    }
    if is_path_accessible(
        resolved_program,
        system_ro_paths,
        read_mounts,
        write_mounts,
        personal_roots,
    ) {
        return Ok(resolved_program.to_path_buf());
    }
    Err(format!(
        "restricted shell cannot execute `{}` because it lies outside mounted system, Nix, and granted project paths",
        resolved_program.display()
    ))
}

fn is_path_accessible(
    path: &Path,
    system_ro_paths: &[PathBuf],
    read_mounts: &[PathBuf],
    write_mounts: &[PathBuf],
    personal_roots: &[PathBuf],
) -> bool {
    if !path.is_absolute() || overlaps_personal_state(path, personal_roots) {
        return false;
    }
    system_ro_paths
        .iter()
        .chain(read_mounts.iter())
        .chain(write_mounts.iter())
        .any(|mount| path.starts_with(mount))
}

fn build_minimal_env(
    system_ro_paths: &[PathBuf],
    sandbox_exec: &Path,
    plain_env: &[(String, String)],
    secret_env: &[(String, String)],
) -> Result<BTreeMap<String, String>, String> {
    let mut env = BTreeMap::new();
    env.insert("HOME".into(), "/tmp".into());
    env.insert("TMPDIR".into(), "/tmp".into());
    env.insert("LANG".into(), "C.UTF-8".into());
    env.insert("TERM".into(), "dumb".into());

    let mut path_entries: Vec<String> = Vec::new();
    for dir in DEFAULT_SANDBOX_BIN_DIRS {
        let p = Path::new(dir);
        if system_ro_paths.iter().any(|mount| p.starts_with(mount)) && p.is_dir() {
            path_entries.push((*dir).to_string());
        }
    }
    if let Some(parent) = sandbox_exec.parent()
        && parent.starts_with("/nix/store")
        && let Some(text) = parent.to_str()
        && !path_entries.iter().any(|existing| existing == text)
    {
        path_entries.push(text.to_string());
    }
    if path_entries.is_empty() {
        path_entries.push("/usr/bin".into());
        path_entries.push("/bin".into());
    }
    env.insert("PATH".into(), path_entries.join(":"));

    for (key, value) in plain_env.iter().chain(secret_env.iter()) {
        validate_env_entry(key, value)?;
        env.insert(key.clone(), value.clone());
    }
    Ok(env)
}

fn validate_env_entry(key: &str, value: &str) -> Result<(), String> {
    if key.starts_with("LD_")
        || key.starts_with("BWRAP_")
        || matches!(
            key,
            "PATH" | "HOME" | "TMPDIR" | "GCONV_PATH" | "GLIBC_TUNABLES" | "LOCPATH"
        )
    {
        return Err(format!("restricted shell cannot override `{key}`"));
    }
    if key.is_empty() || key.contains('=') || key.contains('\0') {
        return Err(format!("invalid environment variable name `{key}`"));
    }
    if value.contains('\0') {
        return Err(format!("environment variable `{key}` contains a NUL byte"));
    }
    Ok(())
}

fn is_forbidden_system_write(path: &Path) -> bool {
    SYSTEM_WRITE_FORBIDDEN
        .iter()
        .map(Path::new)
        .any(|forbidden| {
            if forbidden == Path::new("/") {
                path == forbidden
            } else {
                path == forbidden || path.starts_with(forbidden)
            }
        })
}

fn overlaps_personal_state(path: &Path, personal_roots: &[PathBuf]) -> bool {
    personal_roots
        .iter()
        .any(|root| path == root || path.starts_with(root) || root.starts_with(path))
}

fn has_git_component(path: &Path) -> bool {
    path.components()
        .any(|comp| matches!(comp, Component::Normal(name) if name == ".git"))
}

fn canonicalize_best_effort(path: &Path) -> PathBuf {
    dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn dedup_paths(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let set: BTreeSet<PathBuf> = paths.into_iter().collect();
    set.into_iter().collect()
}

fn sort_and_dedup_mounts(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut out = dedup_paths(paths);
    out.sort_by(|a, b| {
        a.components()
            .count()
            .cmp(&b.components().count())
            .then_with(|| a.cmp(b))
    });
    out
}

fn push_pair(args: &mut Vec<OsString>, flag: &str, value: impl Into<OsString>) {
    args.push(OsString::from(flag));
    args.push(value.into());
}

fn push_bind(args: &mut Vec<OsString>, flag: &str, path: &Path) {
    args.push(OsString::from(flag));
    args.push(path.as_os_str().to_os_string());
    args.push(path.as_os_str().to_os_string());
}

#[cfg(test)]
mod tests;
