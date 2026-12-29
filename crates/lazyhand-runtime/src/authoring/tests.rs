use super::*;
use lazyhand_policy::TerminalChannel;

fn session(project: &Path, revision: Option<PathBuf>) -> AuthoringSession {
    AuthoringSession::new(
        project.to_path_buf(),
        Arc::new(TerminalChannel::default()),
        revision.map(|path| ("factory".into(), path)),
    )
}

fn workspace(root: &Path) -> Workspace {
    Workspace::at(Utf8PathBuf::from_path_buf(root.to_path_buf()).unwrap())
}

#[test]
fn only_the_selected_destination_receives_files_and_interrupted_work_survives() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    let dest = workspace(&tmp.path().join("team"));
    fs::create_dir(&project).unwrap();
    let draft = dest.draft_dir("factory");
    let author = session(&project, None);
    assert!(author.prepare_write("factory").is_err());
    assert!(!dest.root.exists());
    author.binding().set(dest.clone()).unwrap();
    assert!(author.binding().set(workspace(&project)).is_err());
    author.prepare_write("factory").unwrap();
    fs::write(draft.join("workflow.lua"), "partial").unwrap();
    assert!(author.owns("factory"));
    drop(author);

    let other = session(&project, None);
    other.binding().set(dest.clone()).unwrap();
    assert!(other.prepare_write("factory").is_err());
    assert!(!other.owns("factory"));
    let resume = session(&project, Some(draft.clone()));
    resume.binding().set(dest).unwrap();
    resume.prepare_write("factory").unwrap();
    assert_eq!(
        fs::read_to_string(draft.join("workflow.lua")).unwrap(),
        "partial"
    );
    assert_eq!(fs::read_dir(project).unwrap().count(), 0);
}

#[test]
fn revision_reads_editable_files_without_copying_private_data_or_changing_the_author() {
    let tmp = tempfile::tempdir().unwrap();
    let dest = workspace(tmp.path());
    let source = dest.workflow_dir("factory");
    fs::create_dir_all(source.join("prompts")).unwrap();
    fs::write(dest.toml_path(), "# keep\n[workspace]\n").unwrap();
    fs::write(source.join("workflow.lua"), "original").unwrap();
    fs::write(source.join("prompts/plan.md"), "plan").unwrap();
    fs::write(source.join(".env"), "excluded").unwrap();
    let author = session(tmp.path(), Some(source.clone()));
    let seed = author.revision_context().unwrap().unwrap();
    assert_eq!(seed["files"]["workflow.lua"], "original");
    assert!(seed["files"].get(".env").is_none());
    assert!(!dest.drafts_dir().exists());
    author.binding().set(dest.clone()).unwrap();
    author.prepare_write("factory").unwrap();
    let draft = dest.draft_dir("factory");
    assert!(!draft.join(".env").exists());
    assert_eq!(
        fs::read_to_string(draft.join("prompts/plan.md")).unwrap(),
        "plan"
    );
    fs::write(draft.join("workflow.lua"), "edited").unwrap();
    author.prepare_write("factory").unwrap();
    assert_eq!(source_files(&draft).unwrap()["workflow.lua"], "edited");
    assert_eq!(
        fs::read_to_string(source.join("workflow.lua")).unwrap(),
        "original"
    );
    assert_eq!(
        fs::read_to_string(dest.toml_path()).unwrap(),
        "# keep\n[workspace]\n"
    );
}

#[cfg(unix)]
#[test]
fn refuses_redirected_draft_roots() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = workspace(tmp.path());
    let outside = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), ws.drafts_dir()).unwrap();
    let author = session(tmp.path(), None);
    author.binding().set(ws).unwrap();
    assert!(author.prepare_write("factory").is_err());
    assert!(author.prepare_write("../outside").is_err());
    assert!(!outside.path().join("factory").exists());
}
