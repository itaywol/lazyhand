use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use globset::{Glob, GlobMatcher};
use lazyhand_format::{ByteSizeSpec, LimitsSpec};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use crate::resolver::{PathResolver, ResolverError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessMode {
    Read,
    Write,
}

#[derive(Debug, Error)]
pub enum LimitError {
    #[error("run exceeded timeout of {0:?}")]
    Timeout(Duration),

    #[error("path `{path}` is outside allowed {mode:?} folders")]
    PathNotAllowed { path: String, mode: AccessMode },

    #[error("host `{host}` is not allowed by limits.hosts")]
    HostNotAllowed { host: String },

    #[error("judge call limit exceeded ({used} > {max})")]
    MaxJudgeCallsExceeded { used: u32, max: u32 },

    #[error("output size limit exceeded ({actual} bytes > {max} bytes)")]
    MaxOutputBytesExceeded { actual: u64, max: u64 },

    #[error("path resolution error: {0}")]
    Resolver(#[from] ResolverError),
}

#[derive(Debug, Clone)]
pub enum FolderRule {
    Prefix(PathBuf),
    Glob(GlobMatcher),
}

impl FolderRule {
    pub fn compile(raw: &str, resolver: &PathResolver) -> Result<Self, ResolverError> {
        let expanded = resolver.expand_input_ref(raw)?;
        if expanded.contains('*') || expanded.contains('?') || expanded.contains('[') {
            let (anchor, path) = resolver.anchored_path(&expanded);
            let abs = if Path::new(path).is_absolute() {
                path.to_string()
            } else {
                let rel = path.trim_start_matches("./");
                if rel.is_empty() {
                    anchor.display().to_string()
                } else {
                    anchor.join(rel).display().to_string()
                }
            };
            let glob = Glob::new(&abs).map_err(|e| ResolverError::UnresolvablePath {
                path: raw.to_string(),
                reason: e.to_string(),
            })?;
            Ok(FolderRule::Glob(glob.compile_matcher()))
        } else {
            let resolved = resolver.resolve_path(raw)?;
            Ok(FolderRule::Prefix(resolved))
        }
    }

    pub fn matches(&self, resolved: &Path) -> bool {
        match self {
            FolderRule::Prefix(prefix) => resolved.starts_with(prefix),
            FolderRule::Glob(matcher) => matcher.is_match(resolved),
        }
    }
}

pub struct EnforcerHandle {
    pub cancel: CancellationToken,
    timer_task: Option<tokio::task::JoinHandle<()>>,
}

impl Drop for EnforcerHandle {
    fn drop(&mut self) {
        if let Some(t) = self.timer_task.take() {
            t.abort();
        }
    }
}

pub trait LimitEnforcer: Send + Sync {
    fn start(&self, parent_cancel: CancellationToken) -> EnforcerHandle;
    fn check_path(&self, resolved: &Path, mode: AccessMode) -> Result<(), LimitError>;
    fn check_host(&self, host: &str) -> Result<(), LimitError>;
    fn check_judge_call(&self) -> Result<u32, LimitError>;
    fn check_output_bytes(&self, len: u64) -> Result<(), LimitError>;
    fn limit_runtime_hosts(&self) -> bool;
    fn memory_limit_bytes(&self) -> Option<usize>;
    fn max_output_bytes(&self) -> u64;
}

pub struct HostEnforcer {
    timeout: Duration,
    memory_bytes: Option<usize>,
    read_rules: Vec<FolderRule>,
    write_rules: Vec<FolderRule>,
    hosts: Vec<String>,
    limit_runtime_hosts: bool,
    max_output_bytes: u64,
    max_judge_calls: u32,
    judge_calls: AtomicU32,
}

impl HostEnforcer {
    pub fn new(limits: &LimitsSpec, resolver: &PathResolver) -> Self {
        let read_rules = limits
            .folders
            .read
            .iter()
            .filter_map(|p| FolderRule::compile(p, resolver).ok())
            .collect();
        let write_rules = limits
            .folders
            .write
            .iter()
            .filter_map(|p| FolderRule::compile(p, resolver).ok())
            .collect();

        Self {
            timeout: limits.timeout.as_duration(),
            memory_bytes: limits.memory.map(|m| m.as_u64() as usize),
            read_rules,
            write_rules,
            hosts: limits
                .hosts
                .iter()
                .map(|h| h.to_ascii_lowercase())
                .collect(),
            limit_runtime_hosts: limits.limit_runtime_hosts,
            max_output_bytes: limits.max_output_bytes,
            max_judge_calls: limits.max_judge_calls,
            judge_calls: AtomicU32::new(0),
        }
    }

    pub fn host_matches(pattern: &str, host: &str) -> bool {
        if pattern == "*" || pattern.eq_ignore_ascii_case(host) {
            return true;
        }
        if let Some(suffix) = pattern.strip_prefix("*.") {
            return host.len() > suffix.len() + 1
                && host.as_bytes()[host.len() - suffix.len() - 1] == b'.'
                && host[host.len() - suffix.len()..].eq_ignore_ascii_case(suffix);
        }
        false
    }
}

impl LimitEnforcer for HostEnforcer {
    fn start(&self, parent_cancel: CancellationToken) -> EnforcerHandle {
        let cancel = parent_cancel.child_token();
        let timer_cancel = cancel.clone();
        let timeout = self.timeout;
        let timer_task = tokio::spawn(async move {
            tokio::select! {
                _ = tokio::time::sleep(timeout) => {
                    timer_cancel.cancel();
                }
                _ = timer_cancel.cancelled() => {}
            }
        });
        EnforcerHandle {
            cancel,
            timer_task: Some(timer_task),
        }
    }

    fn check_path(&self, resolved: &Path, mode: AccessMode) -> Result<(), LimitError> {
        let rules = match mode {
            AccessMode::Read => &self.read_rules,
            AccessMode::Write => &self.write_rules,
        };
        if rules.iter().any(|r| r.matches(resolved)) {
            Ok(())
        } else {
            Err(LimitError::PathNotAllowed {
                path: resolved.display().to_string(),
                mode,
            })
        }
    }

    fn check_host(&self, host: &str) -> Result<(), LimitError> {
        if self.hosts.iter().any(|p| Self::host_matches(p, host)) {
            Ok(())
        } else {
            Err(LimitError::HostNotAllowed {
                host: host.to_string(),
            })
        }
    }

    fn check_judge_call(&self) -> Result<u32, LimitError> {
        let next = self.judge_calls.fetch_add(1, Ordering::SeqCst) + 1;
        if next > self.max_judge_calls {
            Err(LimitError::MaxJudgeCallsExceeded {
                used: next,
                max: self.max_judge_calls,
            })
        } else {
            Ok(next)
        }
    }

    fn check_output_bytes(&self, len: u64) -> Result<(), LimitError> {
        if len > self.max_output_bytes {
            Err(LimitError::MaxOutputBytesExceeded {
                actual: len,
                max: self.max_output_bytes,
            })
        } else {
            Ok(())
        }
    }

    fn limit_runtime_hosts(&self) -> bool {
        self.limit_runtime_hosts
    }

    fn memory_limit_bytes(&self) -> Option<usize> {
        self.memory_bytes
    }

    fn max_output_bytes(&self) -> u64 {
        self.max_output_bytes
    }
}

/// Child ceilings capped by `parent`. Folder lists stay in the child root; the parent
/// sandbox enforcer intersects those paths because the two lists use different bases.
pub fn narrow_limits(parent: &LimitsSpec, child: &LimitsSpec) -> LimitsSpec {
    LimitsSpec {
        timeout: parent.timeout.min(child.timeout),
        memory: match (parent.memory, child.memory) {
            (Some(left), Some(right)) => Some(ByteSizeSpec(left.as_u64().min(right.as_u64()))),
            (Some(only), None) | (None, Some(only)) => Some(only),
            (None, None) => None,
        },
        folders: child.folders.clone(),
        hosts: narrow_host_list(&parent.hosts, &child.hosts),
        limit_runtime_hosts: parent.limit_runtime_hosts || child.limit_runtime_hosts,
        max_output_bytes: parent.max_output_bytes.min(child.max_output_bytes),
        max_judge_calls: parent.max_judge_calls.min(child.max_judge_calls),
        max_agent_steps: parent.max_agent_steps.min(child.max_agent_steps),
        max_agent_tokens: parent.max_agent_tokens.min(child.max_agent_tokens),
        max_context_tokens: parent.max_context_tokens.min(child.max_context_tokens),
        max_output_tokens: parent.max_output_tokens.min(child.max_output_tokens),
    }
}

pub(crate) fn narrow_path_list(ceiling: &[String], grant: &[String]) -> Vec<String> {
    if ceiling.is_empty() || grant.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for path in grant {
        if ceiling.iter().any(|cap| path_covers(cap, path)) {
            push_unique(&mut out, path.clone());
        } else {
            for cap in ceiling {
                if path_covers(path, cap) {
                    push_unique(&mut out, cap.clone());
                }
            }
        }
    }
    out
}

pub(crate) fn narrow_host_list(ceiling: &[String], grant: &[String]) -> Vec<String> {
    if ceiling.is_empty() || grant.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for host in grant {
        if ceiling.iter().any(|cap| host_covers(cap, host)) {
            push_unique(&mut out, host.clone());
        } else {
            for cap in ceiling {
                if host_covers(host, cap) {
                    push_unique(&mut out, cap.clone());
                }
            }
        }
    }
    out
}

fn push_unique(out: &mut Vec<String>, value: String) {
    if !out.iter().any(|existing| existing == &value) {
        out.push(value);
    }
}

fn strip_dot(path: &str) -> &str {
    path.trim().trim_start_matches("./")
}

fn path_covers(outer: &str, inner: &str) -> bool {
    if outer == inner {
        return true;
    }
    if is_pattern(outer) || is_pattern(inner) {
        return false;
    }
    let outer = strip_dot(outer);
    let inner = strip_dot(inner);
    let outer_abs = Path::new(outer).is_absolute();
    let inner_abs = Path::new(inner).is_absolute();
    if outer_abs != inner_abs {
        return false;
    }
    if outer.is_empty() || outer == "." {
        return !inner_abs;
    }
    outer == inner || inner.starts_with(&format!("{outer}/"))
}

fn is_pattern(value: &str) -> bool {
    value.contains('*') || value.contains('?') || value.contains('[') || value.starts_with("@input")
}

fn host_covers(outer: &str, inner: &str) -> bool {
    if outer == "*" || outer.eq_ignore_ascii_case(inner) {
        return true;
    }
    if let Some(suffix) = outer.strip_prefix("*.") {
        if let Some(inner_suffix) = inner.strip_prefix("*.") {
            let suffix = suffix.to_ascii_lowercase();
            let inner_suffix = inner_suffix.to_ascii_lowercase();
            return inner_suffix == suffix || inner_suffix.ends_with(&format!(".{suffix}"));
        }
        return HostEnforcer::host_matches(outer, inner);
    }
    false
}

/// Enforces `inner` and never lets a check pass `parent`.
pub struct BoundedEnforcer {
    inner: HostEnforcer,
    parent: Arc<dyn LimitEnforcer>,
}

impl BoundedEnforcer {
    pub fn new(inner: HostEnforcer, parent: Arc<dyn LimitEnforcer>) -> Self {
        Self { inner, parent }
    }
}

impl LimitEnforcer for BoundedEnforcer {
    fn start(&self, parent_cancel: CancellationToken) -> EnforcerHandle {
        self.inner.start(parent_cancel)
    }

    fn check_path(&self, resolved: &Path, mode: AccessMode) -> Result<(), LimitError> {
        self.parent.check_path(resolved, mode)?;
        self.inner.check_path(resolved, mode)
    }

    fn check_host(&self, host: &str) -> Result<(), LimitError> {
        self.parent.check_host(host)?;
        self.inner.check_host(host)
    }

    fn check_judge_call(&self) -> Result<u32, LimitError> {
        self.parent.check_judge_call()?;
        self.inner.check_judge_call()
    }

    fn check_output_bytes(&self, len: u64) -> Result<(), LimitError> {
        self.parent.check_output_bytes(len)?;
        self.inner.check_output_bytes(len)
    }

    fn limit_runtime_hosts(&self) -> bool {
        self.parent.limit_runtime_hosts() || self.inner.limit_runtime_hosts()
    }

    fn memory_limit_bytes(&self) -> Option<usize> {
        self.inner.memory_limit_bytes()
    }

    fn max_output_bytes(&self) -> u64 {
        self.inner.max_output_bytes()
    }
}

#[cfg(test)]
mod narrow_tests {
    use std::time::Duration;

    use lazyhand_format::{ByteSizeSpec, DurationSpec, FolderLimitsSpec, LimitsSpec};

    use super::narrow_limits;

    #[test]
    fn narrow_limits_caps_hosts_budgets_and_keeps_child_folders() {
        let parent = LimitsSpec {
            timeout: DurationSpec(Duration::from_secs(30)),
            memory: Some(ByteSizeSpec(1024)),
            folders: FolderLimitsSpec {
                read: vec!["./".into()],
                write: vec!["./work".into()],
            },
            hosts: vec!["api.example.com".into()],
            limit_runtime_hosts: true,
            max_output_bytes: 100,
            max_judge_calls: 2,
            max_agent_steps: 4,
            max_agent_tokens: 100,
            max_context_tokens: 200,
            max_output_tokens: 80,
        };
        let child = LimitsSpec {
            timeout: DurationSpec(Duration::from_secs(120)),
            memory: None,
            folders: FolderLimitsSpec {
                read: vec!["./secret".into()],
                write: vec!["./".into(), "/tmp".into()],
            },
            hosts: vec![
                "api.example.com".into(),
                "evil.com".into(),
                "*.example.com".into(),
            ],
            limit_runtime_hosts: false,
            max_output_bytes: 500,
            max_judge_calls: 9,
            max_agent_steps: 40,
            max_agent_tokens: 9_000,
            max_context_tokens: 9_000,
            max_output_tokens: 400,
        };
        let narrowed = narrow_limits(&parent, &child);
        assert_eq!(narrowed.timeout.0, Duration::from_secs(30));
        assert_eq!(narrowed.memory.unwrap().as_u64(), 1024);
        assert_eq!(narrowed.max_output_bytes, 100);
        assert_eq!(narrowed.max_judge_calls, 2);
        assert_eq!(narrowed.max_agent_steps, 4);
        assert_eq!(narrowed.max_agent_tokens, 100);
        assert_eq!(narrowed.max_context_tokens, 200);
        assert_eq!(narrowed.max_output_tokens, 80);
        assert!(narrowed.limit_runtime_hosts);
        assert_eq!(narrowed.hosts, vec!["api.example.com".to_string()]);
        assert_eq!(narrowed.folders.write, child.folders.write);
    }
}
