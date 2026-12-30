use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use camino::Utf8PathBuf;
use lazyhand_format::{Workspace, WorkspaceSet, resolve_draft_file, validate_workflow_name};
use lazyhand_policy::{
    InputKind, InputSpec, InputStatus, InteractionChannel, InteractionPayload, InteractionRequest,
    InteractionResponse,
};
use lazyhand_telemetry::TraceRecorder;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

pub struct AuthoringSession {
    project: PathBuf,
    channel: Arc<dyn InteractionChannel>,
    destination: Arc<OnceLock<Workspace>>,
    revision: Option<(String, PathBuf)>,
    pub planning_notes: Option<Value>,
    claimed: Mutex<BTreeSet<String>>,
}

impl AuthoringSession {
    pub fn new(
        project: PathBuf,
        channel: Arc<dyn InteractionChannel>,
        revision: Option<(String, PathBuf)>,
    ) -> Self {
        Self {
            project,
            channel,
            destination: Arc::default(),
            revision,
            planning_notes: None,
            claimed: Mutex::default(),
        }
    }

    pub(crate) fn binding(&self) -> Arc<OnceLock<Workspace>> {
        Arc::clone(&self.destination)
    }

    pub fn workspace(&self) -> Option<&Workspace> {
        self.destination.get()
    }

    pub fn revision_name(&self) -> Option<&str> {
        self.revision.as_ref().map(|(name, _)| name.as_str())
    }

    pub(crate) fn revision_path(&self) -> Option<&Path> {
        self.revision.as_ref().map(|(_, path)| path.as_path())
    }

    pub fn revision_context(&self) -> Result<Option<Value>, String> {
        self.revision
            .as_ref()
            .map(|(name, path)| {
                let files = source_files(path)?;
                Ok(serde_json::json!({"name":name,"files":files}))
            })
            .transpose()
    }

    pub fn owns(&self, name: &str) -> bool {
        self.claimed.lock().unwrap().contains(name)
    }

    pub fn written_drafts(&self) -> Vec<PathBuf> {
        let Some(ws) = self.workspace() else {
            return Vec::new();
        };
        self.claimed
            .lock()
            .unwrap()
            .iter()
            .map(|name| ws.draft_dir(name))
            .collect()
    }

    async fn ask(
        &self,
        prompt: String,
        kind: InputKind,
        options: Vec<String>,
        cancel: &CancellationToken,
        trace: &TraceRecorder,
    ) -> Result<Option<Value>, String> {
        if !self.channel.is_terminal() || self.channel.fans_out() {
            return Err("select an authoring destination in the local terminal or TUI".into());
        }
        let timeout = Duration::from_secs(600);
        let request = InteractionRequest::new(
            &trace.run_id(),
            InteractionPayload::UserInput {
                prompt,
                input: InputSpec {
                    kind,
                    options,
                    default: None,
                    fallback_default: false,
                    secret: false,
                },
            },
            timeout,
        );
        match crate::capabilities::await_authoring_prompt(
            trace,
            self.channel.as_ref(),
            request,
            timeout,
            cancel,
        )
        .await
        {
            InteractionResponse::UserInput {
                status: InputStatus::Answered,
                value,
                ..
            } if !cancel.is_cancelled() => Ok(Some(value)),
            _ => Ok(None),
        }
    }

    pub(crate) async fn select(
        &self,
        cancel: &CancellationToken,
        trace: &TraceRecorder,
    ) -> Result<bool, String> {
        if self.workspace().is_some() {
            return Ok(true);
        }
        let mut roots = BTreeMap::from([("project".to_string(), self.project.clone())]);
        for entry in WorkspaceSet::user_sources()?.entries {
            if entry.alias != "cancel" && (entry.alias == "personal" || entry.available) {
                roots.insert(entry.alias, entry.root);
            }
        }
        roots.retain(|_, path| {
            !path.is_symlink()
                && path
                    .metadata()
                    .map(|meta| meta.is_dir() && !meta.permissions().readonly())
                    .unwrap_or_else(|_| !path.exists())
        });
        let mut options: Vec<_> = roots.keys().cloned().collect();
        options.push("cancel".into());
        let Some(Value::String(choice)) = self
            .ask(
                "Where should this workflow be saved?".into(),
                InputKind::Choice,
                options,
                cancel,
                trace,
            )
            .await?
        else {
            return Ok(false);
        };
        if choice == "cancel" {
            return Ok(false);
        }
        let root = roots.remove(&choice).ok_or("unknown draft destination")?;
        if !root.is_absolute() || lazyhand_format::path_is_drafts(&root) {
            return Err(
                "draft destination must be an absolute workspace root outside _drafts".into(),
            );
        }
        let root = lazyhand_format::resolved_path(&root);
        let ws = Workspace::at(
            Utf8PathBuf::from_path_buf(root).map_err(|_| "draft destination must be UTF-8")?,
        );
        let mut preview = format!(
            "Save editable drafts in {}/_drafts/ ({choice}).\nIncomplete work stays here; promotion is separate.",
            ws.root
        );
        if let Some((name, source)) = &self.revision {
            if lazyhand_format::same_path(ws.draft_dir(name), source) {
                preview.push_str(&format!(
                    "\nResume and edit the existing draft {name} in place."
                ));
            } else {
                preview.push_str(&format!(
                    "\nStart a revision of {name}; keep the original unchanged."
                ));
            }
        }
        for file in ["lazyhand.toml", ".gitignore"] {
            let path = ws.root.join(file);
            if path.as_std_path().is_symlink() {
                return Err(format!("refusing symlink at {path}"));
            }
            if !path.exists() {
                preview.push_str(&format!("\nCreate {path}."));
            }
        }
        preview.push_str("\nWrite these files?");
        if self
            .ask(preview, InputKind::Confirm, vec![], cancel, trace)
            .await?
            != Some(Value::Bool(true))
        {
            return Ok(false);
        }
        self.destination
            .set(ws)
            .map_err(|_| "draft destination already set")?;
        Ok(true)
    }

