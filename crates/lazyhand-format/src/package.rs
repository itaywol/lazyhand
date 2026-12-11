use std::collections::HashSet;

use camino::{Utf8Path, Utf8PathBuf};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{Diagnostic, FormatError, SourceLocation};
use crate::manifest::{ActionKind, Manifest};
use crate::merge::hex_encode;
use crate::prompt::PromptTemplate;
use crate::yaml::parse_yaml;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LuaSource {
    pub path: Utf8PathBuf,
    pub text: String,
    pub hash: String,
}

impl LuaSource {
    pub fn load(path: &Utf8Path) -> Result<Self, FormatError> {
        let text = std::fs::read_to_string(path).map_err(|source| FormatError::Io {
            location: SourceLocation::file(path.to_path_buf()),
            source,
        })?;
        let mut hasher = Sha256::new();
        hasher.update(text.as_bytes());
        let hash = hex_encode(&hasher.finalize()[..16]);
        Ok(Self {
            path: path.to_path_buf(),
            text,
            hash,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HarnessPackage {
    pub root: Utf8PathBuf,
    pub manifest: Manifest,
    pub lua_source: LuaSource,
    pub prompts: IndexMap<String, PromptTemplate>,
    pub test_files: Vec<Utf8PathBuf>,
}

impl HarnessPackage {
    pub fn load(root: &Utf8Path) -> Result<Self, FormatError> {
        let manifest_path = root.join("manifest.yaml");
        let manifest_text =
            std::fs::read_to_string(&manifest_path).map_err(|source| FormatError::Io {
                location: SourceLocation::file(manifest_path.clone()),
                source,
            })?;
        let manifest: Manifest = parse_yaml(&manifest_path, &manifest_text, 0)?;

        let lua_path = root.join("harness.lua");
        let lua_source = LuaSource::load(&lua_path)?;

        let mut prompts = IndexMap::new();
        let prompts_dir = root.join("prompts");
        if prompts_dir.exists() {
            let mut entries: Vec<Utf8PathBuf> = std::fs::read_dir(&prompts_dir)
                .map_err(|source| FormatError::Io {
                    location: SourceLocation::file(prompts_dir.clone()),
                    source,
                })?
                .filter_map(|e| e.ok())
                .filter_map(|e| Utf8PathBuf::from_path_buf(e.path()).ok())
                .filter(|p| p.extension() == Some("md"))
                .collect();
            entries.sort();

            for path in entries {
                let text = std::fs::read_to_string(&path).map_err(|source| FormatError::Io {
                    location: SourceLocation::file(path.clone()),
                    source,
                })?;
                let tpl = PromptTemplate::parse(&path, &text)?;
                if prompts.contains_key(&tpl.meta.name) {
                    return Err(FormatError::Validation {
                        location: SourceLocation::file(path),
                        message: format!("duplicate prompt name `{}`", tpl.meta.name),
                    });
                }
                prompts.insert(tpl.meta.name.clone(), tpl);
            }
        }

        let mut test_files = Vec::new();
        let tests_dir = root.join("tests");
        if tests_dir.exists() {
            let mut entries: Vec<Utf8PathBuf> = std::fs::read_dir(&tests_dir)
                .map_err(|source| FormatError::Io {
                    location: SourceLocation::file(tests_dir.clone()),
                    source,
                })?
                .filter_map(|e| e.ok())
                .filter_map(|e| Utf8PathBuf::from_path_buf(e.path()).ok())
                .filter(|p| p.as_str().ends_with(".test.lua"))
                .collect();
            entries.sort();
            test_files = entries;
        }

        Ok(Self {
            root: root.to_path_buf(),
            manifest,
            lua_source,
            prompts,
            test_files,
        })
    }

    /// Perform static cross-file validation (no execution).
    pub fn check(&self) -> Vec<Diagnostic> {
        let mut diags = Vec::new();
        let manifest_path = self.root.join("manifest.yaml");

        // 1. Validate manifest internal consistency
        if let Some(default_provider) = &self.manifest.providers.default {
            if !self.manifest.providers.allow.is_empty()
                && !self.manifest.providers.allow.contains(default_provider)
            {
                diags.push(Diagnostic::error(
                    SourceLocation::file(manifest_path.clone()),
                    "manifest.default_provider_not_allowed",
                    format!(
                        "providers.default `{default_provider}` is not in providers.allow {:?}",
                        self.manifest.providers.allow
                    ),
                ));
            }
        }

        if let Some(def_ch) = &self.manifest.approvals.default_channel {
            if !self.manifest.approvals.channels.contains_key(def_ch) {
                diags.push(Diagnostic::error(
                    SourceLocation::file(manifest_path.clone()),
                    "manifest.unknown_default_channel",
                    format!(
                        "approvals.default_channel `{def_ch}` is not declared in approvals.channels"
                    ),
                ));
            }
        }

        for (idx, rule) in self.manifest.approvals.rules.iter().enumerate() {
            if let Some(ch) = &rule.channel {
                if !self.manifest.approvals.channels.contains_key(ch) {
                    diags.push(Diagnostic::error(
                        SourceLocation::file(manifest_path.clone()),
                        "manifest.unknown_rule_channel",
                        format!(
                            "approvals.rules[{idx}] references unknown channel `{ch}`"
                        ),
                    ));
                }
            }
        }

        // 2. Validate prompts
        for prompt in self.prompts.values() {
            diags.extend(prompt.validate());
        }

        // 3. Static checks across harness.lua and required local modules
        let mut visited_files = HashSet::new();
        self.check_lua_file_recursive(&self.lua_source.path, &self.lua_source.text, &mut visited_files, &mut diags);

        diags
    }

    /// Discover all local `.lua` module paths reachable via `require` from `harness.lua`.
    pub fn required_lua_files(&self) -> Vec<Utf8PathBuf> {
        let mut visited = HashSet::new();
        let mut out = Vec::new();
        let mut dummy_diags = Vec::new();
        self.collect_lua_files_recursive(
            &self.lua_source.path,
            &self.lua_source.text,
            &mut visited,
            &mut out,
            &mut dummy_diags,
        );
        out
    }

    fn collect_lua_files_recursive(
        &self,
        file_path: &Utf8Path,
        src: &str,
        visited: &mut HashSet<Utf8PathBuf>,
        out: &mut Vec<Utf8PathBuf>,
        diags: &mut Vec<Diagnostic>,
    ) {
        if !visited.insert(file_path.to_path_buf()) {
            return;
        }
        out.push(file_path.to_path_buf());
        for (req_name, line) in scan_require_calls(src) {
            if is_builtin_module(&req_name) {
                continue;
            }
            if let Some(resolved) = self.resolve_local_module(&req_name, file_path, line, diags) {
                if let Ok(text) = std::fs::read_to_string(&resolved) {
                    self.collect_lua_files_recursive(&resolved, &text, visited, out, diags);
                }
            }
        }
    }

    fn check_lua_file_recursive(
        &self,
        file_path: &Utf8Path,
        src: &str,
        visited: &mut HashSet<Utf8PathBuf>,
        diags: &mut Vec<Diagnostic>,
    ) {
        if !visited.insert(file_path.to_path_buf()) {
            return;
        }

        // Check require(...) calls
        for (req_name, line) in scan_require_calls(src) {
            if is_builtin_module(&req_name) {
                continue;
            }
            if let Some(resolved) = self.resolve_local_module(&req_name, file_path, line, diags) {
                match std::fs::read_to_string(&resolved) {
                    Ok(text) => {
                        self.check_lua_file_recursive(&resolved, &text, visited, diags);
                    }
                    Err(e) => {
                        diags.push(Diagnostic::error(
                            SourceLocation::with_pos(file_path.to_path_buf(), line, 1),
                            "lua.require_read_error",
                            format!("failed to read required module `{req_name}` ({resolved}): {e}"),
                        ));
                    }
                }
            }
        }

        // Check judge{ prompt = "..." } calls
        for call in scan_judge_calls(src) {
            match self.prompts.get(&call.prompt) {
                None => {
                    diags.push(Diagnostic::error(
                        SourceLocation::with_pos(file_path.to_path_buf(), call.line, 1),
                        "judge.unknown_prompt",
                        format!(
                            "judge() references unknown prompt `{}` (available: {:?})",
                            call.prompt,
                            self.prompts.keys().collect::<Vec<_>>()
                        ),
                    ));
                }
                Some(prompt) => {
                    if let Some(keys) = &call.input_keys {
                        for k in keys {
                            if !prompt.meta.inputs.contains_key(k) {
                                diags.push(Diagnostic::error(
                                    SourceLocation::with_pos(
                                        file_path.to_path_buf(),
                                        call.line,
                                        1,
                                    ),
                                    "judge.unknown_input",
                                    format!(
                                        "judge() for prompt `{}` passes undeclared input `{k}`",
                                        call.prompt
                                    ),
                                ));
                            }
                        }
                        for (decl_name, spec) in &prompt.meta.inputs {
                            if spec.default.is_none() && !keys.contains(decl_name) {
                                diags.push(Diagnostic::error(
                                    SourceLocation::with_pos(
                                        file_path.to_path_buf(),
                                        call.line,
                                        1,
                                    ),
                                    "judge.missing_input",
                                    format!(
                                        "judge() for prompt `{}` is missing required input `{decl_name}`",
                                        call.prompt
                                    ),
                                ));
                            }
                        }
                    }
                }
            }
        }

        // Best-effort lint for shell.run{ program = "..." } against grants/approval rules
        for (prog, line) in scan_shell_programs(src) {
            if !self.is_program_covered(&prog) {
                diags.push(Diagnostic::warning(
                    SourceLocation::with_pos(file_path.to_path_buf(), line, 1),
                    "policy.uncovered_program",
                    format!(
                        "shell.run invokes `{prog}` which is not covered by any shell.run grant or approval rule"
                    ),
                ));
            }
        }
    }

    fn resolve_local_module(
        &self,
        module_name: &str,
        caller_file: &Utf8Path,
        line: usize,
        diags: &mut Vec<Diagnostic>,
    ) -> Option<Utf8PathBuf> {
        if module_name.contains('/')
            || module_name.contains('\\')
            || module_name.contains("..")
            || module_name.is_empty()
        {
            diags.push(Diagnostic::error(
                SourceLocation::with_pos(caller_file.to_path_buf(), line, 1),
                "lua.invalid_require",
                format!(
                    "require(`{module_name}`) is forbidden: module names must not contain path separators or `..`"
                ),
            ));
            return None;
        }

        let rel = module_name.replace('.', "/");
        let candidates = [
            self.root.join(format!("{rel}.lua")),
            self.root.join(format!("{rel}/init.lua")),
            self.root.join(format!("lib/{rel}.lua")),
            self.root.join(format!("lib/{rel}/init.lua")),
        ];

        let canon_root = std::fs::canonicalize(&self.root).ok();
        for cand in &candidates {
            if cand.exists() {
                if let (Some(cr), Ok(cc)) = (&canon_root, std::fs::canonicalize(cand)) {
                    if !cc.starts_with(cr) {
                        diags.push(Diagnostic::error(
                            SourceLocation::with_pos(caller_file.to_path_buf(), line, 1),
                            "lua.require_outside_harness",
                            format!(
                                "require(`{module_name}`) resolves outside the harness folder"
                            ),
                        ));
                        return None;
                    }
                }
                return Some(cand.clone());
            }
        }

        diags.push(Diagnostic::error(
            SourceLocation::with_pos(caller_file.to_path_buf(), line, 1),
            "lua.module_not_found",
            format!("required module `{module_name}` not found inside harness folder"),
        ));
        None
    }

    fn is_program_covered(&self, prog: &str) -> bool {
        let in_grants = self.manifest.grants.iter().any(|g| {
            g.action == ActionKind::ShellRun
                && match &g.when.program {
                    None => true,
                    Some(list) => list.iter().any(|p| p == prog || p == "*"),
                }
        });
        if in_grants {
            return true;
        }
        self.manifest.approvals.rules.iter().any(|r| {
            r.action == ActionKind::ShellRun
                && match &r.when.program {
                    None => true,
                    Some(list) => list.iter().any(|p| p == prog || p == "*"),
                }
        })
    }
}

pub fn is_builtin_module(name: &str) -> bool {
    matches!(
        name,
        "lazyhand.test" | "string" | "table" | "math" | "utf8" | "coroutine"
    )
}

/// Strip single-line `-- ...` comments (not inside strings) for lightweight static scanning.
fn strip_lua_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut chars = src.chars().peekable();
    let mut in_quote: Option<char> = None;

    while let Some(ch) = chars.next() {
        if let Some(q) = in_quote {
            out.push(ch);
            if ch == '\\' {
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            } else if ch == q {
                in_quote = None;
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            in_quote = Some(ch);
            out.push(ch);
            continue;
        }
        if ch == '-' && chars.peek() == Some(&'-') {
            // Skip to newline, preserving newline so line numbers stay exact!
            for c in chars.by_ref() {
                if c == '\n' {
                    out.push('\n');
                    break;
                }
            }
            continue;
        }
        out.push(ch);
    }
    out
}

fn line_at_offset(src: &str, offset: usize) -> usize {
    src[..offset].bytes().filter(|&b| b == b'\n').count() + 1
}

/// Scan `require("foo")` or `require 'foo'` literal calls.
pub fn scan_require_calls(src: &str) -> Vec<(String, usize)> {
    let clean = strip_lua_comments(src);
    let mut results = Vec::new();
    let mut idx = 0;
    while let Some(pos) = clean[idx..].find("require") {
        let abs = idx + pos;
        let prev_ok = abs == 0
            || !clean[..abs]
                .chars()
                .next_back()
                .map(|c| c.is_alphanumeric() || c == '_' || c == '.')
                .unwrap_or(false);
        let after = &clean[abs + "require".len()..];
        let next_ok = after
            .chars()
            .next()
            .map(|c| c.is_whitespace() || c == '(' || c == '"' || c == '\'')
            .unwrap_or(false);
        if prev_ok && next_ok {
            let trimmed = after.trim_start();
            let inner = trimmed.strip_prefix('(').unwrap_or(trimmed).trim_start();
            if let Some(lit) = parse_lua_string_literal(inner) {
                results.push((lit, line_at_offset(&clean, abs)));
            }
        }
        idx = abs + "require".len();
    }
    results
}

#[derive(Debug, Clone)]
pub struct ScannedJudgeCall {
    pub prompt: String,
    pub input_keys: Option<Vec<String>>,
    pub line: usize,
}

/// Scan `judge { prompt = "...", inputs = { k = ... } }` or `judge({ ... })`.
pub fn scan_judge_calls(src: &str) -> Vec<ScannedJudgeCall> {
    let clean = strip_lua_comments(src);
    let mut results = Vec::new();
    let mut idx = 0;
    while let Some(pos) = clean[idx..].find("judge") {
        let abs = idx + pos;
        let prev_ok = abs == 0
            || !clean[..abs]
                .chars()
                .next_back()
                .map(|c| c.is_alphanumeric() || c == '_' || c == '.')
                .unwrap_or(false);
        let after = &clean[abs + "judge".len()..];
        let trimmed = after.trim_start();
        let table_start = if let Some(rest) = trimmed.strip_prefix('(') {
            let r2 = rest.trim_start();
            r2.starts_with('{').then_some(r2)
        } else if trimmed.starts_with('{') {
            Some(trimmed)
        } else {
            None
        };

        if prev_ok {
            if let Some(tbl_slice) = table_start {
                if let Some(body) = extract_balanced_braces(tbl_slice) {
                    if let Some(prompt) = extract_string_field(body, "prompt") {
                        let input_keys = extract_table_field(body, "inputs")
                            .map(extract_top_level_table_keys);
                        results.push(ScannedJudgeCall {
                            prompt,
                            input_keys,
                            line: line_at_offset(&clean, abs),
                        });
                    }
                }
            }
        }
        idx = abs + "judge".len();
    }
    results
}

/// Scan `shell.run { program = "..." }` or `shell.run({ program = "..." })`.
pub fn scan_shell_programs(src: &str) -> Vec<(String, usize)> {
    let clean = strip_lua_comments(src);
    let mut results = Vec::new();
    let mut idx = 0;
    while let Some(pos) = clean[idx..].find("shell.run") {
        let abs = idx + pos;
        let after = &clean[abs + "shell.run".len()..];
        let trimmed = after.trim_start();
        let table_start = if let Some(rest) = trimmed.strip_prefix('(') {
            let r2 = rest.trim_start();
            r2.starts_with('{').then_some(r2)
        } else if trimmed.starts_with('{') {
            Some(trimmed)
        } else {
            None
        };
        if let Some(tbl_slice) = table_start {
            if let Some(body) = extract_balanced_braces(tbl_slice) {
                if let Some(prog) = extract_string_field(body, "program") {
                    results.push((prog, line_at_offset(&clean, abs)));
                }
            }
        }
        idx = abs + "shell.run".len();
    }
    results
}

fn parse_lua_string_literal(s: &str) -> Option<String> {
    let quote = s.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let mut out = String::new();
    let mut chars = s[1..].chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(escaped) = chars.next() {
                out.push(escaped);
            }
        } else if c == quote {
            return Some(out);
        } else {
            out.push(c);
        }
    }
    None
}

fn extract_balanced_braces(s: &str) -> Option<&str> {
    if !s.starts_with('{') {
        return None;
    }
    let mut depth = 0usize;
    let mut in_quote: Option<char> = None;
    let mut escaped = false;
    for (i, ch) in s.char_indices() {
        if let Some(q) = in_quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                in_quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => in_quote = Some(ch),
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&s[1..i]);
                }
            }
            _ => {}
        }
    }
    None
}

