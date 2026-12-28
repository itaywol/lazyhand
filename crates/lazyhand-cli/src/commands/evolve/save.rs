use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use camino::Utf8Path;
use lazyhand_format::{
    PERSONAL_ALIAS, PROJECT_ALIAS, WorkflowPackage, WorkspaceSet, personal_workspace_dir,
};
use lazyhand_policy::{
    InputKind, InputSpec, InputStatus, InteractionChannel, InteractionPayload, InteractionRequest,
    InteractionResponse, await_prompt,
};
use lazyhand_providers::role_bindings;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::{PROMPT_TIMEOUT, require_real_dir, require_real_parent};
use crate::commands::run::RunArgs;
use crate::commands::workflow::Draft;

const DEST_TOML: &str = "[workspace]\nworkflows = [\"workflows/*\"]\npromote_to = \"workflows\"\n\n[approvals]\nchannel = \"terminal\"\n";
const DEST_IGNORE: &str = "/_drafts/\n/runs/\n";

pub(super) async fn persist_validated(
    project: &Path,
    args: &RunArgs,
    drafts: &[Draft],
    channel: Arc<dyn InteractionChannel>,
    cancel: CancellationToken,
) -> Result<Option<PathBuf>> {
    let Some(choice) = ask_destination(project, channel.as_ref(), &cancel).await? else {
        return Ok(None);
    };
    let dest = resolve_destination(project, &choice)?;
    let pending = pending_drafts(drafts);
    enforce_destination_bindings(&dest.root, args, &pending)?;
    let preview = preview_save(&dest, &pending)?;
    if !confirm_save(channel.as_ref(), &preview, &cancel).await? {
        return Ok(None);
    }
    if cancel.is_cancelled() {
        return Ok(None);
    }
    write_drafts(&dest, &pending)
}

struct PendingDraft {
    name: String,
    source: PathBuf,
}

fn pending_drafts(drafts: &[Draft]) -> Vec<PendingDraft> {
    drafts
        .iter()
        .map(|draft| PendingDraft {
            name: draft.name.clone(),
            source: draft.draft.clone(),
        })
        .collect()
}

struct Destination {
    alias: String,
    root: PathBuf,
}

