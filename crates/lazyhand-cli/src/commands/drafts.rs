use std::collections::BTreeMap;
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use lazyhand_format::Workspace;
use similar::{Algorithm, TextDiff};

use crate::commands::workflow::{self, Draft};
use crate::setup::sha256_hex;

#[derive(Clone)]
pub(crate) struct Review {
    pub text: String,
    fingerprint: String,
}

impl PartialEq for Review {
    fn eq(&self, other: &Self) -> bool {
        self.fingerprint == other.fingerprint
    }
}

impl Eq for Review {}

#[cfg(feature = "tui")]
pub(crate) fn review(ws: &Workspace, dir: &Path) -> Result<Review> {
    let name = workflow::draft_name(ws, dir)?;
    review_named(ws, name)
}

pub(crate) fn review_named(ws: &Workspace, name: &str) -> Result<Review> {
    let drafts = workflow::promotion_set(ws, name)?;
    let roots: Vec<&Path> = drafts.iter().map(|item| item.draft.as_path()).collect();
    review_items(name, &drafts, &roots)
}

pub(crate) fn review_snapshot(drafts: &[Draft], draft_roots: &[PathBuf]) -> Result<Review> {
    if drafts.len() != draft_roots.len() {
        bail!("promotion snapshot count mismatch");
    }
    let root_name = drafts.last().context("empty promotion set")?.name.as_str();
    let roots: Vec<&Path> = draft_roots.iter().map(PathBuf::as_path).collect();
    review_items(root_name, drafts, &roots)
}

fn review_items(root_name: &str, drafts: &[Draft], draft_roots: &[&Path]) -> Result<Review> {
    let dependencies = drafts
        .iter()
        .filter(|item| item.name != root_name)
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
    for (item, draft_root) in drafts.iter().zip(draft_roots.iter()) {
        writeln!(out, "\n_drafts/{} -> {}", item.name, item.dest_rel)?;
        writeln!(out, "{}", item.permissions())?;
        writeln!(out, "{}", item.effective_diff())?;
        writeln!(fingerprint, "{}:{}", item.name, item.dest_rel)?;
        file_diff(&mut out, &mut fingerprint, item, draft_root)?;
    }
    Ok(Review {
        text: out,
        fingerprint: sha256_hex(fingerprint.as_bytes()),
    })
}

fn collect_files(root: &Path) -> Result<BTreeMap<PathBuf, Vec<u8>>> {
    let mut files = BTreeMap::new();
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        for entry in fs::read_dir(root.join(&rel))? {
            let entry = entry?;
            let path = rel.join(entry.file_name());
            let meta = fs::symlink_metadata(entry.path())?;
            if meta.file_type().is_symlink() {
                bail!("cannot review symlink or special file `{}`", path.display());
            }
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                files.insert(path, fs::read(entry.path())?);
            } else {
                bail!("cannot review symlink or special file `{}`", path.display());
            }
        }
    }
    Ok(files)
}

