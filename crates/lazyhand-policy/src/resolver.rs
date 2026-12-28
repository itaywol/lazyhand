use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum ResolverError {
    #[error("unknown input reference `@input.{0}`")]
    UnknownInput(String),

    #[error("path `{path}` cannot be resolved: {reason}")]
    UnresolvablePath { path: String, reason: String },

    #[error("program `{program}` cannot be resolved on PATH: {reason}")]
    UnresolvableProgram { program: String, reason: String },
}

const WORKFLOW_URL_PREFIX: &str = "workflow://";

#[derive(Debug, Clone)]
pub struct PathResolver {
    base_dir: PathBuf,
    workflow_dir: PathBuf,
    inputs: HashMap<String, String>,
    allow_unresolved_programs: bool,
}

impl PathResolver {
    pub fn new(base_dir: impl AsRef<Path>, inputs: HashMap<String, String>) -> Self {
        let base = canonicalize_dir(base_dir.as_ref());
        Self {
            workflow_dir: base.clone(),
            base_dir: base,
            inputs,
            allow_unresolved_programs: false,
        }
    }

    pub fn with_workflow_dir(mut self, workflow_dir: impl AsRef<Path>) -> Self {
        self.workflow_dir = canonicalize_dir(workflow_dir.as_ref());
        self
    }

    pub fn with_unresolved_programs(mut self, allow: bool) -> Self {
        self.allow_unresolved_programs = allow;
        self
    }

    pub fn base_dir(&self) -> &Path {
        &self.base_dir
    }

    pub fn anchored_path<'a>(&'a self, expanded: &'a str) -> (&'a Path, &'a str) {
        if let Some(rest) = strip_workflow_prefix(expanded) {
            (&self.workflow_dir, rest)
        } else {
            (&self.base_dir, expanded)
        }
    }

    pub fn expand_input_ref(&self, raw: &str) -> Result<String, ResolverError> {
        if let Some(rest) = raw.strip_prefix("@input.") {
            let (name, suffix) = match rest.find(['/', '\\']) {
                Some(idx) => (&rest[..idx], &rest[idx..]),
                None => (rest, ""),
            };
            let val = self
                .inputs
                .get(name)
                .ok_or_else(|| ResolverError::UnknownInput(name.to_string()))?;
            Ok(format!("{val}{suffix}"))
        } else {
            Ok(raw.to_string())
        }
    }

    /// Resolve a path to a canonical, symlink-resolved, `..`-free path.
    /// For non-existent targets, canonicalizes the nearest existing ancestor and reattaches the tail.
    pub fn resolve_path(&self, raw: &str) -> Result<PathBuf, ResolverError> {
        let expanded = self.expand_input_ref(raw)?;
        let (anchor, relative) = self.anchored_path(&expanded);
        let candidate = Path::new(relative);
        let joined = if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            anchor.join(candidate)
        };
        canonicalize_joined(&joined, raw)
    }

    /// Canonicalize `path`, following symlinks. Missing tails reattach to the nearest existing ancestor.
    pub fn canonicalize_path(&self, path: &Path) -> Result<PathBuf, ResolverError> {
        let joined = if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.base_dir.join(path)
        };
        canonicalize_joined(&joined, &path.to_string_lossy())
    }

    pub fn resolve_program(&self, raw: &str) -> Result<PathBuf, ResolverError> {
        if raw.is_empty() {
            return Err(ResolverError::UnresolvableProgram {
                program: raw.to_string(),
                reason: "empty program name".into(),
            });
        }
        if raw.contains('/') || raw.contains('\\') {
            let p = self.resolve_path(raw)?;
            if p.exists() || self.allow_unresolved_programs {
                return Ok(p);
            }
            return Err(ResolverError::UnresolvableProgram {
                program: raw.to_string(),
                reason: format!("executable `{}` does not exist", p.display()),
            });
        }

        match which::which(raw) {
            Ok(found) => Ok(dunce::canonicalize(&found).unwrap_or(found)),
            Err(e) => {
                if self.allow_unresolved_programs {
                    Ok(PathBuf::from(raw))
                } else {
                    Err(ResolverError::UnresolvableProgram {
                        program: raw.to_string(),
                        reason: e.to_string(),
                    })
                }
            }
        }
    }
}

