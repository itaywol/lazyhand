use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{Result, ensure};

use lazyhand_format::WorkspaceSet;

use super::{Catalog, TuiArgs};

pub(super) struct WorkspaceEntry {
    pub alias: String,
    pub source: Source,
}

pub(super) enum Source {
    Local(PathBuf),
    #[cfg(feature = "remote")]
    Remote {
        url: url::Url,
        token: Option<String>,
    },
}

fn split(value: &str) -> (Option<&str>, &str) {
    if let Some((alias, rest)) = value.split_once('=')
        && !alias.is_empty()
        && alias
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
    {
        return (Some(alias), rest);
    }
    (None, value)
}

fn local(path: PathBuf) -> (Option<String>, Source) {
    if !path.exists()
        && let Some((Some(alias), rest)) = path.to_str().map(split)
    {
        return (Some(alias.into()), Source::Local(rest.into()));
    }
    (None, Source::Local(path))
}

impl Source {
    fn default_alias(&self) -> String {
        match self {
            Self::Local(path) => path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .or_else(|| {
                    let dir = path.canonicalize().ok()?;
                    Some(dir.file_name()?.to_string_lossy().into_owned())
                })
                .unwrap_or_else(|| path.display().to_string()),
            #[cfg(feature = "remote")]
            Self::Remote { url, .. } => format!(
                "{}:{}",
                url.host_str().expect("HTTP host"),
                url.port_or_known_default().expect("HTTP port")
            ),
        }
    }
}

impl TuiArgs {
    pub(super) fn explicit(&self) -> bool {
        if !self.paths.is_empty() {
            return true;
        }
        #[cfg(feature = "remote")]
        {
            return !self.connect.is_empty();
        }
        #[cfg(not(feature = "remote"))]
        false
    }

    pub(super) fn entries(self) -> Result<Vec<WorkspaceEntry>> {
        let mut sources: Vec<_> = self.paths.into_iter().map(local).collect();
        #[cfg(feature = "remote")]
        for value in self.connect {
            let (alias, url) = split(&value);
            let url = crate::remote::normalize_base(url)?;
            sources.push((
                alias.map(str::to_owned),
                Source::Remote { url, token: None },
            ));
        }
        if sources.is_empty() {
            sources.push((None, Source::Local(Path::new(".").into())));
        }
        let mut used = HashSet::new();
        for (alias, _) in &sources {
            if let Some(alias) = alias {
                ensure!(
                    used.insert(alias.clone()),
                    "duplicate workspace alias `{alias}`"
                );
            }
        }
        let mut entries = Vec::new();
        for (alias, source) in sources {
            let alias = alias.unwrap_or_else(|| {
                let base = source.default_alias();
                let mut name = base.clone();
                let mut suffix = 2;
                while !used.insert(name.clone()) {
                    name = format!("{base}-{suffix}");
                    suffix += 1;
                }
                name
            });
            entries.push(WorkspaceEntry { alias, source });
        }
        #[cfg(feature = "remote")]
        for token in self.token {
            let (target, name) = if let Some((alias, name)) = token.split_once('=') {
                let entry = entries
                    .iter_mut()
                    .find(|entry| entry.alias == alias)
                    .ok_or_else(|| anyhow::anyhow!("unknown workspace alias for --token"))?;
                (&mut entry.source, name)
            } else {
                let mut remotes = entries
                    .iter_mut()
                    .filter(|e| matches!(e.source, Source::Remote { .. }));
                let Some(entry) = remotes.next().filter(|_| remotes.next().is_none()) else {
                    anyhow::bail!(
                        "plain --token requires exactly one daemon; use --token ALIAS=SECRET"
                    );
                };
                (&mut entry.source, token.as_str())
            };
            let Source::Remote { token, .. } = target else {
                anyhow::bail!("--token cannot target a local workspace");
            };
            ensure!(!name.trim().is_empty(), "--token requires a secret name");
            ensure!(token.is_none(), "duplicate --token for the same daemon");
            *token = Some(name.trim().to_owned());
        }
        Ok(entries)
    }
}

