use std::collections::BTreeMap;
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use lazyhand_format::Workspace;
use similar::{Algorithm, TextDiff};

use crate::commands::workflow::{self, Draft, Promotion};
use crate::setup::sha256_hex;

#[derive(Clone)]
pub(super) struct Review {
    pub text: String,
    fingerprint: String,
}

impl PartialEq for Review {
    fn eq(&self, other: &Self) -> bool {
        self.fingerprint == other.fingerprint
    }
}

impl Eq for Review {}

pub(super) fn review(ws: &Workspace, dir: &Path) -> Result<Review> {
    let name = workflow::draft_name(ws, dir)?;
    let drafts = workflow::promotion_set(ws, name)?;
    let dependencies = drafts
        .iter()
        .filter(|item| item.name != name)
        .map(|item| item.name.as_str())
        .collect::<Vec<_>>();
    let mut out = format!(
        "Draft dependencies: {}\n",
        if dependencies.is_empty() {
            "(none)".into()
        } else {
            dependencies.join(", ")
        }
    );
    let mut fingerprint = String::new();
    for item in &drafts {
        writeln!(out, "\n_drafts/{} -> {}", item.name, item.dest_rel)?;
        writeln!(out, "{}", item.permissions())?;
        file_diff(&mut out, &mut fingerprint, item)?;
    }
    Ok(Review {
        text: out,
        fingerprint: sha256_hex(fingerprint.as_bytes()),
    })
}

pub(super) fn promote(ws: &Workspace, dir: &Path) -> Result<PathBuf> {
    let name = workflow::draft_name(ws, dir)?;
    tokio::runtime::Handle::current().block_on(workflow::promote(ws, name, Promotion::Confirmed))
}

pub(super) fn discard(ws: &Workspace, dir: &Path) -> Result<()> {
    workflow::discard_draft(ws, dir)
}

fn collect_files(root: &Path) -> Result<BTreeMap<PathBuf, Vec<u8>>> {
    let mut files = BTreeMap::new();
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        for entry in fs::read_dir(root.join(&rel))? {
            let entry = entry?;
            let path = rel.join(entry.file_name());
            let kind = entry.file_type()?;
            if kind.is_dir() {
                stack.push(path);
            } else if kind.is_file() {
                files.insert(path, fs::read(entry.path())?);
            } else {
                bail!("cannot review symlink or special file `{}`", path.display());
            }
        }
    }
    Ok(files)
}

fn file_diff(out: &mut String, fingerprint: &mut String, item: &Draft) -> Result<()> {
    let old = if item.dest.try_exists()? {
        collect_files(&item.dest)?
    } else {
        BTreeMap::new()
    };
    let new = collect_files(&item.draft)?;
    let start = out.len();
    for rel in old
        .keys()
        .chain(new.keys())
        .collect::<std::collections::BTreeSet<_>>()
    {
        let before = old.get(rel);
        let after = new.get(rel);
        if before == after {
            continue;
        }
        let path = rel
            .to_str()
            .context("file path is not UTF-8")?
            .replace('\\', "/");
        let from = if before.is_some() {
            format!("{}/{path}", item.dest_rel)
        } else {
            "/dev/null".into()
        };
        let to = if after.is_some() {
            format!("_drafts/{}/{path}", item.name)
        } else {
            "/dev/null".into()
        };
        writeln!(out, "\n--- {from}\n+++ {to}")?;
        writeln!(
            fingerprint,
            "{path}\t{}\t{}",
            before.map(|b| sha256_hex(b)).unwrap_or_default(),
            after.map(|b| sha256_hex(b)).unwrap_or_default()
        )?;
        match (
            text(before.map(Vec::as_slice)),
            text(after.map(Vec::as_slice)),
        ) {
            (Some(a), Some(b)) => unified_diff(out, a, b)?,
            _ => writeln!(out, "Binary files differ")?,
        }
    }
    if out.len() == start {
        writeln!(out, "  (no file changes)")?;
    }
    Ok(())
}

fn text(bytes: Option<&[u8]>) -> Option<&str> {
    std::str::from_utf8(bytes.unwrap_or_default())
        .ok()
        .filter(|s| !s.contains('\0'))
}

fn unified_diff(out: &mut String, before: &str, after: &str) -> Result<()> {
    write!(
        out,
        "{}",
        TextDiff::configure()
            .algorithm(Algorithm::Myers)
            .diff_lines(before, after)
            .unified_diff()
            .context_radius(3)
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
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
    fn review_compares_all_drafts_against_configured_destinations() {
        let (tmp, ws) = workspace();
        let live = tmp.path().join("live/main");
        let main = ws.draft_dir("main");
        package(&live, "fs.read", "return {}");
        fs::write(live.join("removed.txt"), "obsolete\n").unwrap();
        package(&main, "workflow.run", "return workflow.run(\"child\", {})");
        package(&ws.draft_dir("child"), "fs.write", "return {}");
        fs::create_dir(main.join("tests")).unwrap();
        fs::write(main.join("tests/new.test.lua"), "new\n").unwrap();
        let diff = review(&ws, &main).unwrap();
        for expected in [
            "Draft dependencies: child",
            "_drafts/child -> live/child",
            "  + fs.write",
            "  - fs.read",
            "  + workflow.run",
            "--- live/main/workflow.lua\n+++ _drafts/main/workflow.lua\n@@ -1,3 +1,3 @@",
            "-  return {}\n+  return workflow.run(\"child\", {})",
            "--- live/main/removed.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-obsolete",
            "--- /dev/null\n+++ _drafts/main/tests/new.test.lua\n@@ -0,0 +1 @@\n+new",
        ] {
            assert!(
                diff.text.contains(expected),
                "{expected} missing from {}",
                diff.text
            );
        }
        assert!(main.exists() && live.join("removed.txt").exists());
    }

    #[test]
    fn fingerprint_ignores_display_text_and_detects_binary_changes() {
        let (_tmp, ws) = workspace();
        let draft = ws.draft_dir("demo");
        package(&draft, "fs.read", "return {}");
        fs::write(draft.join("logo.bin"), [0, 1, 2, 0]).unwrap();
        let first = review(&ws, &draft).unwrap();
        fs::write(draft.join("logo.bin"), [0, 1, 9, 0]).unwrap();
        let second = review(&ws, &draft).unwrap();
        assert_ne!(first.fingerprint, second.fingerprint);
        assert!(first.text.contains("Binary files differ"));
        assert_eq!(
            first.text.lines().filter(|l| l.starts_with("@@")).count(),
            second.text.lines().filter(|l| l.starts_with("@@")).count()
        );
    }

    #[test]
    fn separated_hunks_track_offsets_and_missing_newlines() {
        let mut out = String::new();
        unified_diff(
            &mut out,
            "1\n2\n3\n4\n5\n6\n7\n8\n9\n",
            "0\n1\n2\n3\n4\n5\n6\n7\n8\n9",
        )
        .unwrap();
        assert_eq!(
            out,
            "@@ -1,3 +1,4 @@\n+0\n 1\n 2\n 3\n@@ -6,4 +7,4 @@\n 6\n 7\n 8\n-9\n+9\n\\ No newline at end of file\n"
        );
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
