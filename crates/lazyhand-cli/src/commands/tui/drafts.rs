use std::collections::BTreeSet;
use std::fmt::Write;
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use lazyhand_format::Workspace;

use crate::commands::harness::{self, Draft, Promotion};

pub(super) fn review(ws: &Workspace, dir: &Path) -> Result<String> {
    let name = harness::draft_name(ws, dir)?;
    let drafts = harness::promotion_set(ws, name)?;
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
    for item in &drafts {
        writeln!(out, "\n_drafts/{} -> {}", item.name, item.dest_rel)?;
        writeln!(out, "{}", item.permissions())?;
        file_diff(&mut out, item)?;
    }
    Ok(out)
}

pub(super) fn promote(ws: &Workspace, dir: &Path) -> Result<PathBuf> {
    let name = harness::draft_name(ws, dir)?;
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?
                    .block_on(harness::promote(ws, name, Promotion::Confirmed))
            })
            .join()
            .map_err(|_| anyhow!("promotion worker panicked"))?
    })
}

pub(super) fn discard(ws: &Workspace, dir: &Path) -> Result<()> {
    harness::discard_draft(ws, dir)
}

fn collect_files(root: &Path, rel: &Path, files: &mut BTreeSet<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(root.join(rel))? {
        let entry = entry?;
        let path = rel.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            collect_files(root, &path, files)?;
        } else if kind.is_file() {
            files.insert(path);
        } else {
            bail!("cannot review symlink or special file `{}`", path.display());
        }
    }
    Ok(())
}

fn file_diff(out: &mut String, item: &Draft) -> Result<()> {
    let mut old = BTreeSet::new();
    let mut new = BTreeSet::new();
    if item.dest.try_exists()? {
        collect_files(&item.dest, Path::new(""), &mut old)?;
    }
    collect_files(&item.draft, Path::new(""), &mut new)?;
    let start = out.len();
    for rel in old.union(&new) {
        let before = old
            .contains(rel)
            .then(|| fs::read(item.dest.join(rel)))
            .transpose()?;
        let after = new
            .contains(rel)
            .then(|| fs::read(item.draft.join(rel)))
            .transpose()?;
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
        match (text(before.as_deref()), text(after.as_deref())) {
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
    let old: Vec<_> = before.split_inclusive('\n').collect();
    let new: Vec<_> = after.split_inclusive('\n').collect();
    let lines = edits(&old, &new);
    let mut hunks = Vec::<Range<usize>>::new();
    for (i, &(mark, _)) in lines.iter().enumerate() {
        if mark == ' ' {
            continue;
        }
        let range = i.saturating_sub(3)..(i + 4).min(lines.len());
        if let Some(prev) = hunks.last_mut()
            && prev.end >= range.start
        {
            prev.end = range.end;
        } else {
            hunks.push(range);
        }
    }
    let (mut removed, mut added) = (0, 0);
    for range in hunks {
        let hunk = &lines[range.clone()];
        let old_count = hunk.iter().filter(|(mark, _)| *mark != '+').count();
        let new_count = hunk.iter().filter(|(mark, _)| *mark != '-').count();
        let old_start = range.start - added + usize::from(old_count > 0);
        let new_start = range.start - removed + usize::from(new_count > 0);
        writeln!(
            out,
            "@@ -{old_start},{old_count} +{new_start},{new_count} @@"
        )?;
        for &(mark, line) in hunk {
            out.push(mark);
            out.push_str(line);
            if !line.ends_with('\n') {
                out.push_str("\n\\ No newline at end of file\n");
            }
        }
        added += hunk.len() - old_count;
        removed += hunk.len() - new_count;
    }
    Ok(())
}

fn edits<'a>(mut old: &[&'a str], mut new: &[&'a str]) -> Vec<(char, &'a str)> {
    let mut lines = Vec::new();
    while !old.is_empty() && old.first() == new.first() {
        lines.push((' ', old[0]));
        old = &old[1..];
        new = &new[1..];
    }
    let suffix = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (old, common) = old.split_at(old.len() - suffix);
    let new = &new[..new.len() - suffix];
    let width = new.len() + 1;
    let cells = (old.len() + 1).saturating_mul(width);
    let (mut i, mut j) = (0, 0);
    if !old.is_empty() && !new.is_empty() && cells <= 1_000_000 {
        let mut lcs = vec![0u32; cells];
        for i in (0..old.len()).rev() {
            for j in (0..new.len()).rev() {
                let k = i * width + j;
                lcs[k] = if old[i] == new[j] {
                    1 + lcs[k + width + 1]
                } else {
                    lcs[k + width].max(lcs[k + 1])
                };
            }
        }
        while i < old.len() && j < new.len() {
            let k = i * width + j;
            if old[i] == new[j] {
                lines.push((' ', old[i]));
                i += 1;
                j += 1;
            } else if lcs[k + width] >= lcs[k + 1] {
                lines.push(('-', old[i]));
                i += 1;
            } else {
                lines.push(('+', new[j]));
                j += 1;
            }
        }
    }
    lines.extend(old[i..].iter().map(|&line| ('-', line)));
    lines.extend(new[j..].iter().map(|&line| ('+', line)));
    lines.extend(common.iter().map(|&line| (' ', line)));
    lines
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
            "[workspace]\npromote_to = 'live'\nharnesses = []\n",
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
            dir.join("harness.lua"),
            format!("function harness.main()\n  {body}\nend\n"),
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
        package(&main, "harness.run", "return harness.run(\"child\", {})");
        package(&ws.draft_dir("child"), "fs.write", "return {}");
        fs::create_dir(main.join("tests")).unwrap();
        fs::write(main.join("tests/new.test.lua"), "new\n").unwrap();
        let diff = review(&ws, &main).unwrap();
        for expected in [
            "Draft dependencies: child",
            "_drafts/child -> live/child",
            "  + fs.write",
            "  - fs.read",
            "  + harness.run",
            "--- live/main/harness.lua\n+++ _drafts/main/harness.lua\n@@ -1,3 +1,3 @@",
            "-  return {}\n+  return harness.run(\"child\", {})",
            "--- live/main/removed.txt\n+++ /dev/null\n@@ -1,1 +0,0 @@\n-obsolete",
            "--- /dev/null\n+++ _drafts/main/tests/new.test.lua\n@@ -0,0 +1,1 @@\n+new",
        ] {
            assert!(diff.contains(expected), "{expected} missing from {diff}");
        }
        assert!(main.exists() && live.join("removed.txt").exists());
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
        package(&main, "harness.run", "return harness.run(\"child\", {})");
        package(&child, "fs.read", "return {}");
        fs::create_dir(main.join("tests")).unwrap();
        let test = main.join("tests/main.test.lua");
        fs::write(
            &test,
            "require('lazyhand.test').test('fail', function() error('no') end)",
        )
        .unwrap();
        let error = promote(&ws, &main).unwrap_err();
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
        assert_eq!(promote(&ws, &main).unwrap(), tmp.path().join("live/main"));
        assert!(!main.exists() && !child.exists());
        assert_eq!(ws.promoted_names(), ["child", "main"]);
    }
}