async fn ask_destination(
    project: &Path,
    channel: &dyn InteractionChannel,
    cancel: &CancellationToken,
) -> Result<Option<String>> {
    let options = destination_options(project)?;
    let prompt = format!(
        "Save the validated draft to a destination?\n{}",
        options
            .iter()
            .filter(|option| option.as_str() != "cancel")
            .map(|option| format!("- {option}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    match ask_input(
        channel,
        prompt,
        InputSpec {
            kind: InputKind::Choice,
            options,
            default: None,
            fallback_default: false,
            secret: false,
        },
        cancel,
    )
    .await?
    {
        Some(Value::String(choice)) if choice == "cancel" => Ok(None),
        Some(Value::String(choice)) => Ok(Some(choice)),
        _ => Ok(None),
    }
}

fn destination_options(project: &Path) -> Result<Vec<String>> {
    let mut options = vec![PERSONAL_ALIAS.to_string(), PROJECT_ALIAS.to_string()];
    let set = WorkspaceSet::load(project).map_err(anyhow::Error::msg)?;
    for entry in &set.entries {
        if entry.alias == PERSONAL_ALIAS || entry.alias == PROJECT_ALIAS || entry.alias == "cancel"
        {
            continue;
        }
        if entry.available
            && entry
                .root
                .metadata()
                .is_ok_and(|meta| !meta.permissions().readonly())
        {
            options.push(entry.alias.clone());
        }
    }
    options.push("cancel".into());
    Ok(options)
}

fn resolve_destination(project: &Path, choice: &str) -> Result<Destination> {
    let root = match choice {
        PERSONAL_ALIAS => {
            personal_workspace_dir().context("personal workspace directory is unavailable")?
        }
        PROJECT_ALIAS => project.to_path_buf(),
        alias => {
            let set = WorkspaceSet::load(project).map_err(anyhow::Error::msg)?;
            let entry = set
                .entry(alias)
                .with_context(|| format!("workspace alias `{alias}` is unavailable"))?;
            if !entry.available {
                bail!("workspace alias `{alias}` is unavailable");
            }
            entry.root.clone()
        }
    };
    Ok(Destination {
        alias: choice.to_string(),
        root,
    })
}

fn preview_save(dest: &Destination, drafts: &[PendingDraft]) -> Result<String> {
    let mut lines = vec![format!(
        "Save draft(s) to `{}` (`{}`):",
        dest.root.display(),
        dest.alias
    )];
    if !dest.root.join("lazyhand.toml").is_file() {
        lines.push(format!(
            "initialize `{}` with lazyhand.toml",
            dest.root.display()
        ));
    } else {
        lines.push("preserve existing lazyhand.toml and ignore rules".into());
    }
    if !dest.root.join(".gitignore").exists() {
        lines.push("create .gitignore for /_drafts/ and /runs/".into());
    }
    for draft in drafts {
        lines.push(format!(
            "  `_drafts/{}` -> {}",
            draft.name,
            dest.root.join("_drafts").join(&draft.name).display()
        ));
    }
    lines.push("drafts stay unpromoted until you confirm promotion separately".into());
    Ok(lines.join("\n"))
}

async fn confirm_save(
    channel: &dyn InteractionChannel,
    preview: &str,
    cancel: &CancellationToken,
) -> Result<bool> {
    match ask_input(
        channel,
        format!("{preview}\nWrite these files?"),
        InputSpec {
            kind: InputKind::Confirm,
            options: Vec::new(),
            default: None,
            fallback_default: false,
            secret: false,
        },
        cancel,
    )
    .await?
    {
        Some(Value::Bool(true)) => Ok(true),
        _ => Ok(false),
    }
}

fn enforce_destination_bindings(
    destination: &Path,
    args: &RunArgs,
    drafts: &[PendingDraft],
) -> Result<()> {
    let mut roles = role_bindings(&args.role).map_err(anyhow::Error::msg)?;
    for draft in drafts {
        let utf8 = Utf8Path::from_path(&draft.source).context("draft path is not UTF-8")?;
        let pkg = WorkflowPackage::load(utf8)?;
        let local = roles
            .iter()
            .filter(|(prompt, _)| pkg.prompts.contains_key(*prompt))
            .map(|(prompt, alias)| (prompt.clone(), alias.clone()))
            .collect();
        lazyhand_providers::validate_draft_bindings(&pkg, destination, &local)
            .map_err(anyhow::Error::msg)?;
        roles.retain(|prompt, _| !local.contains_key(prompt));
    }
    if let Some(prompt) = roles.keys().next() {
        bail!("selected role {prompt} is missing from the generated workflow");
    }
    Ok(())
}

fn write_drafts(dest: &Destination, drafts: &[PendingDraft]) -> Result<Option<PathBuf>> {
    let mut guard = WriteGuard::prepare(&dest.root)?;
    for draft in drafts {
        let target = dest.root.join("_drafts").join(&draft.name);
        if target.try_exists()? || target.is_symlink() {
            bail!(
                "refusing to overwrite existing draft `{}`",
                target.display()
            );
        }
        std::fs::create_dir(&target)?;
        guard.published.push(target.clone());
        copy_draft_tree(&draft.source, &target)?;
    }
    let saved = dest
        .root
        .join("_drafts")
        .join(&drafts.last().context("empty draft set")?.name);
    guard.committed = true;
    Ok(Some(saved))
}

fn copy_draft_tree(src: &Path, dest: &Path) -> Result<()> {
    require_real_dir(src, "draft")?;
    std::fs::create_dir_all(dest)
        .with_context(|| format!("failed to create `{}`", dest.display()))?;
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        let dir = src.join(&rel);
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let child = rel.join(entry.file_name());
            let meta = std::fs::symlink_metadata(entry.path())?;
            if meta.file_type().is_symlink() {
                bail!("draft path `{}` must not be a symlink", child.display());
            }
            if meta.is_dir() {
                std::fs::create_dir_all(dest.join(&child))?;
                stack.push(child);
                continue;
            }
            if !meta.is_file() {
                bail!("draft path `{}` must be a regular file", child.display());
            }
            std::fs::copy(entry.path(), dest.join(&child))?;
        }
    }
    Ok(())
}

#[derive(Default)]
struct WriteGuard {
    files: Vec<PathBuf>,
    directories: Vec<PathBuf>,
    published: Vec<PathBuf>,
    committed: bool,
}

impl WriteGuard {
    fn prepare(root: &Path) -> Result<Self> {
        use std::io::Write;
        let mut guard = Self::default();
        let mut pending: Vec<PathBuf> = root
            .ancestors()
            .take_while(|p| !p.exists())
            .map(Path::to_path_buf)
            .collect();
        if pending.is_empty() {
            require_real_dir(root, "destination")?;
        }
        pending.reverse();
        pending.push(root.join("_drafts"));
        for path in pending {
            if path.try_exists()? || path.is_symlink() {
                require_real_dir(&path, "destination")?;
            } else {
                require_real_parent(&path)?;
                std::fs::create_dir(&path)?;
                guard.directories.push(path);
            }
        }
        for (name, content) in [("lazyhand.toml", DEST_TOML), (".gitignore", DEST_IGNORE)] {
            let path = root.join(name);
            if path.is_symlink() {
                bail!("destination {name} must not be a symlink");
            }
            if path.is_file() {
                continue;
            }
            let mut file = std::fs::File::create_new(&path)?;
            guard.files.push(path);
            file.write_all(content.as_bytes())?;
        }
        Ok(guard)
    }
}

impl Drop for WriteGuard {
    fn drop(&mut self) {
        if !self.committed {
            for path in self.published.iter().rev() {
                let _ = std::fs::remove_dir_all(path);
            }
            for path in self.files.iter().rev() {
                let _ = std::fs::remove_file(path);
            }
            for path in self.directories.iter().rev() {
                let _ = std::fs::remove_dir(path);
            }
        }
    }
}

