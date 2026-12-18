use std::fmt::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use camino::Utf8Path;
use lazyhand_format::{HarnessPackage, Workspace, format_grant, is_harness_dir};
use lazyhand_providers::UserConfig;
use lazyhand_telemetry::{TraceRecorder, format_trace_summary_line};

use crate::trace_io::default_last_trace_path;

pub(super) struct Item {
    pub name: String,
    pub dir: PathBuf,
    pub draft: bool,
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
                    }),
            );
            items.extend(ws.draft_names().into_iter().map(|name| Item {
                dir: ws.draft_dir(&name),
                name,
                draft: true,
            }));
            ws.root.as_std_path().to_path_buf()
        } else {
            if !is_harness_dir(&start) {
                bail!(
                    "no lazyhand.toml workspace found and {} is not a harness (expected manifest.yaml and harness.lua)",
                    start.display()
                );
            }
            start.clone()
        };
        if is_harness_dir(&start) && !items.iter().any(|i| i.dir == start) {
            let mut item = Item {
                name: start.display().to_string(),
                dir: start.clone(),
                draft: false,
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
        })
    }

    pub fn selected(&self) -> Result<&Item> {
        self.items
            .get(self.index)
            .context("Empty workspace · create a harness with lazyhand new")
    }

    pub fn history(&self, name: &str, limit: usize) -> Result<Vec<Run>> {
        let mut paths = vec![];
        if let Some(ws) = &self.workspace {
            let dir = ws.runs_dir();
            if dir.exists() {
                for entry in std::fs::read_dir(dir)? {
                    let entry = entry?;
                    let path = entry.path();
                    if path.extension().is_some_and(|e| e == "jsonl")
                        && entry.file_type()?.is_file()
                    {
                        paths.push(path);
                    }
                }
                paths.sort_by_cached_key(|p| {
                    std::cmp::Reverse(p.metadata().and_then(|m| m.modified()).ok())
                });
            }
        } else {
            paths.push(default_last_trace_path());
        }
        let mut runs = vec![];
        for path in paths {
            let Ok(spans) = TraceRecorder::read_jsonl(&path) else {
                continue;
            };
            let Some(root) = spans
                .iter()
                .find(|s| s.parent_span_id.is_none() && s.name == "lazyhand.run")
            else {
                continue;
            };
            if root.attributes.get("harness.name").and_then(|v| v.as_str()) != Some(name) {
                continue;
            }
            let label = format!(
                "{}  {:?}  {}",
                root.start_time
                    .with_timezone(&chrono::Local)
                    .format("%b %d %H:%M"),
                root.status,
                path.file_stem().unwrap_or_default().to_string_lossy()
            );
            runs.push(Run {
                label,
                path,
                summary: format_trace_summary_line(&spans),
                error: root
                    .attributes
                    .get("error")
                    .and_then(|v| v.as_str())
                    .map(str::to_string),
            });
            if runs.len() >= limit {
                break;
            }
        }
        Ok(runs)
    }
}

pub(super) struct Run {
    pub path: PathBuf,
    pub label: String,
    pub summary: String,
    pub error: Option<String>,
}

pub(super) fn provider(pkg: &HarnessPackage, alias: Option<&str>) -> String {
    let Some(alias) = alias.or(pkg.manifest.providers.default.as_deref()) else {
        return "no default provider".into();
    };
    let model = UserConfig::load_with_defaults(Some(pkg.root.as_std_path()))
        .ok()
        .and_then(|(cfg, _)| cfg.providers.get(alias)?.model.clone());
    model.map_or_else(|| alias.into(), |m| format!("{alias} / {m}"))
}

pub(super) fn inspect(
    pkg: &HarnessPackage,
    catalog: &Catalog,
    active_provider: &str,
) -> Result<String> {
    let m = &pkg.manifest;
    let mut out = format!(
        "{}  v{}  ·  {}\n{}\n\nProviders  ·  {active_provider}\n",
        m.name,
        m.version,
        pkg.root,
        m.description.as_deref().unwrap_or_default()
    );
    let (cfg, _) =
        UserConfig::load_with_defaults(Some(pkg.root.as_std_path())).map_err(anyhow::Error::msg)?;
    for (name, def) in cfg.providers {
        writeln!(
            out,
            "  {name}  {:?}  {}",
            def.kind,
            def.model.as_deref().unwrap_or("default model")
        )?;
    }
    writeln!(
        out,
        "  Allow: {:?}\n\nGrants  ·  {} overlays",
        m.providers.allow,
        pkg.overlay_paths.len()
    )?;
    for path in &pkg.overlay_paths {
        writeln!(out, "  {path}")?;
    }
    for grant in &m.grants {
        writeln!(out, "  {}", format_grant(grant))?;
    }
    writeln!(out, "\nRecent runs")?;
    for run in catalog.history(&m.name, 5)? {
        writeln!(out, "  {}\n  {}", run.label, run.summary)?;
    }
    if let Some(ws) = &catalog.workspace {
        writeln!(
            out,
            "\nWorkspace approvals: {:?}",
            ws.approvals().map_err(anyhow::Error::msg)?.channel
        )?;
    }
    writeln!(
        out,
        "\nManifest + overlays  ·  strict: {}\nApprovals\n{}\nMCP\n{}\nLimits\n{}",
        m.strict,
        serde_json::to_string_pretty(&m.approvals)?,
        serde_json::to_string_pretty(&m.mcp)?,
        serde_json::to_string_pretty(&m.limits)?
    )?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walk_up_selects_deepest_member_or_draft_and_supports_standalone() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        assert!(Catalog::discover(root).is_err());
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
