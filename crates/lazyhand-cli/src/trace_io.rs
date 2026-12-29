use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use lazyhand_format::{WorkflowPackage, Workspace};
use lazyhand_runtime::{ExecutionContext, RunResult, historic_from_spans};
use lazyhand_telemetry::{SpanRecord, TraceRecorder};
use serde_json::Value;
use sha2::{Digest, Sha256};

const HISTORY_DIR: &str = "history";
const RUNS_SUBDIR: &str = "runs";
const PROJECTS_SUBDIR: &str = "projects";
const LAST_TRACE_FILE: &str = "last-trace.jsonl";

pub(crate) fn default_last_trace_path() -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    legacy_last_trace_path(&cwd)
}

pub(crate) fn legacy_last_trace_path(dir: &Path) -> PathBuf {
    dir.join(".lazyhand").join(LAST_TRACE_FILE)
}

pub(crate) fn write_spans_jsonl(path: &Path, spans: &[SpanRecord]) -> Result<()> {
    lazyhand_telemetry::write_spans_jsonl(path, spans)?;
    Ok(())
}

pub(crate) fn canonical_path(path: &Path) -> PathBuf {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    strip_verbatim_prefix(resolved)
}

fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    if let Some(s) = path.to_str()
        && let Some(stripped) = s.strip_prefix(r"\\?\")
    {
        return PathBuf::from(stripped);
    }
    path
}

fn own_root(pkg: &WorkflowPackage) -> PathBuf {
    let source = canonical_path(pkg.root.as_std_path());
    Workspace::discover(&source)
        .map(|ws| canonical_path(ws.root.as_std_path()))
        .unwrap_or(source)
}

pub(crate) fn is_external_target(pkg: &WorkflowPackage, run_dir: &Path) -> bool {
    canonical_path(run_dir) != own_root(pkg)
}

fn is_external_run(pkg: &WorkflowPackage, ctx: &ExecutionContext) -> bool {
    ctx.restricted || is_external_target(pkg, &ctx.run_dir)
}

fn path_key(path: &Path) -> String {
    let canonical = canonical_path(path);
    let digest = Sha256::digest(canonical.to_string_lossy().as_bytes());
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

fn sanitize_run_id(run_id: &str) -> String {
    let mut out: String = run_id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    while out.starts_with('.') {
        out.remove(0);
    }
    if out.is_empty() {
        "run".to_string()
    } else {
        out
    }
}

fn is_safe_run_id(run: &str) -> bool {
    if run.is_empty() || run.starts_with('.') {
        return false;
    }
    let mut components = Path::new(run).components();
    matches!(
        (components.next(), components.next()),
        (Some(Component::Normal(_)), None)
    )
}

fn history_root(state_dir: &Path) -> PathBuf {
    state_dir.join(HISTORY_DIR)
}

fn project_last_trace_path(state_dir: &Path, project_dir: &Path) -> PathBuf {
    history_root(state_dir)
        .join(PROJECTS_SUBDIR)
        .join(path_key(project_dir))
        .join(LAST_TRACE_FILE)
}

fn workflow_runs_dir(state_dir: &Path, pkg: &WorkflowPackage) -> PathBuf {
    history_root(state_dir)
        .join(RUNS_SUBDIR)
        .join(path_key(pkg.root.as_std_path()))
}

fn external_run_dir(state_dir: &Path, pkg: &WorkflowPackage, target_dir: &Path) -> PathBuf {
    workflow_runs_dir(state_dir, pkg).join(path_key(target_dir))
}

pub(crate) fn private_run_trace_path_with_state_dir(
    state_dir: &Path,
    pkg: &WorkflowPackage,
    target_dir: &Path,
    run_id: &str,
) -> Result<PathBuf> {
    if !is_safe_run_id(run_id)
        || run_id.contains("..")
        || !run_id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
    {
        bail!("unsafe run id `{run_id}`");
    }
    Ok(external_run_dir(state_dir, pkg, target_dir).join(format!("{run_id}.jsonl")))
}

fn create_private_dir_all(root: &Path, dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir)
        .with_context(|| format!("failed to create directory {}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut cur = dir.to_path_buf();
        loop {
            std::fs::set_permissions(&cur, std::fs::Permissions::from_mode(0o700))
                .with_context(|| format!("failed to restrict permissions on {}", cur.display()))?;
            if cur == root || !cur.pop() {
                break;
            }
        }
    }
    #[cfg(not(unix))]
    let _ = root;
    Ok(())
}

fn write_spans_to_file(file: &mut File, spans: &[SpanRecord]) -> Result<()> {
    for span in spans {
        writeln!(file, "{}", serde_json::to_string(span)?)?;
    }
    file.flush()?;
    Ok(())
}

fn open_private_new(path: &Path) -> std::io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}

