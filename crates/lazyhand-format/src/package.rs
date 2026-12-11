mod scanner;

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

pub use scanner::{ScannedJudgeCall, scan_judge_calls, scan_require_calls, scan_shell_programs};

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

        let prompts = load_prompts(&root.join("prompts"))?;
        let test_files = load_test_files(&root.join("tests"))?;

        Ok(Self {
            root: root.to_path_buf(),
            manifest,
            lua_source,
            prompts,
            test_files,
        })
    }

    /// Perform static cross-file validation without executing the harness.
    pub fn check(&self) -> Vec<Diagnostic> {
        let mut diags = Vec::new();
        self.check_manifest(&mut diags);

        for prompt in self.prompts.values() {
            diags.extend(prompt.validate());
        }

        let mut visited = HashSet::new();
        self.check_lua_file_recursive(
            &self.lua_source.path,
            &self.lua_source.text,
            &mut visited,
            &mut diags,
        );

        diags
    }

    /// Return `harness.lua` and every local `.lua` module statically reachable via `require`.
    pub fn required_lua_files(&self) -> Vec<Utf8PathBuf> {
        let mut visited = HashSet::new();
        let mut out = Vec::new();
        let mut ignored_diags = Vec::new();
        self.collect_lua_files_recursive(
            &self.lua_source.path,
            &self.lua_source.text,
            &mut visited,
            &mut out,
            &mut ignored_diags,
        );
        out
    }

    fn check_manifest(&self, diags: &mut Vec<Diagnostic>) {
        let manifest_path = self.root.join("manifest.yaml");

        if let Some(default_provider) = &self.manifest.providers.default
            && !self.manifest.providers.allow.is_empty()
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

        if let Some(def_ch) = &self.manifest.approvals.default_channel
            && !self.manifest.approvals.channels.contains_key(def_ch)
        {
            diags.push(Diagnostic::error(
                SourceLocation::file(manifest_path.clone()),
                "manifest.unknown_default_channel",
                format!(
                    "approvals.default_channel `{def_ch}` is not declared in approvals.channels"
                ),
            ));
        }

        for (idx, rule) in self.manifest.approvals.rules.iter().enumerate() {
            if let Some(ch) = &rule.channel
                && !self.manifest.approvals.channels.contains_key(ch)
            {
                diags.push(Diagnostic::error(
                    SourceLocation::file(manifest_path.clone()),
                    "manifest.unknown_rule_channel",
                    format!("approvals.rules[{idx}] references unknown channel `{ch}`"),
                ));
            }
        }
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
            if let Some(resolved) = self.resolve_local_module(&req_name, file_path, line, diags)
                && let Ok(text) = std::fs::read_to_string(&resolved)
            {
                self.collect_lua_files_recursive(&resolved, &text, visited, out, diags);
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
                            format!(
                                "failed to read required module `{req_name}` ({resolved}): {e}"
                            ),
                        ));
                    }
                }
            }
        }

        for call in scan_judge_calls(src) {
            self.check_judge_call(file_path, &call, diags);
        }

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

    fn check_judge_call(
        &self,
        file_path: &Utf8Path,
        call: &ScannedJudgeCall,
        diags: &mut Vec<Diagnostic>,
    ) {
        let Some(prompt) = self.prompts.get(&call.prompt) else {
            diags.push(Diagnostic::error(
                SourceLocation::with_pos(file_path.to_path_buf(), call.line, 1),
                "judge.unknown_prompt",
                format!(
                    "judge() references unknown prompt `{}` (available: {:?})",
                    call.prompt,
                    self.prompts.keys().collect::<Vec<_>>()
                ),
            ));
            return;
        };

        let Some(keys) = &call.input_keys else {
            return;
        };

        for k in keys {
            if !prompt.meta.inputs.contains_key(k) {
                diags.push(Diagnostic::error(
                    SourceLocation::with_pos(file_path.to_path_buf(), call.line, 1),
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
                    SourceLocation::with_pos(file_path.to_path_buf(), call.line, 1),
                    "judge.missing_input",
                    format!(
                        "judge() for prompt `{}` is missing required input `{decl_name}`",
                        call.prompt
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
                if let (Some(cr), Ok(cc)) = (&canon_root, std::fs::canonicalize(cand))
                    && !cc.starts_with(cr)
                {
                    diags.push(Diagnostic::error(
                        SourceLocation::with_pos(caller_file.to_path_buf(), line, 1),
                        "lua.require_outside_harness",
                        format!("require(`{module_name}`) resolves outside the harness folder"),
                    ));
                    return None;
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

fn load_prompts(prompts_dir: &Utf8Path) -> Result<IndexMap<String, PromptTemplate>, FormatError> {
    let mut prompts = IndexMap::new();
    if !prompts_dir.exists() {
        return Ok(prompts);
    }

    let mut entries: Vec<Utf8PathBuf> = std::fs::read_dir(prompts_dir)
        .map_err(|source| FormatError::Io {
            location: SourceLocation::file(prompts_dir.to_path_buf()),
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

    Ok(prompts)
}

fn load_test_files(tests_dir: &Utf8Path) -> Result<Vec<Utf8PathBuf>, FormatError> {
    if !tests_dir.exists() {
        return Ok(Vec::new());
    }
    let mut entries: Vec<Utf8PathBuf> = std::fs::read_dir(tests_dir)
        .map_err(|source| FormatError::Io {
            location: SourceLocation::file(tests_dir.to_path_buf()),
            source,
        })?
        .filter_map(|e| e.ok())
        .filter_map(|e| Utf8PathBuf::from_path_buf(e.path()).ok())
        .filter(|p| p.as_str().ends_with(".test.lua"))
        .collect();
    entries.sort();
    Ok(entries)
}

pub fn is_builtin_module(name: &str) -> bool {
    matches!(
        name,
        "lazyhand.test" | "string" | "table" | "math" | "utf8" | "coroutine"
    )
}
