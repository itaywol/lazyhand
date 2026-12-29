use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use camino::Utf8Path;
use lazyhand_format::InputSchema;
use lazyhand_format::{WorkflowPackage, Workspace, is_workflow_dir};

pub(super) mod history;
pub(super) mod inspect;
#[cfg(feature = "remote")]
mod remote;

pub(super) use history::Run;
pub(super) use inspect::inspect;

#[derive(Clone, PartialEq)]
pub(super) struct RemoteMeta {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub quarantined: bool,
    pub load_error: Option<String>,
    pub inputs: InputSchema,
}

pub(super) struct Item {
    pub name: String,
    pub dir: PathBuf,
    pub draft: bool,
    pub remote: Option<RemoteMeta>,
}

impl Item {
    pub fn load(&self) -> Result<WorkflowPackage> {
        Ok(WorkflowPackage::load(
            Utf8Path::from_path(&self.dir).context("non-UTF-8 workflow path")?,
        )?)
    }
}

#[derive(Default)]
pub(super) struct Catalog {
    pub alias: String,
    pub workspace: Option<Workspace>,
    pub root: PathBuf,
    pub standalone_trace: Option<PathBuf>,
    pub items: Vec<Item>,
    pub index: usize,
    pub unavailable: bool,
    #[cfg(feature = "remote")]
    pub remote: Option<remote::Daemon>,
}

impl Catalog {
    pub fn discover(start: &Path) -> Result<Self> {
        Self::discover_local(start, false)
    }

    pub fn registered(root: &Path) -> Result<Self> {
        Self::discover_local(root, true)
    }

    fn discover_local(start: &Path, registered: bool) -> Result<Self> {
        let start = start
            .canonicalize()
            .with_context(|| format!("cannot open {}", start.display()))?;
        ensure!(start.is_dir(), "{} is not a directory", start.display());
        let workspace = if registered && !is_workflow_dir(&start) {
            Some(Workspace::at(
                Utf8Path::from_path(&start).context("non-UTF-8 workspace path")?,
            ))
        } else {
            Workspace::discover(&start).filter(|ws| !registered || ws.root.as_std_path() == start)
        };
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
        if is_workflow_dir(&start) && !items.iter().any(|i| i.dir == start) {
            let mut item = Item {
                name: start.display().to_string(),
                dir: start.clone(),
                draft: lazyhand_format::path_is_drafts(&start),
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
            ..Self::default()
        })
    }

    pub fn unavailable(alias: String, root: PathBuf) -> Self {
        Self {
            alias,
            root,
            unavailable: true,
            ..Self::default()
        }
    }

    pub fn selected(&self) -> Result<&Item> {
        if self.unavailable {
            anyhow::bail!(
                "Workspace `{}` is unavailable at {}",
                self.alias,
                self.root.display()
            );
        }
        self.items.get(self.index).context(
            "No workflow loaded · create or evolve a workflow with Ctrl+P, or open a workspace",
        )
    }

    pub fn shows_sidebar(&self) -> bool {
        self.workspace.is_some() || self.is_remote() || self.items.is_empty() || self.unavailable
    }

    pub fn is_remote(&self) -> bool {
        #[cfg(feature = "remote")]
        return self.remote.is_some();
        #[cfg(not(feature = "remote"))]
        false
    }

    pub(super) fn is_folder(&self) -> bool {
        !self.is_remote() && self.workspace.is_none() && self.items.is_empty() && !self.unavailable
    }

    pub(super) fn location(&self) -> String {
        #[cfg(feature = "remote")]
        if let Some(remote) = &self.remote {
            return remote.origin.clone();
        }
        if self.root.as_os_str().is_empty() {
            return String::new();
        }
        super::project::display_path(&self.root)
    }

    pub fn offline(&self) -> Option<&'static str> {
        #[cfg(feature = "remote")]
        return self.remote.as_ref()?.error;
        #[cfg(not(feature = "remote"))]
        None
    }

    pub fn connecting(&self) -> bool {
        #[cfg(feature = "remote")]
        return self
            .remote
            .as_ref()
            .is_some_and(|remote| remote.client.is_none() && remote.error.is_none());
        #[cfg(not(feature = "remote"))]
        false
    }

    pub fn rediscover(&mut self, start: &Path) -> Result<()> {
        let mut catalog = Self::discover(start)?;
        catalog.alias = std::mem::take(&mut self.alias);
        catalog.standalone_trace = self.standalone_trace.take();
        *self = catalog;
        Ok(())
    }

    pub fn contains_dir(&self, dir: &Path) -> bool {
        let Ok(dir) = dir.canonicalize() else {
            return self.items.iter().any(|item| item.dir == dir);
        };
        self.items.iter().any(|item| {
            item.dir
                .canonicalize()
                .ok()
                .is_some_and(|item_dir| item_dir == dir)
        }) || self
            .root
            .canonicalize()
            .ok()
            .is_some_and(|root| dir == root || dir.starts_with(&root))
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
        assert!(missing.contains("No workflow loaded"), "{missing}");
        assert!(missing.contains("create or evolve"), "{missing}");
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
            std::fs::write(dir.join("workflow.lua"), "function workflow.main() end").unwrap();
        }
        assert!(Catalog::discover(root).unwrap().workspace.is_none());
        std::fs::write(
            root.join("lazyhand.toml"),
            "[workspace]\nworkflows = ['.', 'tools/*']",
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
