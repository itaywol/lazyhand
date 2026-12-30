mod scanner;

use std::collections::HashSet;

use camino::{Utf8Path, Utf8PathBuf};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::error::{Diagnostic, FormatError, SourceLocation};
use crate::manifest::{ActionKind, Manifest, WhenSpec};
use crate::merge::sha256_hex_prefix;
use crate::overlay::apply_overrides;
use crate::prompt::PromptTemplate;
use crate::yaml::parse_manifest_yaml;

pub use scanner::{
    ScannedAgentCall, ScannedJudgeCall, scan_agent_calls, scan_judge_calls, scan_require_calls,
    scan_shell_programs,
};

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
        let hash = sha256_hex_prefix(text.as_bytes(), 16);
        Ok(Self {
            path: path.to_path_buf(),
            text,
            hash,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkflowPackage {
    pub root: Utf8PathBuf,
    pub manifest: Manifest,
    /// Overlay files applied to [`Self::manifest`], in lexical order.
    pub overlay_paths: Vec<Utf8PathBuf>,
    pub lua_source: LuaSource,
    pub prompts: IndexMap<String, PromptTemplate>,
    pub test_files: Vec<Utf8PathBuf>,
}

impl WorkflowPackage {
    pub fn load(root: &Utf8Path) -> Result<Self, FormatError> {
        let manifest_path = root.join("manifest.yaml");
        let manifest_text =
            std::fs::read_to_string(&manifest_path).map_err(|source| FormatError::Io {
                location: SourceLocation::file(manifest_path.clone()),
                source,
            })?;
        let mut manifest: Manifest = parse_manifest_yaml(&manifest_path, &manifest_text)?;
        let overlay_paths = apply_overrides(&mut manifest, root)?;

        let lua_path = root.join("workflow.lua");
        let lua_source = LuaSource::load(&lua_path)?;
        let prompts = load_prompts(&root.join("prompts"))?;
        let test_files = load_test_files(&root.join("tests"))?;

        Ok(Self {
            root: root.to_path_buf(),
            manifest,
            overlay_paths,
            lua_source,
            prompts,
            test_files,
        })
    }

    /// Perform static cross-file validation without executing the workflow.
    pub fn check(&self) -> Vec<Diagnostic> {
        let mut diags = Vec::new();
        self.check_manifest(&mut diags);

        for prompt in self.prompts.values() {
            diags.extend(prompt.validate());
        }

        let mut visited = HashSet::new();
        let mut files = Vec::new();
        self.walk_lua_files(
            &self.lua_source.path,
            &self.lua_source.text,
            &mut visited,
            &mut files,
            &mut diags,
        );

        for (file_path, src) in files {
            for call in scan_judge_calls(&src) {
                self.check_judge_call(&file_path, &call, &mut diags);
            }
            for call in scan_agent_calls(&src) {
                self.check_agent_call(&file_path, &call, &mut diags);
            }
            for (prog, line) in scan_shell_programs(&src) {
                if !self.is_program_covered(&prog) {
                    diags.push(Diagnostic::warning(
                        SourceLocation::with_pos(file_path.clone(), line, 1),
                        "policy.uncovered_program",
                        format!(
                            "shell.run invokes `{prog}` which is not covered by any shell.run grant or approval rule"
                        ),
                    ));
                }
            }
        }

        diags
    }

    /// Chunk name for `workflow.lua`, relative to the package root when the file lives inside it.
    ///
    /// The runtime loads the workflow under this name, and `flow.line` events report it as `file`.
    pub fn lua_chunk_name(&self) -> String {
        match self.lua_source.path.strip_prefix(&self.root) {
            Ok(rel) => rel.to_string(),
            Err(_) => self.lua_source.path.to_string(),
        }
    }

    /// Workspace-relative workflow path used in run traces, or `.` outside a workspace.
    pub fn trace_path(&self, workspace: Option<&crate::Workspace>) -> String {
        workspace
            .and_then(|ws| {
                let root = crate::normalize_path(self.root.as_std_path());
                let ws_root = crate::normalize_path(ws.root.as_std_path());
                root.strip_prefix(ws_root)
                    .ok()
                    .map(|rel| rel.to_string_lossy().replace('\\', "/"))
            })
            .filter(|rel| !rel.is_empty())
            .unwrap_or_else(|| ".".into())
    }

    /// Return `workflow.lua` and every local `.lua` module statically reachable via `require`.
    pub fn required_lua_files(&self) -> Vec<Utf8PathBuf> {
        let mut visited = HashSet::new();
        let mut files = Vec::new();
        let mut ignored_diags = Vec::new();
        self.walk_lua_files(
            &self.lua_source.path,
            &self.lua_source.text,
            &mut visited,
            &mut files,
            &mut ignored_diags,
        );
        files.into_iter().map(|(p, _)| p).collect()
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
                    "providers.default `{default_provider}` is not in providers.allow {:?}; add `{default_provider}` to providers.allow or change providers.default",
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

    fn walk_lua_files(
        &self,
        file_path: &Utf8Path,
        src: &str,
        visited: &mut HashSet<Utf8PathBuf>,
        out: &mut Vec<(Utf8PathBuf, String)>,
        diags: &mut Vec<Diagnostic>,
    ) {
        if !visited.insert(file_path.to_path_buf()) {
            return;
        }
        out.push((file_path.to_path_buf(), src.to_string()));
        for (req_name, line) in scan_require_calls(src) {
            if is_builtin_module(&req_name) {
                continue;
            }
            if let Some(resolved) = self.resolve_local_module(&req_name, file_path, line, diags) {
                match std::fs::read_to_string(&resolved) {
                    Ok(text) => self.walk_lua_files(&resolved, &text, visited, out, diags),
                    Err(e) => diags.push(Diagnostic::error(
                        SourceLocation::with_pos(file_path.to_path_buf(), line, 1),
                        "lua.require_read_error",
                        format!("failed to read required module `{req_name}` ({resolved}): {e}"),
                    )),
                }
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
                    "judge() references unknown prompt `{}` (available: {:?}); create `prompts/{}.md` with `name: {}` in front matter",
                    call.prompt,
                    self.prompts.keys().collect::<Vec<_>>(),
                    call.prompt,
                    call.prompt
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
                        "judge() for prompt `{}` passes undeclared input `{k}`; declare `{k}` under `inputs:` in `prompts/{}.md` or remove it from the call",
                        call.prompt, call.prompt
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
                        "judge() for prompt `{}` is missing required input `{decl_name}`; pass `{decl_name} = ...` in `inputs` or set a default in `prompts/{}.md`",
                        call.prompt, call.prompt
                    ),
                ));
            }
        }
    }

    fn check_agent_call(
        &self,
        file_path: &Utf8Path,
        call: &ScannedAgentCall,
        diags: &mut Vec<Diagnostic>,
    ) {
        let Some(prompt) = self.prompts.get(&call.prompt) else {
            diags.push(Diagnostic::error(
                SourceLocation::with_pos(file_path.to_path_buf(), call.line, 1),
                "agent.unknown_prompt",
                format!(
                    "agent.run() references unknown prompt `{}` (available: {:?}); create `prompts/{}.md` with `name: {}` in front matter",
                    call.prompt,
                    self.prompts.keys().collect::<Vec<_>>(),
                    call.prompt,
                    call.prompt
                ),
            ));
            return;
        };

        if !prompt.meta.questions.is_empty() && prompt.meta.output.is_none() {
            diags.push(Diagnostic::warning(
                SourceLocation::with_pos(file_path.to_path_buf(), call.line, 1),
                "agent.judge_prompt",
                format!(
                    "agent.run() for prompt `{}` targets a judge prompt (declares `questions` and no `output`); use `judge()` or add an `output` JSON Schema in `prompts/{}.md`",
                    call.prompt, call.prompt
                ),
            ));
        }

        let Some(keys) = &call.input_keys else {
            return;
        };

        for k in keys {
            if !prompt.meta.inputs.contains_key(k) {
                diags.push(Diagnostic::error(
                    SourceLocation::with_pos(file_path.to_path_buf(), call.line, 1),
                    "agent.unknown_input",
                    format!(
                        "agent.run() for prompt `{}` passes undeclared input `{k}`; declare `{k}` under `inputs:` in `prompts/{}.md` or remove it from the call",
                        call.prompt, call.prompt
                    ),
                ));
            }
        }
        for (decl_name, spec) in &prompt.meta.inputs {
            if spec.default.is_none() && !keys.contains(decl_name) {
                diags.push(Diagnostic::error(
                    SourceLocation::with_pos(file_path.to_path_buf(), call.line, 1),
                    "agent.missing_input",
                    format!(
                        "agent.run() for prompt `{}` is missing required input `{decl_name}`; pass `{decl_name} = ...` in `inputs` or set a default in `prompts/{}.md`",
                        call.prompt, call.prompt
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
        if module_name.is_empty()
            || module_name.contains('/')
            || module_name.contains('\\')
            || module_name.contains("..")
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
                        "lua.require_outside_workflow",
                        format!("require(`{module_name}`) resolves outside the workflow folder"),
                    ));
                    return None;
                }
                return Some(cand.clone());
            }
        }

        diags.push(Diagnostic::error(
            SourceLocation::with_pos(caller_file.to_path_buf(), line, 1),
            "lua.module_not_found",
            format!("required module `{module_name}` not found inside workflow folder"),
        ));
        None
    }

    fn is_program_covered(&self, prog: &str) -> bool {
        let covers = |action: ActionKind, when: &WhenSpec| {
            action == ActionKind::ShellRun
                && when
                    .program
                    .as_ref()
                    .is_none_or(|list| list.iter().any(|p| p == prog || p == "*"))
        };
        self.manifest
            .grants
            .iter()
            .any(|g| covers(g.action, &g.when))
            || self
                .manifest
                .approvals
                .rules
                .iter()
                .any(|r| covers(r.action, &r.when))
    }
}

fn sorted_dir_entries(
    dir: &Utf8Path,
    predicate: impl Fn(&Utf8Path) -> bool,
) -> Result<Vec<Utf8PathBuf>, FormatError> {
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut entries: Vec<Utf8PathBuf> = std::fs::read_dir(dir)
        .map_err(|source| FormatError::Io {
            location: SourceLocation::file(dir.to_path_buf()),
            source,
        })?
        .filter_map(|e| Utf8PathBuf::from_path_buf(e.ok()?.path()).ok())
        .filter(|p| predicate(p))
        .collect();
    entries.sort();
    Ok(entries)
}

fn load_prompts(prompts_dir: &Utf8Path) -> Result<IndexMap<String, PromptTemplate>, FormatError> {
    let mut prompts = IndexMap::new();
    for path in sorted_dir_entries(prompts_dir, |p| p.extension() == Some("md"))? {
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
    sorted_dir_entries(tests_dir, |p| p.as_str().ends_with(".test.lua"))
}

pub fn is_builtin_module(name: &str) -> bool {
    matches!(
        name,
        "lazyhand.test" | "string" | "table" | "math" | "utf8" | "coroutine"
    )
}
