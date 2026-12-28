use std::path::{Path, PathBuf};

use anyhow::Result;
use lazyhand_format::Workspace;

use crate::commands::workflow::{self, Promotion};

pub(super) use crate::commands::drafts::{Review, review};

pub(super) fn promote(ws: &Workspace, dir: &Path) -> Result<PathBuf> {
    let name = workflow::draft_name(ws, dir)?;
    tokio::runtime::Handle::current().block_on(workflow::promote(ws, name, Promotion::Confirmed))
}

pub(super) fn discard(ws: &Workspace, dir: &Path) -> Result<()> {
    workflow::discard_draft(ws, dir)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use camino::Utf8Path;

    use super::*;

    fn workspace() -> (tempfile::TempDir, Workspace) {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::at(Utf8Path::from_path(tmp.path()).unwrap());
        fs::write(
            ws.toml_path(),
            "[workspace]\npromote_to = 'live'\nworkflows = []\n",
        )
        .unwrap();
        (tmp, ws)
    }

    fn package(dir: &Path, grant: &str, body: &str) {
        let name = dir.file_name().unwrap().to_str().unwrap();
        fs::create_dir_all(dir).unwrap();
        fs::write(
            dir.join("manifest.yaml"),
            format!(
                "schema: lazyhand/1\nname: {name}\nversion: 0.1.0\ngrants:\n  - action: {grant}\n"
            ),
        )
        .unwrap();
        fs::write(
            dir.join("workflow.lua"),
            format!("function workflow.main()\n  {body}\nend\n"),
        )
        .unwrap();
    }

    #[test]
    fn discard_only_removes_a_named_direct_child() {
        let (tmp, ws) = workspace();
        let draft = ws.draft_dir("demo");
        let live = tmp.path().join("demo");
        fs::create_dir_all(draft.join("tests")).unwrap();
        fs::create_dir(&live).unwrap();
        fs::create_dir(ws.draft_dir("other")).unwrap();
        for path in [
            ws.drafts_dir(),
            live.clone(),
            draft.join("tests"),
            ws.draft_dir("../demo"),
        ] {
            assert!(discard(&ws, &path).is_err());
        }
        discard(&ws, &draft).unwrap();
        assert!(!draft.exists());
        assert!(live.exists() && ws.draft_dir("other").exists());
    }

    #[cfg(unix)]
    #[test]
    fn discard_rejects_symlinked_draft_or_parent() {
        use std::os::unix::fs::symlink;

        let (tmp, ws) = workspace();
        let live = tmp.path().join("live");
        fs::create_dir_all(live.join("demo")).unwrap();
        symlink(&live, ws.drafts_dir()).unwrap();
        assert!(discard(&ws, &ws.draft_dir("demo")).is_err());
        fs::remove_file(ws.drafts_dir()).unwrap();
        fs::create_dir(ws.drafts_dir()).unwrap();
        symlink(live.join("demo"), ws.draft_dir("demo")).unwrap();
        assert!(discard(&ws, &ws.draft_dir("demo")).is_err());
        assert!(live.join("demo").is_dir());
    }

    #[tokio::test]
    async fn promotion_tests_the_entire_set_before_moving_and_registering_it() {
        let (tmp, ws) = workspace();
        let main = ws.draft_dir("main");
        let child = ws.draft_dir("child");
        package(&main, "workflow.run", "return workflow.run(\"child\", {})");
        package(&child, "fs.read", "return {}");
        fs::create_dir(child.join("tests")).unwrap();
        fs::write(
            child.join("tests/child.test.lua"),
            "require('lazyhand.test').test('pass', function() end)",
        )
        .unwrap();
        fs::create_dir(main.join("tests")).unwrap();
        let test = main.join("tests/main.test.lua");
        fs::write(
            &test,
            "require('lazyhand.test').test('fail', function() error('no') end)",
        )
        .unwrap();
        let error = workflow::promote(&ws, "main", Promotion::Confirmed)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("`lazyhand test` failed"),
            "{error}"
        );
        assert!(main.exists() && child.exists());
        assert!(!tmp.path().join("live").exists());
        fs::write(
            test,
            "require('lazyhand.test').test('pass', function() end)",
        )
        .unwrap();
        assert_eq!(
            workflow::promote(&ws, "main", Promotion::Confirmed)
                .await
                .unwrap(),
            tmp.path().join("live/main")
        );
        assert!(!main.exists() && !child.exists());
        assert_eq!(ws.promoted_names(), ["child", "main"]);
    }
}
