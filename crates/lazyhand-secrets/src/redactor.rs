use std::fmt;
use std::sync::{Arc, RwLock};

use zeroize::Zeroizing;

use crate::secret::Secret;

#[derive(Debug, Clone)]
struct RedactEntry {
    needle: Zeroizing<String>,
    replacement: &'static str,
}

/// Scrubs registered secret (`[redacted]`) and sensitive (`[sensitive]`) strings.
#[derive(Clone, Default)]
pub struct Redactor {
    entries: Arc<RwLock<Vec<RedactEntry>>>,
}

impl fmt::Debug for Redactor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self.entries.read().map(|g| g.len()).unwrap_or(0);
        f.debug_struct("Redactor")
            .field("registered_values", &count)
            .finish()
    }
}

impl Redactor {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_secret(&self, secret: &Secret) {
        self.register_raw(secret.expose(), "[redacted]");
    }

    pub fn register_sensitive(&self, value: &str) {
        self.register_raw(value, "[sensitive]");
    }

    fn register_raw(&self, needle: &str, replacement: &'static str) {
        if needle.is_empty() {
            return;
        }
        let mut guard = self.entries.write().expect("redactor lock poisoned");
        if guard.iter().any(|e| e.needle.as_str() == needle) {
            return;
        }
        guard.push(RedactEntry {
            needle: Zeroizing::new(needle.to_string()),
            replacement,
        });
        // Longest-first avoids partial redaction when one value is a substring of another.
        guard.sort_by_key(|a| std::cmp::Reverse(a.needle.len()));
    }

    pub fn redact(&self, input: &str) -> String {
        let guard = self.entries.read().expect("redactor lock poisoned");
        if guard.is_empty() || input.is_empty() {
            return input.to_string();
        }
        let mut out = input.to_string();
        for entry in guard.iter() {
            if out.contains(entry.needle.as_str()) {
                out = out.replace(entry.needle.as_str(), entry.replacement);
            }
        }
        out
    }
}
