use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use camino::Utf8Path;
use lazyhand_format::{HarnessPackage, Workspace, is_harness_dir};
use serde_json::Value;

pub(super) mod history;
pub(super) mod inspect;

pub(super) use history::Run;
pub(super) use inspect::inspect;

#[derive(Clone)]
pub(super) struct RemoteMeta {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub quarantined: bool,
    pub load_error: Option<String>,
    pub inputs: Value,
}

pub(super) struct Item {
    pub name: String,
    pub dir: PathBuf,
    pub draft: bool,
    pub remote: Option<RemoteMeta>,
}

impl Item {
    pub fn load(&self) -> Result<HarnessPackage> {
        Ok(HarnessPackage::load(
            Utf8Path::from_path(&self.dir).context("non-UTF-8 harness path")?,
        )?)
    }
}

pub(super) struct Catalog {
    pub workspace: Option<Workspace>,
    pub root: PathBuf,
    pub items: Vec<Item>,
    pub index: usize,
    pub remote: bool,
}

impl Catalog {
    pub fn discover(start: &Path) -> Result<Self> {
        let start = start
            .canonicalize()
            .with_context(|| format!("cannot open {}", start.display()))?;
        let workspace = Workspace::discover(&start);
        let mut items = Vec::new();
        let root = if let Some(ws) = &workspace {
            items.extend(
                ws.members()
                    .map_err(anyhow::Error::msg)?
                    .into_iter()
                    .map(|m| Item {
                        name: m.name,
                        dir: m.dir,
                        draft: false,
                        remote: None,
                    }),
            );
            items.extend(ws.draft_names().into_iter().map(|name| Item {
                dir: ws.draft_dir(&name),
                name,
                draft: true,
                remote: None,
            }));
            ws.root.as_std_path().to_path_buf()
        } else {
            start.clone()
        };
        if is_harness_dir(&start) && !items.iter().any(|i| i.dir == start) {
            let mut item = Item {
                name: start.display().to_string(),
                dir: start.clone(),
                draft: false,
                remote: None,
            };
            if let Ok(pkg) = item.load() {
                item.name = pkg.manifest.name;
            }
            items.push(item);
        }
        let index = items
            .iter()
            .enumerate()
            .filter(|(_, i)| start.starts_with(&i.dir))
            .max_by_key(|(_, i)| i.dir.components().count())
            .map_or(0, |(i, _)| i);
        Ok(Self {
            workspace,
            root,
            items,
            index,
            remote: false,
        })
    }

    pub fn selected(&self) -> Result<&Item> {
        self.items
            .get(self.index)
            .context("No harness loaded · create one with lazyhand new <name>, or open a workspace")
    }

    pub fn shows_sidebar(&self) -> bool {
        self.workspace.is_some() || self.remote || self.items.is_empty()
    }

    #[cfg(feature = "remote")]
    pub fn remote(metas: Vec<RemoteMeta>) -> Self {
        let mut catalog = Self {
            workspace: None,
            root: PathBuf::new(),
            items: Vec::new(),
            index: 0,
            remote: true,
        };
        catalog.replace_remote(metas);
        catalog
    }

    #[cfg(feature = "remote")]
    pub fn replace_remote(&mut self, metas: Vec<RemoteMeta>) {
        let selected = self
            .items
            .get(self.index)
            .and_then(|item| item.remote.as_ref().map(|meta| meta.id.clone()));
        self.items = metas
            .into_iter()
            .map(|meta| Item {
                name: meta.id.clone(),
                dir: PathBuf::new(),
                draft: false,
                remote: Some(meta),
            })
            .collect();
        self.index = selected
            .and_then(|id| {
                self.items
                    .iter()
                    .position(|item| item.remote.as_ref().is_some_and(|meta| meta.id == id))
            })
            .unwrap_or(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walk_up_selects_deepest_member_or_draft_and_supports_standalone() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let empty = Catalog::discover(root).unwrap();
        assert!(empty.workspace.is_none());
        assert!(empty.items.is_empty());
        let missing = match empty.selected() {
            Ok(_) => panic!("expected empty catalog"),
            Err(err) => err.to_string(),
        };
        assert!(missing.contains("No harness loaded"), "{missing}");
        assert!(missing.contains("lazyhand new <name>"), "{missing}");
        let absent = root.join("missing-path");
        let err = match Catalog::discover(&absent) {
            Ok(_) => panic!("expected missing path"),
            Err(err) => err.to_string(),
        };
        assert!(err.contains("cannot open"), "{err}");
        for dir in [
            root.to_owned(),
            root.join("tools/demo"),
            root.join("_drafts/demo"),
        ] {
            std::fs::create_dir_all(dir.join("prompts")).unwrap();
            std::fs::write(
                dir.join("manifest.yaml"),
                format!(
                    "schema: lazyhand/1\nname: {}\nversion: 1.0.0\n",
                    if dir == root { "root" } else { "demo" }
                ),
            )
            .unwrap();
            std::fs::write(dir.join("harness.lua"), "function harness.main() end").unwrap();
        }
        assert!(Catalog::discover(root).unwrap().workspace.is_none());
        std::fs::write(
            root.join("lazyhand.toml"),
            "[workspace]\nharnesses = ['.', 'tools/*']",
        )
        .unwrap();
        for (dir, draft) in [("tools/demo", false), ("_drafts/demo", true)] {
            let catalog = Catalog::discover(&root.join(dir).join("prompts")).unwrap();
            assert_eq!(catalog.items.len(), 3);
            assert_eq!(catalog.selected().unwrap().draft, draft);
            assert_eq!(catalog.selected().unwrap().name, "demo");
        }
    }
}