async fn ask_input(
    channel: &dyn InteractionChannel,
    prompt: String,
    input: InputSpec,
    cancel: &CancellationToken,
) -> Result<Option<Value>> {
    if cancel.is_cancelled() {
        return Ok(None);
    }
    let req = InteractionRequest::new(
        "evolve",
        InteractionPayload::UserInput { prompt, input },
        PROMPT_TIMEOUT,
    );
    let response = await_prompt(channel, req, PROMPT_TIMEOUT, Some(cancel)).await;
    match response {
        InteractionResponse::UserInput {
            status: InputStatus::Answered,
            value,
            ..
        } => Ok(Some(value)),
        InteractionResponse::UserInput {
            status: InputStatus::Unavailable,
            ..
        } => bail!("authoring requires interactive destination selection"),
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use lazyhand_policy::PromptEnd;
    use std::sync::Mutex;
    use std::time::Duration;

    struct Script {
        answers: Mutex<Vec<InteractionResponse>>,
    }

    #[async_trait]
    impl InteractionChannel for Script {
        fn id(&self) -> &str {
            "script"
        }

        fn is_terminal(&self) -> bool {
            true
        }

        async fn request(
            &self,
            _req: InteractionRequest,
            _deadline: Duration,
        ) -> InteractionResponse {
            self.answers.lock().unwrap().remove(0)
        }

        async fn finish(&self, _request_id: &str, _end: PromptEnd) {}
    }

    fn answered(value: Value) -> InteractionResponse {
        InteractionResponse::UserInput {
            status: InputStatus::Answered,
            value,
            source: None,
        }
    }

    fn write_draft(dir: &Path, name: &str) {
        std::fs::create_dir_all(dir.join("tests")).unwrap();
        std::fs::write(
            dir.join("manifest.yaml"),
            format!("schema: lazyhand/1\nname: {name}\nversion: 0.1.0\n"),
        )
        .unwrap();
        std::fs::write(
            dir.join("workflow.lua"),
            "function workflow.main() return {} end\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("tests/root.test.lua"),
            "require('lazyhand.test').test('pass', function() end)\n",
        )
        .unwrap();
    }

    fn pending(name: &str, path: PathBuf) -> PendingDraft {
        PendingDraft {
            name: name.into(),
            source: path,
        }
    }

    #[test]
    fn save_preserves_config_refuses_overwrite_and_rolls_back() {
        let tmp = tempfile::tempdir().unwrap();
        let dest_root = tmp.path().join("project");
        std::fs::create_dir_all(&dest_root).unwrap();
        std::fs::write(dest_root.join("lazyhand.toml"), "keep-config\n").unwrap();
        std::fs::write(dest_root.join(".gitignore"), "keep-ignore\n").unwrap();
        let src = tmp.path().join("src");
        write_draft(&src, "triage");
        let drafts = vec![pending("triage", src.clone())];
        let dest = Destination {
            alias: "project".into(),
            root: dest_root.clone(),
        };

        let saved = write_drafts(&dest, &drafts).unwrap().unwrap();
        assert_eq!(saved, dest_root.join("_drafts/triage"));
        assert_eq!(
            std::fs::read_to_string(dest_root.join("lazyhand.toml")).unwrap(),
            "keep-config\n"
        );
        assert_eq!(
            std::fs::read_to_string(dest_root.join(".gitignore")).unwrap(),
            "keep-ignore\n"
        );

        let err = write_drafts(&dest, &drafts).unwrap_err();
        assert!(err.to_string().contains("overwrite"), "{err}");

        let missing = tmp.path().join("missing-src");
        let broken = vec![pending("other", src), pending("broken", missing)];
        let fresh = tmp.path().join("fresh");
        let dest = Destination {
            alias: "project".into(),
            root: fresh.clone(),
        };
        assert!(write_drafts(&dest, &broken).is_err());
        assert!(!fresh.exists());
    }

    #[tokio::test]
    async fn cancel_choice_writes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().to_path_buf();
        std::fs::write(
            project.join("lazyhand.toml"),
            "[workspace]\nworkflows = [\"workflows/*\"]\n",
        )
        .unwrap();
        let channel = Script {
            answers: Mutex::new(vec![
                answered(Value::String("cancel".into())),
                answered(Value::Bool(false)),
            ]),
        };
        let cancel = CancellationToken::new();
        let choice = ask_destination(&project, &channel, &cancel).await.unwrap();
        assert!(choice.is_none());
        let dest = Destination {
            alias: "project".into(),
            root: project.clone(),
        };
        let preview = preview_save(&dest, &[pending("triage", tmp.path().join("src"))]).unwrap();
        assert!(!confirm_save(&channel, &preview, &cancel).await.unwrap());
        assert!(!project.join("_drafts").exists());
        assert_eq!(
            std::fs::read_to_string(project.join("lazyhand.toml")).unwrap(),
            "[workspace]\nworkflows = [\"workflows/*\"]\n"
        );
    }
}
