use std::ffi::OsString;
use std::sync::Mutex;

use super::*;

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct EnvGuard {
    saved: Vec<(&'static str, Option<OsString>)>,
}

impl EnvGuard {
    fn new(vars: &[(&'static str, Option<&Path>)]) -> Self {
        let mut saved = Vec::with_capacity(vars.len());
        for &(key, value) in vars {
            saved.push((key, std::env::var_os(key)));
            // SAFETY: tests serialize env mutation through ENV_LOCK.
            unsafe {
                match value {
                    Some(path) => std::env::set_var(key, path),
                    None => std::env::remove_var(key),
                }
            }
        }
        Self { saved }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, value) in self.saved.drain(..).rev() {
            // SAFETY: tests serialize env mutation through ENV_LOCK.
            unsafe {
                match value {
                    Some(val) => std::env::set_var(key, val),
                    None => std::env::remove_var(key),
                }
            }
        }
    }
}

fn write_workflow(dir: &Path, name: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        dir.join("manifest.yaml"),
        format!("schema: lazyhand/1\nname: {name}\nversion: 0.1.0\n"),
    )
    .unwrap();
    std::fs::write(
        dir.join("workflow.lua"),
        "function workflow.main()\n  return {}\nend\n",
    )
    .unwrap();
}

fn write_workspace(root: &Path, workflows: &[&str]) {
    std::fs::create_dir_all(root).unwrap();
    std::fs::write(
        root.join("lazyhand.toml"),
        "[workspace]\nworkflows = [\"workflows/*\"]\n",
    )
    .unwrap();
    for name in workflows {
        write_workflow(&root.join("workflows").join(name), name);
    }
}

#[test]
fn load_includes_absent_personal_tolerates_missing_and_dedupes() {
    let _lock = ENV_LOCK.lock().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let config_dir = tmp.path().join("config");
    let state_dir = tmp.path().join("state");
    let personal_dir = tmp.path().join("personal-absent");
    let project_dir = tmp.path().join("project");
    let team_dir = tmp.path().join("team");
    let missing_dir = tmp.path().join("does-not-exist");

    write_workspace(&project_dir, &["local-only"]);
    write_workspace(&team_dir, &["deploy"]);
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::write(
        config_dir.join("lazyhand.toml"),
        format!(
            "[workspaces.team]\npath = \"{}\"\n[workspaces.same]\npath = \"{}\"\n[workspaces.gone]\npath = \"{}\"\n",
            team_dir.display(),
            project_dir.display(),
            missing_dir.display()
        ),
    )
    .unwrap();

    let _env = EnvGuard::new(&[
        (lazyhand_secrets::CONFIG_DIR_ENV, Some(&config_dir)),
        (lazyhand_secrets::STATE_DIR_ENV, Some(&state_dir)),
        (DATA_DIR_ENV, Some(&personal_dir)),
    ]);

    let set = WorkspaceSet::load(&project_dir).unwrap();
    assert!(!personal_dir.exists(), "load must not create personal root");

    let aliases: Vec<&str> = set.entries.iter().map(|e| e.alias.as_str()).collect();
    assert_eq!(aliases, vec!["project", "personal", "gone", "team"]);

    assert!(set.entry("project").unwrap().available);
    assert!(!set.entry("personal").unwrap().available);
    assert!(!set.entry("gone").unwrap().available);
    assert!(set.entry("team").unwrap().available);

    // Deduplicated alias still resolves to the project root.
    let via_same = set.resolve_workflow("same/local-only").unwrap();
    assert_eq!(
        via_same.dir.canonicalize().unwrap(),
        project_dir
            .join("workflows/local-only")
            .canonicalize()
            .unwrap()
    );
    // Bare name is unique despite `same` aliasing `project`.
    let bare = set.resolve_workflow("local-only").unwrap();
    assert_eq!(bare.alias, "project");
}

#[test]
fn registered_roots_do_not_walk_upward_to_parent_workspace() {
    let _lock = ENV_LOCK.lock().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let config_dir = tmp.path().join("config");
    let state_dir = tmp.path().join("state");
    let personal_dir = tmp.path().join("personal");
    let parent = tmp.path().join("parent");
    let child = parent.join("empty-child");
    let cwd = tmp.path().join("outside");

    write_workspace(&parent, &["parent-secret"]);
    std::fs::create_dir_all(&child).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::write(
        config_dir.join("lazyhand.toml"),
        format!("[workspaces.child]\npath = \"{}\"\n", child.display()),
    )
    .unwrap();

    let _env = EnvGuard::new(&[
        (lazyhand_secrets::CONFIG_DIR_ENV, Some(&config_dir)),
        (lazyhand_secrets::STATE_DIR_ENV, Some(&state_dir)),
        (DATA_DIR_ENV, Some(&personal_dir)),
    ]);

    let set = WorkspaceSet::load(&cwd).unwrap();
    assert!(set.entry("child").unwrap().available);
    assert!(set.entry("child").unwrap().members().unwrap().is_empty());
    assert!(set.resolve_workflow("child/parent-secret").is_err());
    assert!(set.try_resolve("parent-secret", false).unwrap().is_none());
}

#[test]
fn add_remove_persist_in_state_and_resolve_drafts_and_ambiguity() {
    let _lock = ENV_LOCK.lock().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let config_dir = tmp.path().join("config");
    let state_dir = tmp.path().join("state");
    let personal_dir = tmp.path().join("personal");
    let extra_dir = tmp.path().join("extra");
    let cwd = tmp.path().join("repo");

    write_workspace(&personal_dir, &["shared", "only-personal"]);
    write_workspace(&extra_dir, &["shared", "only-extra"]);
    write_workflow(&extra_dir.join("_drafts/wip"), "wip");
    std::fs::create_dir_all(&cwd).unwrap();

    let _env = EnvGuard::new(&[
        (lazyhand_secrets::CONFIG_DIR_ENV, Some(&config_dir)),
        (lazyhand_secrets::STATE_DIR_ENV, Some(&state_dir)),
        (DATA_DIR_ENV, Some(&personal_dir)),
    ]);

    let mut set = WorkspaceSet::load(&cwd).unwrap();
    assert!(set.add("personal", &extra_dir).is_err());
    assert!(set.add("extra", &tmp.path().join("nope")).is_err());

    set.add("extra", &extra_dir).unwrap();
    assert!(state_dir.join(WORKSPACES_STATE_FILE).is_file());

    let reloaded = WorkspaceSet::load(&cwd).unwrap();
    assert!(reloaded.entry("extra").is_some());

    // Ambiguous bare name across personal + extra.
    let amb = reloaded.resolve_workflow("shared").unwrap_err();
    assert!(amb.contains("ambiguous"), "{amb}");
    assert!(amb.contains("personal/shared"), "{amb}");
    assert!(amb.contains("extra/shared"), "{amb}");

    // Qualified resolves cleanly.
    let qual = reloaded.resolve_workflow("extra/shared").unwrap();
    assert_eq!(qual.alias, "extra");
    assert!(!qual.is_draft);

    // Unique bare name resolves cleanly.
    let unique = reloaded.resolve_workflow("only-extra").unwrap();
    assert_eq!(unique.alias, "extra");

    // Unknown alias returns Ok(None) in try_resolve (shorthand compat), Err in resolve.
    assert!(reloaded.try_resolve("owner/repo", false).unwrap().is_none());
    assert!(reloaded.resolve_workflow("owner/repo").is_err());

    // Qualified draft works for check/test, rejected for workflow/run.
    let draft = reloaded.resolve_check_target("extra/_drafts/wip").unwrap();
    assert!(draft.is_draft);
    assert_eq!(draft.name, "wip");
    let rejected = reloaded.resolve_workflow("extra/_drafts/wip").unwrap_err();
    assert!(rejected.contains("check"), "{rejected}");
    assert!(
        reloaded
            .resolve_check_target("extra/_drafts/missing")
            .is_err()
    );

    let mut set = reloaded;
    assert!(set.remove("project").is_err());
    set.remove("extra").unwrap();
    assert!(set.entry("extra").is_none());
    assert!(!state_dir.join(WORKSPACES_STATE_FILE).exists());
}