fn extract_string_field(table_body: &str, field: &str) -> Option<String> {
    let mut depth = 0usize;
    let bytes = table_body.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => depth += 1,
            b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth == 0 && table_body[i..].starts_with(field) {
            let prev_ok = i == 0
                || !table_body[..i]
                    .chars()
                    .next_back()
                    .map(|c| c.is_alphanumeric() || c == '_')
                    .unwrap_or(false);
            let after = &table_body[i + field.len()..];
            let trimmed = after.trim_start();
            if prev_ok && trimmed.starts_with('=') && !trimmed.starts_with("==") {
                let rhs = trimmed[1..].trim_start();
                if let Some(lit) = parse_lua_string_literal(rhs) {
                    return Some(lit);
                }
            }
        }
        let ch = table_body[i..].chars().next().unwrap();
        i += ch.len_utf8();
    }
    None
}

fn extract_table_field<'a>(table_body: &'a str, field: &str) -> Option<&'a str> {
    let mut depth = 0usize;
    let bytes = table_body.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => depth += 1,
            b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth == 0 && table_body[i..].starts_with(field) {
            let prev_ok = i == 0
                || !table_body[..i]
                    .chars()
                    .next_back()
                    .map(|c| c.is_alphanumeric() || c == '_')
                    .unwrap_or(false);
            let after = &table_body[i + field.len()..];
            let trimmed = after.trim_start();
            if prev_ok && trimmed.starts_with('=') && !trimmed.starts_with("==") {
                let rhs = trimmed[1..].trim_start();
                if rhs.starts_with('{') {
                    return extract_balanced_braces(rhs);
                }
            }
        }
        let ch = table_body[i..].chars().next().unwrap();
        i += ch.len_utf8();
    }
    None
}