const MAX_SYMLINK_HOPS: usize = 32;

fn canonicalize_joined(joined: &Path, raw: &str) -> Result<PathBuf, ResolverError> {
    canonicalize_joined_depth(joined, raw, 0)
}

fn canonicalize_joined_depth(
    joined: &Path,
    raw: &str,
    hops: usize,
) -> Result<PathBuf, ResolverError> {
    if hops > MAX_SYMLINK_HOPS {
        return Err(ResolverError::UnresolvablePath {
            path: raw.to_string(),
            reason: "too many symlink levels".into(),
        });
    }
    if let Ok(canon) = dunce::canonicalize(joined) {
        return Ok(canon);
    }

    let lex = lexical_normalize(joined);
    if let Ok(canon) = dunce::canonicalize(&lex) {
        return Ok(canon);
    }

    let mut cur = lex.as_path();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    while !cur.exists() {
        if std::fs::symlink_metadata(cur).is_ok_and(|meta| meta.file_type().is_symlink()) {
            let link_target =
                std::fs::read_link(cur).map_err(|e| ResolverError::UnresolvablePath {
                    path: raw.to_string(),
                    reason: e.to_string(),
                })?;
            let mut next = if link_target.is_absolute() {
                link_target
            } else {
                cur.parent().unwrap_or(Path::new(".")).join(link_target)
            };
            for seg in tail.into_iter().rev() {
                next.push(seg);
            }
            return canonicalize_joined_depth(&next, raw, hops + 1);
        }
        let Some(name) = cur.file_name() else {
            return Err(ResolverError::UnresolvablePath {
                path: raw.to_string(),
                reason: "no existing ancestor directory".into(),
            });
        };
        tail.push(name.to_os_string());
        let Some(parent) = cur.parent() else {
            return Err(ResolverError::UnresolvablePath {
                path: raw.to_string(),
                reason: "no existing parent directory".into(),
            });
        };
        cur = parent;
        if cur.as_os_str().is_empty() {
            cur = Path::new(".");
            break;
        }
    }

    let mut resolved = dunce::canonicalize(cur).map_err(|e| ResolverError::UnresolvablePath {
        path: raw.to_string(),
        reason: e.to_string(),
    })?;
    for seg in tail.into_iter().rev() {
        resolved.push(seg);
    }
    Ok(resolved)
}

fn canonicalize_dir(path: &Path) -> PathBuf {
    dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

pub fn strip_workflow_prefix(raw: &str) -> Option<&str> {
    raw.strip_prefix(WORKFLOW_URL_PREFIX)
        .map(|rest| rest.trim_start_matches(['/', '\\']))
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

pub(crate) fn canonical_root(path: &Path) -> PathBuf {
    canonicalize_dir(path)
}

#[cfg(test)]
mod resolver_tests {
    use super::*;

    #[test]
    fn canonicalize_path_follows_symlinks_and_dotdot() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("project");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), "nope").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.join("secret.txt"), project.join("link.txt")).unwrap();

        let resolver = PathResolver::new(&project, HashMap::new());
        let dotted = resolver
            .canonicalize_path(&project.join("nested").join("..").join("file.txt"))
            .unwrap();
        assert_eq!(
            dotted,
            dunce::canonicalize(&project).unwrap().join("file.txt")
        );

        #[cfg(unix)]
        {
            let linked = resolver
                .canonicalize_path(&project.join("link.txt"))
                .unwrap();
            assert_eq!(
                linked,
                dunce::canonicalize(outside.join("secret.txt")).unwrap()
            );
            assert!(!linked.starts_with(dunce::canonicalize(&project).unwrap()));

            std::os::unix::fs::symlink(outside.join("new.txt"), project.join("broken.txt"))
                .unwrap();
            let broken = resolver.resolve_path("./broken.txt").unwrap();
            assert_eq!(
                broken,
                dunce::canonicalize(&outside).unwrap().join("new.txt")
            );
            assert!(!broken.starts_with(dunce::canonicalize(&project).unwrap()));
        }
    }
}