fn lock_file_permissions(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .with_context(|| format!("failed to restrict permissions on {}", path.display()))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn write_private_unique_spans_jsonl(
    root: &Path,
    dir: &Path,
    run_id: &str,
    spans: &[SpanRecord],
) -> Result<PathBuf> {
    create_private_dir_all(root, dir)?;
    let stem = sanitize_run_id(run_id);
    for attempt in 0u32..1000 {
        let name = if attempt == 0 {
            format!("{stem}.jsonl")
        } else {
            format!("{stem}-{}.jsonl", attempt + 1)
        };
        let path = dir.join(name);
        match open_private_new(&path) {
            Ok(mut file) => {
                write_spans_to_file(&mut file, spans)?;
                lock_file_permissions(&path)?;
                return Ok(path);
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(err).with_context(|| format!("failed to create {}", path.display()));
            }
        }
    }
    bail!(
        "could not allocate unique trace path for run `{run_id}` in {}",
        dir.display()
    )
}

fn write_private_atomic_spans_jsonl(root: &Path, path: &Path, spans: &[SpanRecord]) -> Result<()> {
    let parent = path
        .parent()
        .context("trace path has no parent directory")?;
    create_private_dir_all(root, parent)?;
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    for attempt in 0u32..100 {
        let tmp = parent.join(format!(".tmp-{pid}-{nanos}-{attempt}.jsonl"));
        match open_private_new(&tmp) {
            Ok(mut file) => {
                if let Err(err) = write_spans_to_file(&mut file, spans) {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(err);
                }
                drop(file);
                if let Err(err) = lock_file_permissions(&tmp) {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(err);
                }
                #[cfg(windows)]
                if path.exists() {
                    let _ = std::fs::remove_file(path);
                }
                if let Err(err) = std::fs::rename(&tmp, path) {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(err)
                        .with_context(|| format!("failed to replace {}", path.display()));
                }
                return Ok(());
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(err).with_context(|| format!("failed to create {}", tmp.display()));
            }
        }
    }
    bail!(
        "could not allocate temporary trace file in {}",
        parent.display()
    )
}

#[allow(dead_code)]
pub(crate) fn record_run(
    pkg: &WorkflowPackage,
    ctx: &ExecutionContext,
    result: &RunResult,
) -> Result<()> {
    let state = lazyhand_secrets::state_dir();
    record_run_with_state_dir(state.as_deref(), pkg, ctx, result)
}

#[allow(dead_code)]
pub(crate) fn record_run_with_state_dir(
    state_dir: Option<&Path>,
    pkg: &WorkflowPackage,
    ctx: &ExecutionContext,
    result: &RunResult,
) -> Result<()> {
    if is_external_run(pkg, ctx) {
        let state = state_dir
            .context("could not determine Lazyhand state directory for external run history")?;
        let root = history_root(state);
        let run_dir = external_run_dir(state, pkg, &ctx.run_dir);
        write_private_unique_spans_jsonl(&root, &run_dir, &result.run_id, &result.spans)?;
        let last = project_last_trace_path(state, &ctx.run_dir);
        write_private_atomic_spans_jsonl(&root, &last, &result.spans)?;
        return Ok(());
    }

    let legacy_last = legacy_last_trace_path(&ctx.run_dir);
    write_spans_jsonl(&legacy_last, &result.spans)?;
    if let Some(workspace) = Workspace::discover(pkg.root.as_std_path()) {
        let path = workspace.run_trace_path(&result.run_id);
        write_spans_jsonl(&path, &result.spans)?;
    }
    if let Some(state) = state_dir {
        let root = history_root(state);
        let last = project_last_trace_path(state, &ctx.run_dir);
        write_private_atomic_spans_jsonl(&root, &last, &result.spans)?;
    }
    Ok(())
}

pub(crate) fn resolve_last_trace_path_with_state_dir(
    state_dir: Option<&Path>,
    cwd: &Path,
) -> PathBuf {
    let ws_root = Workspace::discover(cwd).map(|ws| canonical_path(ws.root.as_std_path()));
    let cwd_canon = canonical_path(cwd);

    let mut candidates = Vec::new();
    if let Some(state) = state_dir {
        candidates.push(project_last_trace_path(state, &cwd_canon));
        if let Some(root) = &ws_root
            && root != &cwd_canon
        {
            candidates.push(project_last_trace_path(state, root));
        }
    }
    candidates.push(legacy_last_trace_path(cwd));
    if let Some(root) = &ws_root
        && root != &cwd_canon
    {
        candidates.push(legacy_last_trace_path(root));
    }

    let mut best: Option<(PathBuf, Option<SystemTime>)> = None;
    for candidate in &candidates {
        if !candidate.is_file() {
            continue;
        }
        let mtime = candidate.metadata().and_then(|m| m.modified()).ok();
        let replace = match &best {
            None => true,
            Some((_, best_mtime)) => mtime > *best_mtime,
        };
        if replace {
            best = Some((candidate.clone(), mtime));
        }
    }

    best.map(|(path, _)| path)
        .unwrap_or_else(|| candidates.into_iter().next().unwrap())
}

pub(crate) fn resolve_trace_id_with_state_dir(
    state_dir: Option<&Path>,
    cwd: &Path,
    run_id: &str,
) -> Result<Option<PathBuf>> {
    if !is_safe_run_id(run_id) {
        return Ok(None);
    }
    let Some(state) = state_dir else {
        return Ok(None);
    };
    let runs_root = history_root(state).join(RUNS_SUBDIR);
    if !runs_root.is_dir() {
        return Ok(None);
    }

    let filename = format!("{run_id}.jsonl");
    let mut target_keys = vec![path_key(cwd)];
    if let Some(ws) = Workspace::discover(cwd) {
        let ws_key = path_key(ws.root.as_std_path());
        if !target_keys.contains(&ws_key) {
            target_keys.push(ws_key);
        }
    }

    let mut project_matches = Vec::new();
    let mut all_matches = Vec::new();
    for source_entry in std::fs::read_dir(&runs_root)? {
        let source_entry = source_entry?;
        if !source_entry.file_type()?.is_dir() {
            continue;
        }
        let source_dir = source_entry.path();
        for target_entry in std::fs::read_dir(&source_dir)? {
            let target_entry = target_entry?;
            if !target_entry.file_type()?.is_dir() {
                continue;
            }
            let candidate = target_entry.path().join(&filename);
            if !candidate.is_file() {
                continue;
            }
            let key = target_entry.file_name().to_string_lossy().into_owned();
            if target_keys.iter().any(|k| k == &key) {
                project_matches.push(candidate.clone());
            }
            all_matches.push(candidate);
        }
    }

    if project_matches.len() == 1 {
        return Ok(project_matches.into_iter().next());
    }
    if project_matches.len() > 1 {
        bail!(
            "trace id `{run_id}` is ambiguous across multiple workflows in this project; pass the trace file path"
        );
    }
    if all_matches.len() == 1 {
        return Ok(all_matches.into_iter().next());
    }
    if all_matches.len() > 1 {
        bail!(
            "trace id `{run_id}` is ambiguous across multiple recorded runs; pass the trace file path"
        );
    }
    Ok(None)
}

pub(crate) fn workflow_history_paths_with_state_dir(
    state_dir: Option<&Path>,
    pkg: &WorkflowPackage,
) -> Vec<PathBuf> {
    let Some(state) = state_dir else {
        return Vec::new();
    };
    let dir = workflow_runs_dir(state, pkg);
    let Ok(targets) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    for target_entry in targets.flatten() {
        let Ok(file_type) = target_entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        let Ok(files) = std::fs::read_dir(target_entry.path()) else {
            continue;
        };
        for file in files.flatten() {
            let path = file.path();
            if path.extension().is_some_and(|e| e == "jsonl")
                && file.file_type().is_ok_and(|t| t.is_file())
            {
                paths.push(path);
            }
        }
    }
    paths
}

#[allow(dead_code)]
pub(crate) fn resolve_resume_path(pkg: &WorkflowPackage, run: &str) -> Result<PathBuf> {
    let state = lazyhand_secrets::state_dir();
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    resolve_resume_path_with_state_dir(state.as_deref(), &cwd, pkg, run)
}

pub(crate) fn resolve_resume_path_with_state_dir(
    state_dir: Option<&Path>,
    cwd: &Path,
    pkg: &WorkflowPackage,
    run: &str,
) -> Result<PathBuf> {
    if run == "last" {
        let last = resolve_last_trace_path_with_state_dir(state_dir, cwd);
        if last.is_file() {
            return Ok(last);
        }
        bail!("run `last` was not found");
    }

    let as_path = PathBuf::from(run);
    if as_path.is_file() {
        return Ok(as_path);
    }

    if is_safe_run_id(run) {
        if let Some(state) = state_dir {
            let filename = format!("{run}.jsonl");
            let mut preferred = vec![external_run_dir(state, pkg, cwd).join(&filename)];
            if let Some(ws) = Workspace::discover(cwd) {
                let candidate = external_run_dir(state, pkg, ws.root.as_std_path()).join(&filename);
                if !preferred.contains(&candidate) {
                    preferred.push(candidate);
                }
            }
            for candidate in preferred {
                if candidate.is_file() {
                    return Ok(candidate);
                }
            }

            let matches: Vec<PathBuf> = workflow_history_paths_with_state_dir(Some(state), pkg)
                .into_iter()
                .filter(|path| path.file_name().and_then(|n| n.to_str()) == Some(filename.as_str()))
                .collect();
            if matches.len() == 1 {
                return Ok(matches.into_iter().next().unwrap());
            }
            if matches.len() > 1 {
                bail!(
                    "run `{run}` is ambiguous across multiple target directories; pass the trace file path"
                );
            }
        }

        if let Some(workspace) = Workspace::discover(pkg.root.as_std_path()) {
            let path = workspace.run_trace_path(run);
            if path.is_file() {
                return Ok(path);
            }
        }
    }

    bail!("run `{run}` was not found")
}

#[allow(dead_code)]
pub(crate) fn resume_target(
    pkg: &WorkflowPackage,
    path: &Path,
    explicit: Option<&Path>,
) -> Result<Option<PathBuf>> {
    let spans = TraceRecorder::read_jsonl(path)
        .with_context(|| format!("reading trace {}", path.display()))?;
    let historic = historic_from_spans(&spans).map_err(anyhow::Error::msg)?;
    let root = spans
        .iter()
        .find(|span| span.parent_span_id.is_none() && span.name == "lazyhand.run")
        .context("trace has no lazyhand.run span")?;
    if root
        .attributes
        .get("run.authoring")
        .and_then(Value::as_bool)
        == Some(true)
    {
        bail!(
            "authoring cannot resume from a step; retry from TUI history or use evolve --from to continue an editable draft"
        );
    }

    let pkg_source = canonical_path(pkg.root.as_std_path());
    let pkg_own_root = own_root(pkg);

    if let Some(recorded_source) = &historic.workflow_source {
        if canonical_path(recorded_source) != pkg_source {
            bail!(
                "trace `{}` belongs to workflow `{}` instead of `{}`",
                path.display(),
                recorded_source.display(),
                pkg_source.display()
            );
        }
    } else {
        check_legacy_source(pkg, path, &root.attributes)?;
    }

    let explicit_canon = match explicit {
        Some(dir) => Some(existing_canonical_dir(dir, "execution target")?),
        None => None,
    };

    if let Some(recorded_dir) = &historic.run_dir {
        let recorded_canon = existing_canonical_dir(recorded_dir, "recorded run target")?;
        if let Some(exp) = &explicit_canon
            && exp != &recorded_canon
        {
            bail!(
                "--dir `{}` does not match recorded run target `{}`",
                exp.display(),
                recorded_canon.display()
            );
        }
        return Ok(Some(recorded_canon));
    }

    if let Some(exp) = explicit_canon {
        if exp != pkg_own_root {
            bail!(
                "legacy trace `{}` has no recorded run.dir and cannot be resumed with --dir `{}`",
                path.display(),
                exp.display()
            );
        }
        return Ok(Some(exp));
    }

    Ok(None)
}

fn existing_canonical_dir(path: &Path, label: &str) -> Result<PathBuf> {
    if !path.exists() {
        bail!("{label} `{}` does not exist", path.display());
    }
    let canon = std::fs::canonicalize(path)
        .map(strip_verbatim_prefix)
        .with_context(|| format!("{label} `{}` cannot be resolved", path.display()))?;
    if !canon.is_dir() {
        bail!("{label} `{}` is not a directory", path.display());
    }
    Ok(canon)
}

fn check_legacy_source(
    pkg: &WorkflowPackage,
    path: &Path,
    attrs: &std::collections::BTreeMap<String, Value>,
) -> Result<()> {
    let recorded_name = attrs.get("workflow.name").and_then(Value::as_str);
    if recorded_name != Some(pkg.manifest.name.as_str()) {
        bail!(
            "legacy trace `{}` belongs to workflow `{}` instead of `{}`",
            path.display(),
            recorded_name.unwrap_or("unknown"),
            pkg.manifest.name
        );
    }
    let ws = Workspace::discover(pkg.root.as_std_path());
    let expected = pkg.trace_path(ws.as_ref());
    let recorded_path = attrs.get("workflow.path").and_then(Value::as_str);
    if recorded_path != Some(expected.as_str()) && !(expected == "." && recorded_path.is_none()) {
        bail!(
            "legacy trace `{}` belongs to workflow path `{}` instead of `{expected}`",
            path.display(),
            recorded_path.unwrap_or("<none>")
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests;