fn extract_top_level_table_keys(table_body: &str) -> Vec<String> {
    let mut keys = Vec::new();
    let mut depth = 0usize;
    let mut in_quote: Option<char> = None;
    let mut escaped = false;
    let mut token_start: Option<usize> = None;

    for (i, ch) in table_body.char_indices() {
        if let Some(q) = in_quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                in_quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => {
                token_start = None;
                in_quote = Some(ch);
            }
            '{' | '(' | '[' => {
                token_start = None;
                depth += 1;
            }
            '}' | ')' | ']' => {
                token_start = None;
                depth = depth.saturating_sub(1);
            }
            '=' if depth == 0 => {
                if let Some(start) = token_start.take() {
                    let cand = table_body[start..i].trim();
                    if !cand.is_empty()
                        && cand
                            .chars()
                            .all(|c| c.is_alphanumeric() || c == '_')
                    {
                        keys.push(cand.to_string());
                    }
                }
            }
            ',' | ';' if depth == 0 => {
                token_start = None;
            }
            c if depth == 0 && (c.is_alphanumeric() || c == '_') => {
                if token_start.is_none() {
                    token_start = Some(i);
                }
            }
            c if depth == 0 && c.is_whitespace() => {}
            _ => {
                token_start = None;
            }
        }
    }
    keys
}