    pub(crate) fn prepare_write(&self, name: &str) -> Result<(), String> {
        validate_workflow_name(name)?;
        let ws = self.workspace().ok_or("no approved draft destination")?;
        let mut claimed = self.claimed.lock().unwrap();
        if claimed.contains(name) {
            return ws.inspect_draft(name);
        }
        let draft = ws.draft_dir(name);
        let source = self
            .revision
            .as_ref()
            .filter(|(slug, _)| slug == name)
            .map(|(_, dir)| dir);
        if draft.is_symlink() || ws.drafts_dir().is_symlink() {
            return Err(format!(
                "refusing symlink in draft path {}",
                draft.display()
            ));
        }
        if source.is_some_and(|source| lazyhand_format::same_path(source, &draft)) {
            ws.inspect_draft(name)?;
        } else {
            if draft.try_exists().map_err(|err| err.to_string())? {
                return Err(format!(
                    "refusing to overwrite existing draft {}; select it explicitly with --from to resume",
                    draft.display()
                ));
            }
            initialize_destination(ws).map_err(|err| format!("initialize {}: {err}", ws.root))?;
            fs::create_dir(&draft).map_err(|err| format!("create {}: {err}", draft.display()))?;
            if let Some(source) = source {
                copy_revision(ws, name, source)?;
            }
        }
        claimed.insert(name.to_owned());
        Ok(())
    }
}

fn initialize_destination(ws: &Workspace) -> std::io::Result<()> {
    let expected = lazyhand_format::resolved_path(ws.root.as_std_path());
    if ws.root.as_std_path().is_symlink() {
        return Err(std::io::Error::other(
            "destination changed after confirmation",
        ));
    }
    fs::create_dir_all(&ws.root)?;
    if ws.root.as_std_path().is_symlink()
        || lazyhand_format::resolved_path(ws.root.as_std_path()) != expected
    {
        return Err(std::io::Error::other(
            "destination changed after confirmation",
        ));
    }
    for (name, contents) in [
        (
            "lazyhand.toml",
            "[workspace]\nworkflows = [\"workflows/*\"]\npromote_to = \"workflows\"\n",
        ),
        (".gitignore", "/_drafts/\n/runs/\n"),
    ] {
        let path = ws.root.join(name);
        if path.as_std_path().is_symlink() {
            return Err(std::io::Error::other(format!("refusing symlink {path}")));
        }
        if !path.is_file() {
            fs::File::create_new(path)?.write_all(contents.as_bytes())?;
        }
    }
    fs::create_dir_all(ws.drafts_dir())
}

fn copy_revision(ws: &Workspace, name: &str, source: &Path) -> Result<(), String> {
    for (path, content) in source_files(source)? {
        let dest = resolve_draft_file(ws, name, &path)?;
        fs::create_dir_all(dest.parent().unwrap()).map_err(|e| e.to_string())?;
        let mut output = fs::File::create_new(dest).map_err(|e| e.to_string())?;
        output
            .write_all(content.as_bytes())
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub(crate) fn source_files(source: &Path) -> Result<BTreeMap<String, String>, String> {
    let mut files = BTreeMap::new();
    let mut remaining = 512 * 1024usize;
    for dir in ["", "prompts", "tests"] {
        let base = source.join(dir);
        if base.is_symlink() {
            return Err(format!("refusing symlink {}", base.display()));
        }
        if !base.is_dir() && !dir.is_empty() {
            continue;
        }
        for item in fs::read_dir(&base).map_err(|e| e.to_string())? {
            let item = item.map_err(|e| e.to_string())?;
            let rel = Path::new(dir).join(item.file_name());
            if !Workspace::is_draft_file_rel(&rel) {
                continue;
            }
            if !item.file_type().map_err(|e| e.to_string())?.is_file() {
                return Err(format!("expected regular file: {}", item.path().display()));
            }
            let rel = rel
                .to_str()
                .ok_or("source path must be UTF-8")?
                .replace('\\', "/");
            let size = item.metadata().map_err(|e| e.to_string())?.len();
            if size > remaining as u64 {
                return Err("workflow source exceeds the 512 KiB authoring limit".into());
            }
            let content = fs::read_to_string(item.path()).map_err(|e| e.to_string())?;
            remaining = remaining
                .checked_sub(content.len())
                .ok_or("workflow source exceeds the 512 KiB authoring limit")?;
            files.insert(rel, content);
        }
    }
    Ok(files)
}

#[cfg(test)]
mod tests;
