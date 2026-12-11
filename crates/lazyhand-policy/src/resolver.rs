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

#[derive(Debug, Clone)]
pub struct PathResolver {
    base_dir: PathBuf,
    inputs: HashMap<String, String>,
    allow_unresolved_programs: bool,
}

impl PathResolver {
    pub fn new(base_dir: impl AsRef<Path>, inputs: HashMap<String, String>) -> Self {
        let base = dunce::canonicalize(base_dir.as_ref())
            .unwrap_or_else(|_| base_dir.as_ref().to_path_buf());
        Self {
            base_dir: base,
            inputs,
            allow_unresolved_programs: false,
        }
    }

    pub fn with_unresolved_programs(mut self, allow: bool) -> Self {
        self.allow_unresolved_programs = allow;
        self
    }

    pub fn base_dir(&self) -> &Path {
        &self.base_dir
    }

    /// Expand `@input.<name>` placeholders in a path or pattern string.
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
    /// For non-existent targets (e.g. a file to be written), resolves the nearest
    /// existing ancestor and appends the normalized remaining components.
    /// Fails closed if no ancestor can be resolved.
    pub fn resolve_path(&self, raw: &str) -> Result<PathBuf, ResolverError> {
        let expanded = self.expand_input_ref(raw)?;
        let candidate = Path::new(&expanded);
        let joined = if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            self.base_dir.join(candidate)
        };

        // Fast path: path exists on disk
        if let Ok(canon) = dunce::canonicalize(&joined) {
            return Ok(canon);
        }

        // Normalize lexical components first so `a/b/../c` doesn't probe non-existent `b`
        let lex = lexical_normalize(&joined);
        if let Ok(canon) = dunce::canonicalize(&lex) {
            return Ok(canon);
        }

        // Walk up ancestors until an existing path is found, canonicalize it, and reattach tail
        let mut cur = lex.as_path();
        let mut tail: Vec<std::ffi::OsString> = Vec::new();
        while !cur.exists() {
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

        let mut resolved =
            dunce::canonicalize(cur).map_err(|e| ResolverError::UnresolvablePath {
                path: raw.to_string(),
                reason: e.to_string(),
            })?;
        for seg in tail.into_iter().rev() {
            resolved.push(seg);
        }
        Ok(resolved)
    }

    /// Resolve a program name via `which` (or canonicalize explicit path) BEFORE policy matching.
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