fn collect_managed_files(root: &Path) -> Result<BTreeMap<PathBuf, Vec<u8>>> {
    let mut files = BTreeMap::new();
    for top in ["manifest.yaml", "workflow.lua"] {
        let rel = PathBuf::from(top);
        let path = root.join(&rel);
        match fs::symlink_metadata(&path) {
            Ok(meta) if !meta.file_type().is_symlink() && meta.is_file() => {
                files.insert(rel, fs::read(&path)?);
            }
            Ok(_) => bail!("cannot review symlink or special file `{top}`"),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
    }
    for dir_name in ["prompts", "tests"] {
        let dir = root.join(dir_name);
        match fs::symlink_metadata(&dir) {
            Ok(meta) if !meta.file_type().is_symlink() && meta.is_dir() => {
                for entry in fs::read_dir(&dir)? {
                    let entry = entry?;
                    let rel = Path::new(dir_name).join(entry.file_name());
                    if !Workspace::is_draft_file_rel(&rel) {
                        continue;
                    }
                    let meta = fs::symlink_metadata(entry.path())?;
                    if meta.file_type().is_symlink() || !meta.is_file() {
                        bail!("cannot review symlink or special file `{}`", rel.display());
                    }
                    files.insert(rel, fs::read(entry.path())?);
                }
            }
            Ok(meta) if meta.file_type().is_symlink() => {
                bail!("cannot review symlink or special file `{dir_name}`");
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
    }
    Ok(files)
}

fn file_diff(
    out: &mut String,
    fingerprint: &mut String,
    item: &Draft,
    draft_root: &Path,
) -> Result<()> {
    let old = match item.dest.symlink_metadata() {
        Ok(meta) if !meta.file_type().is_symlink() && meta.is_dir() => {
            collect_managed_files(&item.dest)?
        }
        Ok(_) => bail!(
            "cannot review `{}` because it is not a real directory",
            item.dest.display()
        ),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
        Err(err) => return Err(err.into()),
    };
    let new = collect_files(draft_root)?;
    let start = out.len();
    for rel in old
        .keys()
        .chain(new.keys())
        .collect::<std::collections::BTreeSet<_>>()
    {
        let before = old.get(rel);
        let after = new.get(rel);
        let path = rel
            .to_str()
            .context("file path is not UTF-8")?
            .replace('\\', "/");
        writeln!(
            fingerprint,
            "{path}\t{}\t{}",
            before.map(|b| sha256_hex(b)).unwrap_or_default(),
            after.map(|b| sha256_hex(b)).unwrap_or_default()
        )?;
        if before == after {
            continue;
        }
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
        fs::create_dir_all(live.join("prompts")).unwrap();
        fs::write(
            live.join("prompts/removed.md"),
            "---\nname: removed\nquestions:\n  ok: noul\n---\nobsolete\n",
        )
        .unwrap();
        fs::create_dir_all(live.join("overrides")).unwrap();
        fs::write(
            live.join("overrides/local.yaml"),
            "v: 1\ncreated_at: \"2026-12-12T19:00:00Z\"\nreason: local\ngrants: []\n",
        )
        .unwrap();
        fs::write(live.join("notes.txt"), "keep\n").unwrap();
        package(&main, "workflow.run", "return workflow.run(\"child\", {})");
        package(&ws.draft_dir("child"), "fs.write", "return {}");
        fs::create_dir(main.join("tests")).unwrap();
        fs::write(main.join("tests/new.test.lua"), "new\n").unwrap();
        let diff = review_named(&ws, "main").unwrap();
        for expected in [
            "Draft dependencies: child",
            "_drafts/child -> live/child",
            "  + fs.write",
            "  - fs.read",
            "  + workflow.run",
            "effective config for new workflow `child`:",
            "effective diff for `main`:",
            "--- live/main/workflow.lua\n+++ _drafts/main/workflow.lua\n@@ -1,3 +1,3 @@",
            "-  return {}\n+  return workflow.run(\"child\", {})",
            "--- live/main/prompts/removed.md\n+++ /dev/null\n@@ -1,6 +0,0 @@\n----\n-name: removed\n-questions:\n-  ok: noul\n----\n-obsolete",
            "--- /dev/null\n+++ _drafts/main/tests/new.test.lua\n@@ -0,0 +1 @@\n+new",
        ] {
            assert!(
                diff.text.contains(expected),
                "{expected} missing from {}",
                diff.text
            );
        }
        assert!(!diff.text.contains("notes.txt"), "{}", diff.text);
        assert!(!diff.text.contains("overrides/local.yaml"), "{}", diff.text);
        assert!(main.exists() && live.join("prompts/removed.md").exists());
    }

    #[test]
    fn review_rejects_unexpected_draft_files() {
        let (_tmp, ws) = workspace();
        let draft = ws.draft_dir("demo");
        package(&draft, "fs.read", "return {}");
        fs::write(draft.join("notes.txt"), "nope\n").unwrap();
        let err = review_named(&ws, "demo").unwrap_err();
        assert!(err.to_string().contains("notes.txt"), "{err}");
    }

    #[test]
    fn fingerprint_ignores_display_text_and_detects_binary_changes() {
        let (_tmp, ws) = workspace();
        let draft = ws.draft_dir("demo");
        package(&draft, "fs.read", "return {}");
        fs::create_dir(draft.join("tests")).unwrap();
        fs::write(draft.join("tests/blob.lua"), [0, 1, 2, 0]).unwrap();
        let first = review_named(&ws, "demo").unwrap();
        fs::write(draft.join("tests/blob.lua"), [0, 1, 9, 0]).unwrap();
        let second = review_named(&ws, "demo").unwrap();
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
}