pub(super) fn entry(
    alias: Option<String>,
    source: &str,
    token: Option<String>,
) -> Result<WorkspaceEntry> {
    let source = source.trim();
    ensure!(!source.is_empty(), "path or URL is required");
    if let Some(alias) = &alias {
        ensure!(
            alias
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_')),
            "alias must use letters, digits, `-`, or `_`"
        );
    }
    let parsed = if source.starts_with("http://") || source.starts_with("https://") {
        #[cfg(feature = "remote")]
        {
            Source::Remote {
                url: crate::remote::normalize_base(source)?,
                token,
            }
        }
        #[cfg(not(feature = "remote"))]
        {
            let _ = token;
            anyhow::bail!("remote workspaces are not included in this build");
        }
    } else {
        ensure!(
            token.is_none(),
            "token secret applies only to a remote daemon URL"
        );
        let path = PathBuf::from(source);
        ensure!(path.exists(), "cannot open {}", path.display());
        Source::Local(path)
    };
    let alias = alias.unwrap_or_else(|| parsed.default_alias());
    Ok(WorkspaceEntry {
        alias,
        source: parsed,
    })
}

pub(super) fn open(entries: Vec<WorkspaceEntry>) -> Result<Vec<Catalog>> {
    #[cfg(feature = "remote")]
    let single = entries
        .iter()
        .filter(|e| matches!(e.source, Source::Remote { .. }))
        .count()
        == 1;
    entries
        .into_iter()
        .map(|entry| {
            let mut catalog = match entry.source {
                Source::Local(path) => Catalog::discover(&path)?,
                #[cfg(feature = "remote")]
                Source::Remote { url, token } => {
                    Catalog::watch(url, token, single, crate::runtime_setup::host_secrets)
                }
            };
            catalog.alias = entry.alias;
            Ok(catalog)
        })
        .collect()
}

pub(super) fn load_available(cwd: &Path) -> Result<Vec<Catalog>> {
    let set = WorkspaceSet::load(cwd).map_err(anyhow::Error::msg)?;
    let mut catalogs = Vec::new();
    for entry in &set.entries {
        if !entry.available {
            if entry.alias != lazyhand_format::PERSONAL_ALIAS {
                catalogs.push(Catalog::unavailable(
                    entry.alias.clone(),
                    entry.root.clone(),
                ));
            }
            continue;
        }
        match Catalog::registered(&entry.root) {
            Ok(mut catalog) => {
                catalog.alias = entry.alias.clone();
                catalogs.push(catalog);
            }
            Err(_) => catalogs.push(Catalog::unavailable(
                entry.alias.clone(),
                entry.root.clone(),
            )),
        }
    }
    if !catalogs.iter().any(|catalog| covers(catalog, cwd))
        && let Ok(mut catalog) = Catalog::discover(cwd)
    {
        if catalog.alias.is_empty() {
            catalog.alias = cwd
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| "project".into());
        }
        catalogs.insert(0, catalog);
    }
    if catalogs.is_empty() {
        catalogs.push(Catalog::discover(cwd)?);
    }
    Ok(catalogs)
}

pub(super) fn ensure_path(catalogs: &mut Vec<Catalog>, path: &Path) -> Result<()> {
    if catalogs
        .iter()
        .any(|catalog| catalog.items.iter().any(|item| item.dir == path))
    {
        return Ok(());
    }
    let mut catalog = Catalog::discover(path)?;
    if catalog.alias.is_empty() {
        catalog.alias = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "workflow".into());
    }
    catalogs.insert(0, catalog);
    Ok(())
}

fn covers(catalog: &Catalog, path: &Path) -> bool {
    let Ok(path) = path.canonicalize() else {
        return false;
    };
    catalog
        .root
        .canonicalize()
        .ok()
        .is_some_and(|root| path == root || path.starts_with(&root))
        || catalog.items.iter().any(|item| {
            item.dir
                .canonicalize()
                .ok()
                .is_some_and(|dir| path == dir || path.starts_with(&dir))
        })
}
